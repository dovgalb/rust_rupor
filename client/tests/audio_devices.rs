//! Приёмочные тесты этапа 09: выбор и смена аудиоустройств во время
//! звонка через тестовый аудиоадаптер ([`FakeBackend`]). CPAL и
//! физические устройства не участвуют.
//!
//! Проверяются критерии приёмки: одинаковые имена, системный выбор,
//! разные частоты, стереовыход, отключение, отказ разрешения, сбой
//! второго потока, восстановление и серия переключений под mute.
//! Счётчик живых потоков возвращается к исходному значению. Локальные
//! проверки не создают исходящих пакетов и не снимают mute.

use std::sync::Arc;
use std::time::{Duration, Instant};

use protocol::audio::{FRAME_SAMPLES, SAMPLE_RATE_HZ};
use protocol::frame;

use client::apps::audio::backend::StreamErrorCode;
use client::apps::audio::codec::new_encode_codec;
use client::apps::audio::control::{AudioController, AudioService};
use client::apps::audio::devices::{
    ConfigRange, DeviceChoice, DeviceEntry, DeviceSelection, WireFormat,
};
use client::apps::audio::levels::GAIN_MAX_PERCENT;
use client::apps::audio::streams::AudioError;
use client::apps::audio::CpalAudioController;

/// Фейковый аудиоадаптер: общий файл, подключаемый тестами, которые
/// его используют (иначе dead_code в бинарниках без него).
#[path = "support/fake_backend.rs"]
mod fake_backend;

use fake_backend::{FakeBackend, FakeFailure};

/// Пользователь сессии в тестах.
const USER_ID: u64 = 1;

/// Фабрика контроллера с фейковым адаптером и каналом закодированных
/// кадров «в сеть».
struct Fixture {
    backend: Arc<FakeBackend>,
    controller: CpalAudioController,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    frames_rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Fixture {
    fn new(inputs: Vec<DeviceEntry>, outputs: Vec<DeviceEntry>) -> Self {
        let backend = Arc::new(FakeBackend::new(inputs, outputs));
        let controller = CpalAudioController::new(backend.clone());
        let (frames_tx, frames_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            backend,
            controller,
            frames_tx,
            frames_rx,
        }
    }

    fn start(&self) {
        self.controller
            .start(USER_ID, self.frames_tx.clone())
            .expect("запуск сессии");
    }
}

/// Стандартная пара устройств: два микрофона и два динамика.
fn standard_inputs() -> Vec<DeviceEntry> {
    vec![
        input_device("mic-a", "Микрофон A", true),
        input_device("mic-b", "Микрофон B", false),
    ]
}

fn standard_outputs() -> Vec<DeviceEntry> {
    vec![
        output_device("spk-a", "Колонки A", true),
        output_device("spk-b", "Колонки B", false),
    ]
}

fn input_device(id: &str, name: &str, is_default: bool) -> DeviceEntry {
    DeviceEntry {
        id: id.into(),
        name: name.into(),
        is_default,
        default_rate: 48_000,
        ranges: vec![ConfigRange {
            format: WireFormat::I16,
            channels: 1,
            min_rate: 48_000,
            max_rate: 48_000,
        }],
    }
}

fn output_device(id: &str, name: &str, is_default: bool) -> DeviceEntry {
    DeviceEntry {
        id: id.into(),
        name: name.into(),
        is_default,
        default_rate: 48_000,
        ranges: vec![ConfigRange {
            format: WireFormat::F32,
            channels: 1,
            min_rate: 48_000,
            max_rate: 48_000,
        }],
    }
}

/// Выход только со стерео: каналы согласуются в 2 (преобразование в
/// mono выполняет поток).
fn stereo_output_device(id: &str, name: &str) -> DeviceEntry {
    DeviceEntry {
        id: id.into(),
        name: name.into(),
        is_default: true,
        default_rate: 48_000,
        ranges: vec![ConfigRange {
            format: WireFormat::F32,
            channels: 2,
            min_rate: 48_000,
            max_rate: 48_000,
        }],
    }
}

/// Вход без контрактных 48 kHz: только 44.1 kHz (ресемплинг до контракта).
fn rate_limited_input_device(id: &str, name: &str) -> DeviceEntry {
    DeviceEntry {
        id: id.into(),
        name: name.into(),
        is_default: true,
        default_rate: 44_100,
        ranges: vec![ConfigRange {
            format: WireFormat::I16,
            channels: 1,
            min_rate: 44_100,
            max_rate: 44_100,
        }],
    }
}

/// Ждать исходящий кадр (энкодерный поток асинхронный).
fn wait_frame(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(frame) = rx.try_recv() {
            return Some(frame);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Проверить, что исходящих кадров нет в течение интервала.
fn assert_no_frames(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>, after: Duration) {
    let deadline = Instant::now() + after;
    while Instant::now() < deadline {
        assert!(rx.try_recv().is_err(), "неожиданный исходящий кадр");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Ждать условия с таймаутом (рабочие потоки асинхронны).
fn wait_until(mut cond: impl FnMut() -> bool, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("условие не выполнено за {timeout:?}");
}

/// Отправный кадр пиров: тональный сигнал, закодированный настоящим Opus.
fn peer_packets(count: usize) -> Vec<Vec<u8>> {
    let mut encoder = new_encode_codec().expect("кодек");
    let pcm: Vec<i16> = (0..FRAME_SAMPLES)
        .map(|i| {
            let t = i as f64 / SAMPLE_RATE_HZ as f64;
            (3_000.0 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as i16
        })
        .collect();
    let packet = encoder.encode(&pcm).expect("encode");
    vec![packet; count]
}

// ---------------------------------------------------------------------------
// Списки устройств и системный выбор.
// ---------------------------------------------------------------------------

/// Системный выбор: в каждом направлении берётся дефолтное устройство.
#[test]
fn system_selection_uses_default_devices() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    let active = fx.controller.active_devices();
    assert_eq!(active.input.as_ref().map(|d| d.id.as_str()), Some("mic-a"));
    assert_eq!(active.output.as_ref().map(|d| d.id.as_str()), Some("spk-a"));
    assert_eq!(fx.backend.live_streams(), 2);
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Списки устройств отдают карточки с признаком дефолта; одинаковые
/// имена различаются идентификатором.
#[test]
fn device_lists_expose_cards_and_default_flag() {
    let fx = Fixture::new(
        vec![
            input_device("mic-1", "Гарнитура", true),
            input_device("mic-2", "Гарнитура", false),
        ],
        vec![output_device("spk-1", "Колонки", true)],
    );
    let inputs = fx.controller.input_devices().expect("входы");
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0].id, "mic-1");
    assert_eq!(inputs[1].id, "mic-2");
    assert!(inputs[0].is_default);
    assert!(!inputs[1].is_default);
    assert_eq!(inputs[0].name, "Гарнитура");
    assert_eq!(inputs[1].name, "Гарнитура");
    let outputs = fx.controller.output_devices().expect("выходы");
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].is_default);
}

/// Конкретный выбор при одинаковых именах: устройство находится по
/// идентификатору, а не по имени или случайному индексу.
#[test]
fn same_names_resolved_by_id() {
    let fx = Fixture::new(
        vec![
            input_device("mic-1", "Гарнитура", true),
            input_device("mic-2", "Гарнитура", false),
        ],
        vec![output_device("spk-1", "Колонки", true)],
    );
    let selection = DeviceSelection {
        input: DeviceChoice::Device("mic-2".into()),
        output: DeviceChoice::System,
    };
    // Вне звонка выбор сохраняется для следующего запуска.
    fx.controller.apply_selection(selection).expect("выбор");
    fx.start();
    assert_eq!(
        fx.controller
            .active_devices()
            .input
            .as_ref()
            .map(|d| d.id.as_str()),
        Some("mic-2")
    );
}

/// Исчезнувшее конкретное устройство: понятная ошибка, прежний выбор
/// и активные устройства сохраняются.
#[test]
fn missing_device_keeps_previous_selection() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    let error = fx
        .controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-gone".into()),
            output: DeviceChoice::System,
        })
        .expect_err("исчезнувшее устройство должно отклоняться");
    assert!(matches!(error, AudioError::DeviceNotFound));
    assert_eq!(fx.controller.selection(), DeviceSelection::default());
    assert_eq!(
        fx.controller
            .active_devices()
            .input
            .as_ref()
            .map(|d| d.id.as_str()),
        Some("mic-a")
    );
    assert!(fx.controller.is_running());
}

/// Запуск без устройств вывода невозможен; счётчик потоков чист.
#[test]
fn start_without_output_device_fails() {
    let fx = Fixture::new(standard_inputs(), vec![]);
    let error = fx
        .controller
        .start(USER_ID, fx.frames_tx.clone())
        .expect_err("без вывода сессия не запускается");
    assert!(matches!(error, AudioError::NoOutputDevice));
    assert_eq!(fx.backend.live_streams(), 0);
}

// ---------------------------------------------------------------------------
// Согласование конфигураций: частоты, стерео.
// ---------------------------------------------------------------------------

/// Вход на 44.1 kHz: конфигурация согласуется на частоте устройства,
/// энкодер ресемплит в контрактные 48 kHz, кадры уходят в сеть.
#[test]
fn different_rates_resample_to_contract() {
    let mut fx = Fixture::new(
        vec![rate_limited_input_device("mic-44", "Микрофон 44.1")],
        standard_outputs(),
    );
    fx.start();
    assert_eq!(
        fx.backend.last_plan_for("mic-44").map(|plan| plan.rate),
        Some(44_100)
    );
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    let frame = wait_frame(&mut fx.frames_rx, Duration::from_secs(2))
        .expect("кадра на входе 44.1 kHz ожидаются");
    let (user_id, _, payload) = frame::parse_header(&frame).expect("заголовок");
    assert_eq!(user_id, USER_ID);
    assert!(!payload.is_empty());
}

#[test]
fn separate_usb_microphone_and_surround_headphones_use_independent_plans() {
    let mut inputs = standard_inputs();
    let mut outputs = standard_outputs();
    inputs[1].ranges = vec![ConfigRange {
        format: WireFormat::I24,
        channels: 4,
        min_rate: 16_000,
        max_rate: 16_000,
    }];
    outputs[1].ranges = vec![ConfigRange {
        format: WireFormat::I32,
        channels: 8,
        min_rate: 48_000,
        max_rate: 96_000,
    }];
    let mut fx = Fixture::new(inputs, outputs);
    fx.controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-b".into()),
            output: DeviceChoice::Device("spk-b".into()),
        })
        .unwrap();
    fx.start();
    let input = fx.backend.last_plan_for("mic-b").unwrap();
    let output = fx.backend.last_plan_for("spk-b").unwrap();
    assert_eq!(
        (input.rate, input.channels, input.format),
        (16_000, 4, WireFormat::I24)
    );
    assert_eq!(
        (output.rate, output.channels, output.format),
        (48_000, 8, WireFormat::I32)
    );
    fx.backend.feed_capture(&[1000; 640]);
    assert!(wait_frame(&mut fx.frames_rx, Duration::from_secs(2)).is_some());
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

#[test]
fn bluetooth_output_is_resolved_after_microphone_profile_switch() {
    let fx = Fixture::new(
        standard_inputs(),
        vec![stereo_output_device("bt", "Stereo")],
    );
    let mut hands_free = output_device("bt", "Hands-Free", true);
    hands_free.default_rate = 16_000;
    hands_free.ranges[0].min_rate = 16_000;
    hands_free.ranges[0].max_rate = 16_000;
    fx.backend.change_outputs_on_capture(vec![hands_free]);
    fx.start();
    let output = fx.backend.last_plan_for("bt").unwrap();
    assert_eq!((output.rate, output.channels), (16_000, 1));
    assert_eq!(
        fx.controller.active_devices().output.unwrap().name,
        "Hands-Free"
    );
}

#[test]
fn rejected_rate_retries_same_device_for_preview_and_call() {
    let mut inputs = standard_inputs();
    let mut outputs = standard_outputs();
    for device in [&mut inputs[0], &mut outputs[0]] {
        device.default_rate = 44_100;
        device.ranges[0].min_rate = 44_100;
    }
    let fx = Fixture::new(inputs, outputs);
    fx.backend.reject_rate("mic-a", 48_000);
    fx.backend.reject_rate("spk-a", 48_000);
    fx.controller.start_mic_preview().unwrap();
    assert_eq!(fx.backend.last_plan_for("mic-a").unwrap().rate, 44_100);
    fx.start();
    assert!(!fx.controller.mic_preview_active());
    assert_eq!(fx.backend.live_streams(), 2);
    assert_eq!(fx.backend.last_plan_for("mic-a").unwrap().rate, 44_100);
    assert_eq!(fx.backend.last_plan_for("spk-a").unwrap().rate, 44_100);
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

#[test]
fn exhausted_output_formats_release_input_without_switching_devices() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.backend.reject_rate("spk-a", 48_000);
    assert!(matches!(
        fx.controller.start(USER_ID, fx.frames_tx.clone()),
        Err(AudioError::UnsupportedFormat)
    ));
    assert!(fx.backend.last_plan_for("spk-b").is_none());
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Стерео-выход: конфигурация согласуется с channels=2; звук пиров
/// доходит до кольца воспроизведения.
#[test]
fn stereo_output_is_negotiated_and_peer_audio_plays() {
    let fx = Fixture::new(
        standard_inputs(),
        vec![stereo_output_device("spk-stereo", "Стерео колонки")],
    );
    fx.start();
    let plan = fx.backend.last_plan_for("spk-stereo").expect("план выхода");
    assert_eq!(plan.channels, 2);

    // Три кадра пиров: джиттер-буфер накопит 60 мс и начнёт воспроизведение.
    for packet in peer_packets(3) {
        fx.controller.peer_frame(2, packet);
    }
    // Тик миксера — 20 мс: ждём, пока микс ляжет в кольцо.
    std::thread::sleep(Duration::from_millis(150));
    let mut buffer = [0i16; FRAME_SAMPLES];
    fx.backend.pump_playback(&mut buffer);
    assert!(
        buffer.iter().any(|&sample| sample != 0),
        "звук пиров молчит"
    );
}

// ---------------------------------------------------------------------------
// Сбои открытия: разрешение, занятая система, второй поток.
// ---------------------------------------------------------------------------

/// Отказ разрешения на микрофон: понятная ошибка, ресурсы освобождены.
#[test]
fn permission_denied_is_reported_clearly() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.backend.fail_open("mic-a", FakeFailure::PermissionDenied);
    let error = fx
        .controller
        .start(USER_ID, fx.frames_tx.clone())
        .expect_err("отказ разрешения должен возвращаться");
    assert!(matches!(error, AudioError::PermissionDenied));
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Сбой второго потока (выход занят): входной поток уже открыт и
/// освобождён деструктором, счётчик вернулся к исходному значению.
#[test]
fn second_stream_failure_frees_resources() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.backend.fail_open("spk-a", FakeFailure::DeviceBusy);
    let error = fx
        .controller
        .start(USER_ID, fx.frames_tx.clone())
        .expect_err("занятый выход должен возвращаться");
    assert!(matches!(error, AudioError::DeviceBusy));
    assert_eq!(fx.backend.live_streams(), 0);
    assert!(!fx.controller.is_running());
}

// ---------------------------------------------------------------------------
// Смена устройств во время звонка.
// ---------------------------------------------------------------------------

/// Сбой новой выборки: прежние рабочие устройства восстановлены,
/// звонок жив, захват работает.
#[test]
fn switch_failure_restores_previous_devices() {
    let mut fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.backend.fail_open("mic-b", FakeFailure::NotAvailable);
    let error = fx
        .controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-b".into()),
            output: DeviceChoice::System,
        })
        .expect_err("переключение должно завершиться ошибкой");
    assert!(matches!(error, AudioError::DeviceNotFound));

    // Звонок не завершён: прежние устройства снова активны.
    assert!(fx.controller.is_running());
    assert_eq!(
        fx.controller
            .active_devices()
            .input
            .as_ref()
            .map(|d| d.id.as_str()),
        Some("mic-a")
    );
    assert_eq!(fx.controller.selection(), DeviceSelection::default());

    // Захват после восстановления работает: кадры уходят в сеть.
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    let frame = wait_frame(&mut fx.frames_rx, Duration::from_secs(2))
        .expect("кадры после восстановления ожидаются");
    let (user_id, _, _) = frame::parse_header(&frame).expect("заголовок");
    assert_eq!(user_id, USER_ID);
}

/// Ни новая, ни прежняя выборка не открылись: сессия полностью
/// остановлена, ресурсы освобождены.
#[test]
fn switch_failure_without_restore_stops_session() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.backend.fail_open("mic-a", FakeFailure::DeviceBusy);
    fx.backend.fail_open("mic-b", FakeFailure::DeviceBusy);
    let error = fx
        .controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-b".into()),
            output: DeviceChoice::System,
        })
        .expect_err("обе выборки не открылись");
    assert!(matches!(error, AudioError::DeviceBusy));
    assert!(!fx.controller.is_running());
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Серия переключений под mute: mute сохраняется, счётчик живых
/// потоков стабилен, кадры не уходят.
#[test]
fn switch_series_preserves_mute_and_streams() {
    let mut fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.controller.set_muted(true);
    assert_eq!(fx.backend.live_streams(), 2);

    for i in 0..5 {
        let selection = DeviceSelection {
            input: if i % 2 == 0 {
                DeviceChoice::Device("mic-b".into())
            } else {
                DeviceChoice::Device("mic-a".into())
            },
            output: if i % 2 == 0 {
                DeviceChoice::System
            } else {
                DeviceChoice::Device("spk-b".into())
            },
        };
        fx.controller
            .apply_selection(selection)
            .expect("переключение");
        assert!(fx.controller.is_running(), "звонок жив");
        assert!(fx.controller.is_muted(), "mute потерян на переключении");
        assert_eq!(
            fx.backend.live_streams(),
            2,
            "утечка потоков на переключении"
        );
    }

    // Mute действует после серии переключений: кадры не уходят.
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    assert_no_frames(&mut fx.frames_rx, Duration::from_millis(300));

    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Потеря выбранного микрофона: передача остановлена, флаг потерян;
/// явный выбор восстанавливает передачу с чистыми флагами.
#[test]
fn lost_microphone_stops_transmission_until_explicit_choice() {
    let mut fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.backend
        .trigger_input_error(StreamErrorCode::DeviceNotAvailable);
    wait_until(|| fx.controller.is_capture_lost(), Duration::from_secs(2));

    // Передача остановлена: кадры «микрофона» не уходят.
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    assert_no_frames(&mut fx.frames_rx, Duration::from_millis(300));

    // Явный выбор: новая сессия, флаг потерь сброшен, передача возобновлена.
    fx.controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-b".into()),
            output: DeviceChoice::System,
        })
        .expect("переключение на явный выбор");
    assert!(!fx.controller.is_capture_lost());
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    assert!(wait_frame(&mut fx.frames_rx, Duration::from_secs(2)).is_some());
}

/// Потеря устройства вывода: флаг потерь поднят, звонок жив.
#[test]
fn lost_output_device_is_reported() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.backend
        .trigger_output_error(StreamErrorCode::PermissionDenied);
    wait_until(|| fx.controller.is_output_lost(), Duration::from_secs(2));
    assert!(fx.controller.is_running(), "звонок не должен умирать");
}

/// Слушать без микрофона можно, если доступен выход: сессия
/// запускается, работает только вывод.
#[test]
fn listening_without_microphone_is_allowed() {
    let fx = Fixture::new(vec![], standard_outputs());
    fx.start();
    let active = fx.controller.active_devices();
    assert!(active.input.is_none());
    assert!(active.output.is_some());
    assert_eq!(fx.backend.live_streams(), 1, "только поток вывода");

    // Звук пиров воспроизводится.
    for packet in peer_packets(3) {
        fx.controller.peer_frame(2, packet);
    }
    std::thread::sleep(Duration::from_millis(150));
    let mut buffer = [0i16; FRAME_SAMPLES];
    fx.backend.pump_playback(&mut buffer);
    assert!(buffer.iter().any(|&sample| sample != 0));
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

// ---------------------------------------------------------------------------
// Локальные проверки: тестовый тон и проверка микрофона.
// ---------------------------------------------------------------------------

/// Локальная проверка динамиков: тон слышен в выводе, исходящих
/// пакетов нет, mute не снят.
#[test]
fn speaker_test_goes_only_to_output() {
    let mut fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    fx.controller.set_muted(true);
    fx.controller.set_speaker_test(true).unwrap();
    assert!(fx.controller.speaker_test());

    // Тик миксера: тон ложится в кольцо воспроизведения.
    std::thread::sleep(Duration::from_millis(100));
    let mut buffer = [0i16; FRAME_SAMPLES];
    fx.backend.pump_playback(&mut buffer);
    assert!(buffer.iter().any(|&sample| sample != 0), "тон молчит");

    // Локальная проверка не создаёт исходящих пакетов и не снимает mute.
    fx.backend.feed_capture(&vec![1_000i16; 2_000]);
    assert_no_frames(&mut fx.frames_rx, Duration::from_millis(300));
    assert!(fx.controller.is_muted());

    fx.controller.set_speaker_test(false).unwrap();
    assert!(!fx.controller.speaker_test());
    fx.controller.stop();
}

/// Проверка микрофона вне звонка: уровень приходит из захвата,
/// остановка обнуляет уровень. Во время звонка второй захват
/// запрещён.
#[test]
fn mic_preview_outside_call_and_guard_during_call() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());

    fx.controller
        .start_mic_preview()
        .expect("проверка вне звонка");
    assert!(fx.controller.mic_preview_active());
    fx.backend.feed_capture(&vec![5_000i16; FRAME_SAMPLES]);
    wait_until(|| fx.controller.input_level() > 0, Duration::from_secs(2));
    fx.controller.stop_mic_preview();
    assert!(!fx.controller.mic_preview_active());
    assert_eq!(fx.controller.input_level(), 0);

    // Во время звонка второй захват поверх активного потока запрещён.
    fx.start();
    assert!(matches!(
        fx.controller.start_mic_preview(),
        Err(AudioError::CaptureBusy)
    ));
    fx.controller.stop();
}

/// Проверка микрофона без устройств ввода: понятная ошибка.
#[test]
fn mic_preview_without_input_device_fails() {
    let fx = Fixture::new(vec![], standard_outputs());
    assert!(matches!(
        fx.controller.start_mic_preview(),
        Err(AudioError::NoInputDevice)
    ));
    assert!(!fx.controller.mic_preview_active());
}

// ---------------------------------------------------------------------------
// Уровни и счётчик потоков.
// ---------------------------------------------------------------------------

/// Усиления настраиваются и ограничиваются диапазоном.
#[test]
fn gains_are_configurable_and_clamped() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.controller.set_input_gain(150);
    fx.controller.set_output_gain(50);
    assert_eq!(fx.controller.input_gain(), 150);
    assert_eq!(fx.controller.output_gain(), 50);
    fx.controller.set_input_gain(1_000);
    fx.controller.set_output_gain(0);
    assert_eq!(fx.controller.input_gain(), GAIN_MAX_PERCENT);
    assert_eq!(fx.controller.output_gain(), 0);
}

/// Счётчик живых потоков возвращается к исходному значению после
/// завершения: запуск, переключение, остановка, повторный запуск.
#[test]
fn live_stream_counter_returns_to_initial() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    assert_eq!(fx.backend.live_streams(), 0);

    fx.start();
    assert_eq!(fx.backend.live_streams(), 2);

    // Переключение на ту же выборку не течёт: старые потоки освобождены,
    // новые открыты.
    fx.controller
        .apply_selection(DeviceSelection::default())
        .expect("переключение");
    assert_eq!(fx.backend.live_streams(), 2);

    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);

    fx.start();
    assert_eq!(fx.backend.live_streams(), 2);
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

/// Отключение гарнитуры во время звонка: устройство исчезает из
/// списка, попытка переключения на него отклоняется, прежний звонок
/// не затрагивается.
#[test]
fn disconnected_headset_is_rejected_on_switch() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    // Гарнитура (mic-b) отключается от системы.
    fx.backend
        .set_inputs(vec![input_device("mic-a", "Микрофон A", true)]);
    let error = fx
        .controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::Device("mic-b".into()),
            output: DeviceChoice::System,
        })
        .expect_err("отключённое устройство должно отклоняться");
    assert!(matches!(error, AudioError::DeviceNotFound));
    assert!(fx.controller.is_running());
    assert_eq!(
        fx.controller
            .active_devices()
            .input
            .as_ref()
            .map(|d| d.id.as_str()),
        Some("mic-a")
    );
}

#[test]
fn speaker_preview_opens_only_selected_output_and_stops_before_call() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.controller
        .apply_selection(DeviceSelection {
            input: DeviceChoice::System,
            output: DeviceChoice::Device("spk-b".into()),
        })
        .unwrap();
    fx.controller.set_speaker_test(true).unwrap();
    assert!(fx.controller.speaker_test());
    assert_eq!(fx.backend.live_streams(), 1);
    assert!(fx.backend.last_plan_for("mic-a").is_none());
    assert!(fx.backend.last_plan_for("spk-b").is_some());
    let mut buffer = [0; FRAME_SAMPLES];
    fx.backend.pump_playback(&mut buffer);
    assert!(buffer.iter().any(|&sample| sample != 0));
    fx.start();
    assert_eq!(fx.backend.live_streams(), 2);
    assert!(!fx.controller.speaker_test());
    fx.controller.stop();
    assert_eq!(fx.backend.live_streams(), 0);
}

#[test]
fn speaker_preview_reports_failure_and_does_not_enable_tone() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.backend.fail_open("spk-a", FakeFailure::DeviceBusy);
    assert!(matches!(
        fx.controller.set_speaker_test(true),
        Err(AudioError::DeviceBusy)
    ));
    assert!(!fx.controller.speaker_test());
    assert_eq!(fx.backend.live_streams(), 0);
}

#[test]
fn speaker_preview_stops_on_device_loss() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.controller.set_speaker_test(true).unwrap();
    fx.backend
        .trigger_output_error(StreamErrorCode::DeviceNotAvailable);
    assert!(!fx.controller.speaker_test());
    assert_eq!(fx.backend.live_streams(), 0);
}

#[test]
fn xrun_preserves_audio_and_invalidated_stream_requires_new_selection() {
    let mut fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.controller.set_speaker_test(true).unwrap();
    fx.backend.trigger_output_error(StreamErrorCode::Xrun);
    assert!(fx.controller.speaker_test());
    fx.start();
    fx.backend.trigger_input_error(StreamErrorCode::Xrun);
    fx.backend.feed_capture(&[1000; FRAME_SAMPLES]);
    assert!(wait_frame(&mut fx.frames_rx, Duration::from_secs(2)).is_some());
    assert!(!fx.controller.is_capture_lost());
    fx.backend
        .trigger_input_error(StreamErrorCode::StreamInvalidated);
    wait_until(|| fx.controller.is_capture_lost(), Duration::from_secs(2));
    assert!(fx.controller.is_running());
}

#[test]
fn playback_uses_all_three_buffered_frames_during_packet_delay() {
    let fx = Fixture::new(standard_inputs(), standard_outputs());
    fx.start();
    for packet in peer_packets(3) {
        fx.controller.peer_frame(2, packet);
    }
    // После заполнения буфера входящих пакетов больше нет. Все три
    // кадра должны дойти до выхода, включая два последних.
    for _ in 0..3 {
        let mut output = [0; FRAME_SAMPLES];
        wait_until(
            || {
                fx.backend.pump_playback(&mut output);
                output.iter().any(|&sample| sample != 0)
            },
            Duration::from_secs(1),
        );
    }
}
