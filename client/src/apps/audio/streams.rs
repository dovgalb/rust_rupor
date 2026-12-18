//! Аудиопотоки одной сессии комнаты: захват микрофона, кодирование,
//! пересылка закодированных кадров и воспроизведение микса.
//!
//! Правила из ТЗ и этапа 09:
//! * в колбэках cpal нельзя блокироваться, логировать и аллоцировать —
//!   в звонке колбэки копируют сэмплы в кольцевые буферы rtrb (преобразование
//!   формата и каналов делает аппаратный слой, см. `backend`);
//! * захват: буфер железа → rtrb-кольцо i16 → поток-энкодер (кадры 20 мс);
//! * приём: кадры → поток-миксер (декодирование на пире, джиттер-буфер
//!   60 мс, суммирование с насыщением) → rtrb-кольцо → колбэк playback;
//! * частота и формат железа согласуются с аудиоконтрактом (`devices`):
//!   сначала 48 kHz, затем системная или доступная частота; отличие
//!   сглаживает ресемплер;
//! * смена устройств перестраивает сессию: старые потоки останавливаются
//!   до открытия новых — второго захвата поверх активного потока нет;
//! * без устройства ввода сессия работает в режиме «только вывод»
//!   (слушать без микрофона можно, если доступен выход);
//! * потеря выбранного микрофона останавливает передачу до явного выбора
//!   нового устройства; воспроизведение продолжается.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use protocol::audio::FRAME_SAMPLES;
use protocol::frame;

use super::backend::{
    AudioBackend, AudioStream, ErrorCallback, StreamErrorCode, MAX_CALLBACK_SAMPLES,
};
use super::codec::{self, AudioCodec, CodecError};
use super::devices::{
    resolve_choice, stream_plans, ActiveDevice, ActiveDevices, DeviceEntry, DeviceSelection,
    StreamPlan, WireFormat,
};
use super::levels::{apply_gain_percent, peak_level, AudioRuntime, ToneGenerator};
use super::mixer::{mix, JitterBuffer};
use super::resample::LinearResampler;

/// Ёмкость кольцевых буферов в сэмплах (1 секунда при 48 kHz). Кольца
/// хранят сэмплы частоты железа: при более низкой частоте буфер
/// пропорционально длиннее, при более высокой — короче.
const RING_SAMPLES: usize = 48_000;

/// Интервал опроса пустого кольца энкодером (кольцо rtrb не блокирующее).
const ENCODER_POLL: Duration = Duration::from_millis(1);

/// Тик миксера: один кадр (20 мс) за итерацию.
const MIXER_TICK: Duration = Duration::from_millis(20);

/// Интервал «говорит» для подсветки в UI.
pub const SPEAKING_WINDOW_MS: u128 = 1_000;

/// Ошибка инициализации или работы аудио.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("нет устройства ввода (микрофона)")]
    NoInputDevice,
    #[error("нет устройства вывода (динамиков)")]
    NoOutputDevice,
    #[error("выбранное устройство недоступно (отключено)")]
    DeviceNotFound,
    #[error("устройство не поддерживает совместимый формат (каналы, частота, формат сэмплов)")]
    UnsupportedFormat,
    #[error("доступ к устройству запрещён")]
    PermissionDenied,
    #[error("аудиосистема занята")]
    DeviceBusy,
    #[error("захват уже активен: второй поток поверх активного запрещён")]
    CaptureBusy,
    #[error("аудиопоток: {0}")]
    Cpal(#[from] cpal::Error),
    #[error("кодек: {0}")]
    Codec(#[from] CodecError),
}

/// Событие из сетевого потока в миксер.
pub enum AudioEvent {
    /// Закодированный кадр пиров (Opus payload без заголовка).
    Frame { user_id: u64, packet: Vec<u8> },
    /// Участник покинул комнату: выбросить его декодер и джиттер-буфер.
    PeerLeft { user_id: u64 },
    /// Смена комнаты: сбросить все слоты участников.
    Reset,
}

/// Параметры запуска аудиосессии.
pub struct SessionParams<'a> {
    /// Пользователь для заголовка исходящих кадров.
    pub user_id: u64,
    /// Закодированные кадры в сетевой поток.
    pub frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    /// События пиров от сетевого потока.
    pub events_rx: std::sync::mpsc::Receiver<AudioEvent>,
    /// Запрошенный выбор устройств.
    pub selection: &'a DeviceSelection,
    /// Аппаратный слой: тесты подменяют его фейковым адаптером.
    pub backend: &'a dyn AudioBackend,
    /// Разделяемое состояние звуковой подсистемы (уровни, усиление, флаги).
    pub runtime: Arc<AudioRuntime>,
}

/// Буфер и слот ошибки принадлежат конкретной попытке открытия.
/// После отказа драйвера следующая попытка получает чистые буферы.
struct StartedStream<T> {
    stream: Box<dyn AudioStream>,
    rate: u32,
    buffer: T,
    error: Arc<AtomicU8>,
}

/// Группируем дискретные частоты без превращения их в сплошной диапазон.
fn log_capabilities(direction: &str, entry: &DeviceEntry) {
    let mut groups = BTreeMap::new();
    for range in &entry.ranges {
        groups
            .entry((range.format, range.channels))
            .or_insert_with(Vec::new)
            .push((range.min_rate, range.max_rate));
    }
    for ((format, channels), mut rates) in groups {
        rates.sort_unstable();
        rates.dedup();
        let hz = rates
            .into_iter()
            .map(|(min, max)| {
                if min == max {
                    min.to_string()
                } else {
                    format!("{min}–{max}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "[audio] {direction} {:?}, {format:?}, каналов={channels}, Гц: {hz}",
            entry.name
        );
    }
}

fn start_stream<T>(
    entry: &DeviceEntry,
    direction: &str,
    preferred: WireFormat,
    open: impl Fn(&StreamPlan, ErrorCallback) -> Result<(Box<dyn AudioStream>, T), AudioError>,
) -> Result<StartedStream<T>, AudioError> {
    let name = &entry.name;
    let plans = stream_plans(entry, preferred);
    eprintln!(
        "[audio] {direction} {name:?}, системное={}, частота по умолчанию={} Гц, вариантов={}",
        entry.is_default,
        entry.default_rate,
        plans.len()
    );
    log_capabilities(direction, entry);
    // Ограничиваем число повторов на драйверах с сотнями комбинаций.
    const MAX_ATTEMPTS: usize = 16;
    for plan in plans.iter().take(MAX_ATTEMPTS) {
        let error = Arc::new(AtomicU8::new(0));
        let slot = error.clone();
        let callback = Box::new(move |code| store_first_error(&slot, code));
        let mut stage = "открытие";
        let result = open(plan, callback).and_then(|(stream, buffer)| {
            stage = "запуск";
            stream.play()?;
            Ok(StartedStream {
                stream,
                rate: plan.rate,
                buffer,
                error,
            })
        });
        match result {
            Ok(started) => {
                eprintln!(
                    "[audio] {direction} {name:?} запущен, {} Гц, каналов={}, {:?}",
                    plan.rate, plan.channels, plan.format
                );
                return Ok(started);
            }
            Err(error) => {
                eprintln!(
                    "[audio] {direction} {name:?}, {} Гц, каналов={}, {:?}, {stage}: {error}",
                    plan.rate, plan.channels, plan.format
                );
                if !matches!(error, AudioError::UnsupportedFormat) {
                    return Err(error);
                }
            }
        }
    }
    eprintln!(
        "[audio] {direction} {name:?}, совместимый формат не найден, проверено {} из {}",
        plans.len().min(MAX_ATTEMPTS),
        plans.len()
    );
    Err(AudioError::UnsupportedFormat)
}

fn start_capture(
    backend: &dyn AudioBackend,
    entry: &DeviceEntry,
) -> Result<StartedStream<rtrb::Consumer<i16>>, AudioError> {
    start_stream(entry, "вход", WireFormat::I16, |plan, on_error| {
        let (mut producer, consumer) = rtrb::RingBuffer::<i16>::new(RING_SAMPLES);
        let stream = backend.open_input(
            entry,
            plan,
            Box::new(move |samples| {
                let _ = producer.push_entire_slice(samples);
            }),
            on_error,
        )?;
        Ok((stream, consumer))
    })
}

fn start_playback(
    backend: &dyn AudioBackend,
    entry: &DeviceEntry,
) -> Result<StartedStream<rtrb::Producer<i16>>, AudioError> {
    start_stream(entry, "выход", WireFormat::F32, |plan, on_error| {
        let (producer, mut consumer) = rtrb::RingBuffer::<i16>::new(RING_SAMPLES);
        let stream = backend.open_output(
            entry,
            plan,
            Box::new(move |samples| {
                let (_, rest) = consumer.pop_partial_slice(samples);
                rest.fill(0);
            }),
            on_error,
        )?;
        Ok((stream, producer))
    })
}

pub(super) struct SpeakerPreview(StartedStream<()>);

impl SpeakerPreview {
    /// Опрос из интерфейса, чтобы не писать в лог из колбэка CPAL.
    pub(super) fn failed(&self) -> bool {
        if let Some(code) = take_error_code(&self.0.error) {
            eprintln!("[audio] выход (проверка): {}", code.text());
            return true;
        }
        false
    }
}

/// Вне звонка открывается только выход. Тон синтезируется сразу на
/// частоте выбранного устройства, без захвата, микшера и сетевых каналов.
pub(super) fn open_speaker_preview(
    backend: &dyn AudioBackend,
    selection: &DeviceSelection,
    runtime: Arc<AudioRuntime>,
) -> Result<SpeakerPreview, AudioError> {
    let outputs = backend
        .output_devices()
        .inspect_err(|e| eprintln!("[audio] список выходов: {e}"))?;
    let entry = resolve_choice(&outputs, &selection.output)
        .and_then(|entry| entry.ok_or(AudioError::NoOutputDevice))
        .inspect_err(|e| eprintln!("[audio] проверка динамиков: {e}"))?;
    let preview = start_stream(
        entry,
        "выход (проверка)",
        WireFormat::F32,
        |plan, on_error| {
            let mut tone = ToneGenerator::new(plan.rate);
            let runtime = runtime.clone();
            let stream = backend.open_output(
                entry,
                plan,
                Box::new(move |samples| {
                    tone.fill_frame(samples);
                    apply_gain_percent(samples, runtime.output_gain());
                }),
                on_error,
            )?;
            Ok((stream, ()))
        },
    )?;
    Ok(SpeakerPreview(preview))
}

/// Аудиосессия комнаты. Создаётся при входе в комнату и при каждой
/// перестройке потоков, уничтожается при выходе/обрыве. Держит потоки
/// живыми, пока существует; деструктор останавливает потоки и рабочие
/// нити.
pub struct AudioSession {
    // Потоки хранятся только чтобы жить вместе с сессией: их деструкторы
    // останавливают захват/воспроизведение. `None` — направления нет
    // (вход отсутствует: режим «только вывод»).
    #[allow(dead_code)]
    input_stream: Option<Box<dyn AudioStream>>,
    #[allow(dead_code)]
    output_stream: Option<Box<dyn AudioStream>>,
    /// Фактически использованные устройства (для отчёта UI).
    input_device: Option<ActiveDevice>,
    output_device: Option<ActiveDevice>,
    encoder_handle: Option<JoinHandle<()>>,
    mixer_handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    mute: Arc<AtomicBool>,
}

impl AudioSession {
    /// Запустить аудио: `user_id` — для заголовка исходящих кадров,
    /// `frames_tx` — закодированные кадры в сетевой поток,
    /// `events_rx` — события пиров от сетевого потока.
    ///
    /// Потоки открываются до запуска нитей: при частичном сбое всё
    /// открытое освобождается деструкторами, нити не стартуют.
    pub fn new(params: SessionParams) -> Result<Self, AudioError> {
        let SessionParams {
            user_id,
            frames_tx,
            events_rx,
            selection,
            backend,
            runtime,
        } = params;

        let inputs = backend
            .input_devices()
            .inspect_err(|e| eprintln!("[audio] список входов: {e}"))?;
        let input_entry = resolve_choice(&inputs, &selection.input)
            .inspect_err(|e| eprintln!("[audio] выбор микрофона: {e}"))?;
        let capture = input_entry
            .map(|entry| start_capture(backend, entry))
            .transpose()?;
        if capture.is_none() {
            eprintln!("[audio] нет микрофона, запускаем только воспроизведение");
        }

        // При запуске микрофона Bluetooth-гарнитура может сменить профиль.
        // Запрашиваем доступные выходы и частоты уже после этого перехода.
        let outputs = backend
            .output_devices()
            .inspect_err(|e| eprintln!("[audio] список выходов: {e}"))?;
        let output_entry = resolve_choice(&outputs, &selection.output)
            .and_then(|entry| entry.ok_or(AudioError::NoOutputDevice))
            .inspect_err(|e| eprintln!("[audio] выбор динамиков: {e}"))?;
        let StartedStream {
            stream: output_stream,
            rate: output_rate,
            buffer: playback_prod,
            error: output_error,
        } = start_playback(backend, output_entry)?;
        let output_device = Some(ActiveDevice {
            id: output_entry.id.clone(),
            name: output_entry.name.clone(),
        });
        let input_device = input_entry.map(|entry| ActiveDevice {
            id: entry.id.clone(),
            name: entry.name.clone(),
        });

        let stop = Arc::new(AtomicBool::new(false));
        let mute = Arc::new(AtomicBool::new(false));
        let mut input_stream = None;
        let encoder_handle = capture.map(|capture| {
            input_stream = Some(capture.stream);
            // Не отправляем звук, накопившийся за время открытия выхода.
            let mut consumer = capture.buffer;
            if let Ok(chunk) = consumer.read_chunk(consumer.slots()) {
                chunk.commit_all();
            }
            let context = EncoderContext {
                stop: stop.clone(),
                mute: mute.clone(),
                runtime: runtime.clone(),
                input_error: capture.error,
            };
            thread::Builder::new()
                .name("rupor-encode".into())
                .spawn(move || {
                    encoder_loop(context, user_id, consumer, capture.rate, frames_tx);
                })
                .expect("spawn encode thread")
        });

        let mixer_handle = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("rupor-mix".into())
                .spawn(move || {
                    mixer_loop(
                        stop,
                        runtime,
                        output_error,
                        events_rx,
                        output_rate,
                        playback_prod,
                    );
                })
                .expect("spawn mixer thread")
        };

        Ok(Self {
            input_stream,
            output_stream: Some(output_stream),
            input_device,
            output_device,
            encoder_handle,
            mixer_handle: Some(mixer_handle),
            stop,
            mute,
        })
    }

    /// Флаг mute: сетевой поток выставляет, энкодер читает.
    pub fn mute_flag(&self) -> Arc<AtomicBool> {
        self.mute.clone()
    }

    /// Фактически используемые устройства сессии.
    pub fn active_devices(&self) -> ActiveDevices {
        ActiveDevices {
            input: self.input_device.clone(),
            output: self.output_device.clone(),
        }
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.encoder_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.mixer_handle.take() {
            let _ = handle.join();
        }
        // Потоки останавливаются деструкторами стримов (после join нитей).
    }
}

/// Проверка микрофона вне звонка: захват без кодирования и отправки.
/// Уровень пишется в [`AudioRuntime`]; звук в сеть не уходит.
pub struct MicPreview {
    // Деструктор останавливает захват.
    #[allow(dead_code)]
    stream: Box<dyn AudioStream>,
    handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl Drop for MicPreview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Открыть проверку микрофона по запросу выбора входа.
pub fn open_mic_preview(
    backend: &dyn AudioBackend,
    selection: &DeviceSelection,
    runtime: Arc<AudioRuntime>,
) -> Result<MicPreview, AudioError> {
    let inputs = backend
        .input_devices()
        .inspect_err(|e| eprintln!("[audio] список входов: {e}"))?;
    let entry = resolve_choice(&inputs, &selection.input)
        .and_then(|entry| entry.ok_or(AudioError::NoInputDevice))
        .inspect_err(|e| eprintln!("[audio] проверка микрофона: {e}"))?;
    let StartedStream {
        stream,
        buffer: capture_cons,
        error: input_error,
        ..
    } = start_capture(backend, entry)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = stop.clone();
    let handle = thread::Builder::new()
        .name("rupor-mic-preview".into())
        .spawn(move || preview_loop(stop_for_thread, runtime, input_error, capture_cons))
        .expect("spawn mic preview thread");
    Ok(MicPreview {
        stream,
        handle: Some(handle),
        stop,
    })
}

/// Сложить первую ошибку потока в слот: колбэк не блокируется и не
/// аллоцирует (атомарный CAS); текст печатает рабочий поток.
fn store_first_error(slot: &AtomicU8, code: StreamErrorCode) {
    let _ = slot.compare_exchange(0, code.slot(), Ordering::Relaxed, Ordering::Relaxed);
}

/// Забрать код ошибки потока из слота (0 — ошибки нет). Рабочий поток.
fn take_error_code(slot: &AtomicU8) -> Option<StreamErrorCode> {
    StreamErrorCode::from_slot(slot.swap(0, Ordering::Relaxed))
}

/// Разделяемое состояние потока-энкодера: флаги сессии и подсистемы.
struct EncoderContext {
    stop: Arc<AtomicBool>,
    mute: Arc<AtomicBool>,
    runtime: Arc<AudioRuntime>,
    input_error: Arc<AtomicU8>,
}

/// Поток-энкодер: кадры 20 мс из кольца → усиление → Opus → заголовок → сеть.
///
/// Кольцо хранит сэмплы частоты железа; если она отличается от контрактной
/// (48 kHz), сэмплы ресемплируются перед кодированием. Уровень входа
/// измеряется до усиления и mute: индикатор работает и на mute. Потеря
/// микрофона останавливает передачу (кадры не кодируются), уровень
/// обнуляется.
fn encoder_loop(
    context: EncoderContext,
    user_id: u64,
    mut capture_cons: rtrb::Consumer<i16>,
    input_rate: u32,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    let mut codec = match codec::new_encode_codec() {
        Ok(codec) => codec,
        Err(e) => {
            eprintln!("кодировщик не запущен: {e}");
            return;
        }
    };
    let contract_rate = protocol::audio::SAMPLE_RATE_HZ;
    let resample = input_rate != contract_rate;
    let mut resampler = LinearResampler::new(input_rate, contract_rate);
    let mut hardware = [0i16; FRAME_SAMPLES];
    // Накопитель контрактной частоты: кадр кодируется только целиком.
    let mut pcm: Vec<i16> = Vec::with_capacity(FRAME_SAMPLES * 2);
    let mut seq: u32 = 0;

    'outer: while !context.stop.load(Ordering::Relaxed) {
        // Ошибки потока приходят рабочему потоку кодом, не колбэком.
        if let Some(code) = take_error_code(&context.input_error) {
            if code.is_lost() {
                // Выбранный микрофон потерян: передача остановлена до
                // явного выбора нового устройства.
                context.runtime.set_capture_lost(true);
                context.runtime.set_input_level(0);
            }
            eprintln!("[audio] микрофон: {}", code.text());
        }
        if context.runtime.capture_lost() {
            // Передача остановлена: кольцо заполняется, кадры отбрасываются
            // колбэком (детерминированно). Возобновление — только новая
            // сессия с явным выбором устройства.
            thread::sleep(ENCODER_POLL);
            continue;
        }
        let (filled, _) = capture_cons.pop_partial_slice(&mut hardware);
        if filled.is_empty() {
            thread::sleep(ENCODER_POLL);
            continue;
        }
        // Уровень входа для индикатора UI: до усиления и до mute.
        context.runtime.set_input_level(peak_level(filled));
        if resample {
            resampler.process(filled, &mut pcm);
        } else {
            pcm.extend_from_slice(filled);
        }
        while pcm.len() >= FRAME_SAMPLES {
            if context.mute.load(Ordering::Relaxed) {
                // Mute: кадр вычитан из накопителя, но не кодируется.
                pcm.drain(..FRAME_SAMPLES);
                continue;
            }
            // Усиление входа с защитой от перегрузки (насыщение до i16).
            apply_gain_percent(&mut pcm[..FRAME_SAMPLES], context.runtime.input_gain());
            match codec.encode(&pcm[..FRAME_SAMPLES]) {
                Ok(payload) => {
                    let mut frame = frame::build_header(user_id, seq).to_vec();
                    frame.extend_from_slice(&payload);
                    if frames_tx.send(frame).is_err() {
                        break 'outer; // сетевой поток завершён
                    }
                }
                Err(e) => eprintln!("opus encode: {e}"),
            }
            seq = seq.wrapping_add(1);
            pcm.drain(..FRAME_SAMPLES);
        }
    }
}

/// Слот участника: свой декодер и джиттер-буфер.
struct PeerSlot {
    decoder: Box<dyn AudioCodec>,
    jitter: JitterBuffer,
}

/// Поток-миксер: тик 20 мс — вычит события пиров, декодирует кадры,
/// смешивает и кладёт микс в кольцо воспроизведения. Микс всегда в
/// контрактной частоте (48 kHz); если железо играет на другой частоте,
/// микс ресемплится перед записью в кольцо. Включённая локальная
/// проверка динамиков заменяет микс тестовым сигналом: тон идёт только
/// в вывод, в сеть не кодируется и mute не снимает.
fn mixer_loop(
    stop: Arc<AtomicBool>,
    runtime: Arc<AudioRuntime>,
    output_error: Arc<AtomicU8>,
    events_rx: std::sync::mpsc::Receiver<AudioEvent>,
    output_rate: u32,
    mut playback_prod: rtrb::Producer<i16>,
) {
    let contract_rate = protocol::audio::SAMPLE_RATE_HZ;
    let resample = output_rate != contract_rate;
    let mut resampler = LinearResampler::new(contract_rate, output_rate);
    let mut resampled: Vec<i16> = Vec::with_capacity(FRAME_SAMPLES);
    // За один тик выход потребляет 20 мс на своей частоте.
    let mut tone_buffer = vec![0i16; (output_rate / 50) as usize];
    let mut tone: Option<ToneGenerator> = None;
    let mut slots: HashMap<u64, PeerSlot> = HashMap::new();
    let mut decode_buf = vec![0i16; codec::DECODE_BUFFER_SAMPLES];

    while !stop.load(Ordering::Relaxed) {
        if let Some(code) = take_error_code(&output_error) {
            if code.is_lost() {
                // Устройство вывода потеряно: воспроизведение остановлено,
                // звонок жив до явного выбора нового устройства.
                runtime.set_output_lost(true);
            }
            eprintln!("[audio] воспроизведение: {}", code.text());
        }
        // 1. События сети (неблокирующий вычит).
        while let Ok(event) = events_rx.try_recv() {
            match event {
                AudioEvent::Frame { user_id, packet } => {
                    // Слот участника создаётся по первому кадру; если
                    // декодировщик не запустился, поток завершается.
                    let slot = match slots.entry(user_id) {
                        std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                        std::collections::hash_map::Entry::Vacant(vacant) => {
                            match codec::new_decode_codec() {
                                Ok(decoder) => vacant.insert(PeerSlot {
                                    decoder,
                                    jitter: JitterBuffer::new(),
                                }),
                                Err(e) => {
                                    eprintln!("декодировщик не запущен: {e}");
                                    return;
                                }
                            }
                        }
                    };
                    match slot.decoder.decode(&packet, &mut decode_buf) {
                        Ok(samples) if samples == FRAME_SAMPLES => {
                            slot.jitter.push(decode_buf[..samples].to_vec());
                        }
                        // Пакет другого размера или битый — пропускаем
                        // (payload не логируется по ТЗ).
                        Ok(_) | Err(_) => {}
                    }
                }
                AudioEvent::PeerLeft { user_id } => {
                    slots.remove(&user_id);
                }
                AudioEvent::Reset => {
                    slots.clear();
                }
            }
        }

        // 2. Тик: локальная проверка динамиков или по одному кадру
        //    на участника.
        if runtime.test_tone() {
            if tone.is_none() {
                tone = Some(ToneGenerator::new(output_rate));
            }
            if let Some(generator) = tone.as_mut() {
                generator.fill_frame(&mut tone_buffer);
            }
            // Усиление выхода с защитой от перегрузки.
            apply_gain_percent(&mut tone_buffer, runtime.output_gain());
            let _ = playback_prod.push_entire_slice(&tone_buffer);
            thread::sleep(MIXER_TICK);
            continue;
        }
        tone = None;

        let mut frames: Vec<Vec<i16>> = Vec::new();
        for slot in slots.values_mut() {
            if let Some(frame) = slot.jitter.pop_playout() {
                frames.push(frame);
            }
        }
        if !frames.is_empty() {
            let refs: Vec<&[i16]> = frames.iter().map(|f| f.as_slice()).collect();
            let mut mixed = mix(&refs);
            let target: &mut [i16] = if resample {
                resampled.clear();
                resampler.process(&mixed, &mut resampled);
                &mut resampled
            } else {
                &mut mixed
            };
            // Усиление выхода с защитой от перегрузки.
            apply_gain_percent(target, runtime.output_gain());
            // Кольцо переполнено (отставание воспроизведения) — кадр
            // отбрасывается целиком.
            if !target.is_empty() {
                let _ = playback_prod.push_entire_slice(target);
            }
        }

        thread::sleep(MIXER_TICK);
    }
}

/// Нить проверки микрофона: уровень из кольца, без кодирования и сети.
fn preview_loop(
    stop: Arc<AtomicBool>,
    runtime: Arc<AudioRuntime>,
    input_error: Arc<AtomicU8>,
    mut capture_cons: rtrb::Consumer<i16>,
) {
    let mut buffer = [0i16; MAX_CALLBACK_SAMPLES];
    while !stop.load(Ordering::Relaxed) {
        if let Some(code) = take_error_code(&input_error) {
            runtime.set_input_level(0);
            eprintln!("[audio] микрофон (проверка): {}", code.text());
        }
        let (filled, _) = capture_cons.pop_partial_slice(&mut buffer);
        if !filled.is_empty() {
            runtime.set_input_level(peak_level(filled));
        }
        thread::sleep(ENCODER_POLL);
    }
}
