//! Приёмочные тесты этапа 10: настройки звука и сохранение выбора.
//!
//! Репозиторий проверяется во временном каталоге: сохранение,
//! восстановление после «перезапуска», сброс, повреждённый файл,
//! неизвестная версия, ошибка записи и отсутствие устройств. Сценарий
//! «подключиться → выключить микрофон → сменить гарнитуру → проверить
//! динамики → вернуться в чат» прогоняется через настоящий контроллер
//! звука с фейковым адаптером: микрофон остаётся выключенным, звонок
//! жив, тестовый сигнал в сеть не уходит.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use protocol::{ClientMessage, ServerMessage};

use client::apps::audio::control::{AudioController, AudioService};
use client::apps::audio::devices::{
    ConfigRange, DeviceChoice, DeviceEntry, DeviceSelection, WireFormat,
};
use client::apps::audio::streams::AudioError;
use client::apps::audio::CpalAudioController;
use client::apps::settings::models::{AudioSettings, SETTINGS_VERSION};
use client::apps::settings::repositories::{
    FileSettingsRepository, MemorySettingsRepository, SettingsRepository,
};
use client::apps::settings::services::SettingsService;
use client::di::ClientContainer;
use client::infrastructure::state::{RepaintHook, UiCommand};

/// Фейковый аудиоадаптер: общий файл тестов. Каждый тест-бинарник
/// использует свою часть API, поэтому dead_code неиспользуемых методов
/// подавляется на уровне объявления модуля.
#[allow(dead_code)]
#[path = "support/fake_backend.rs"]
mod fake_backend;
use fake_backend::FakeBackend;

#[allow(dead_code)]
mod support;
use support::{Harness, TestClock, TestTransportHandle};

/// Уникальный временный каталог для тестов репозитория.
fn temp_dir(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rupor-settings-flow-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("временный каталог");
    dir
}

fn repo_in(name: &str) -> (PathBuf, FileSettingsRepository) {
    let dir = temp_dir(name);
    let path = dir.join("settings.json");
    (path.clone(), FileSettingsRepository::new(path))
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

/// Стандартная пара устройств: два микрофона (гарнитуры) и один динамик.
fn standard_devices() -> (Vec<DeviceEntry>, Vec<DeviceEntry>) {
    (
        vec![
            input_device("mic-a", "Микрофон A", true),
            input_device("mic-b", "Гарнитура B", false),
        ],
        vec![output_device("spk-a", "Колонки", true)],
    )
}

/// Ждать условия с таймаутом (сетевой цикл и рабочие потоки асинхронны).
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

/// Срок ожидания состояния в сценарном тесте.
const SCENARIO_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Репозиторий во временном каталоге.
// ---------------------------------------------------------------------------

/// Сохранение и чтение: «перезапуск» — новый экземпляр репозитория
/// на том же пути.
#[test]
fn repository_round_trip_and_restart() {
    let (path, repo) = repo_in("round-trip");
    let draft = AudioSettings::new(
        DeviceChoice::Device("mic-b".into()),
        DeviceChoice::Device("spk-a".into()),
        120,
        90,
    );
    repo.save(&draft).expect("запись");
    // Перезапуск: файл на месте, настройки читаются без потерь.
    let restored = FileSettingsRepository::new(path)
        .load()
        .expect("чтение")
        .expect("настройки");
    assert_eq!(restored, draft);
    assert_eq!(restored.version, SETTINGS_VERSION);
}

/// Сброс: запись значений по умолчанию заменяет прежний выбор.
#[test]
fn repository_reset_replaces_file() {
    let (path, repo) = repo_in("reset");
    repo.save(&AudioSettings::new(
        DeviceChoice::Device("mic-b".into()),
        DeviceChoice::System,
        150,
        80,
    ))
    .expect("запись");
    // «Восстановить по умолчанию» + «Применить»: файл перезаписан.
    repo.save(&AudioSettings::defaults()).expect("сброс");
    let restored = FileSettingsRepository::new(path).load().expect("чтение");
    assert_eq!(restored, Some(AudioSettings::defaults()));
}

/// Атомарность: после записи временных файлов не остаётся.
#[test]
fn repository_save_leaves_no_temp_files() {
    let dir = temp_dir("atomic");
    let repo = FileSettingsRepository::new(dir.join("settings.json"));
    repo.save(&AudioSettings::defaults()).expect("запись");
    let entries: Vec<_> = std::fs::read_dir(&dir).expect("чтение каталога").collect();
    assert_eq!(entries.len(), 1, "в каталоге только файл настроек");
}

// ---------------------------------------------------------------------------
// Загрузка при запуске и сервис применения.
// ---------------------------------------------------------------------------

/// Выбор восстанавливается после «перезапуска», но микрофон не
/// включается автоматически: звонок не запущен, потоков нет.
#[test]
fn restore_after_restart_without_enabling_capture() {
    let (inputs, outputs) = standard_devices();
    let backend = Arc::new(FakeBackend::new(inputs, outputs));
    let controller = CpalAudioController::new(backend.clone());
    let audio: Arc<dyn AudioService> = Arc::new(controller);

    // Первый «запуск»: пользователь выбрал гарнитуру B и усиление.
    let dir = temp_dir("restore");
    let repo_path = dir.join("settings.json");
    {
        let service = SettingsService::new(
            audio.clone(),
            Arc::new(FileSettingsRepository::new(repo_path.clone())),
        );
        let draft = AudioSettings::new(
            DeviceChoice::Device("mic-b".into()),
            DeviceChoice::System,
            130,
            100,
        );
        let outcome = service.apply(&draft);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(outcome.save_warning.is_none());
    }

    // «Перезапуск»: новый контроллер и сервис, загрузка выбора.
    let controller2 = Arc::new(CpalAudioController::new(backend.clone()));
    let audio2: Arc<dyn AudioService> = controller2.clone();
    let service2 = SettingsService::new(
        audio2.clone(),
        Arc::new(FileSettingsRepository::new(repo_path)),
    );
    service2.restore_saved();
    assert!(service2.startup_warning().is_none());
    assert_eq!(
        audio2.selection().input,
        DeviceChoice::Device("mic-b".into())
    );
    assert_eq!(audio2.input_gain(), 130);
    // Загрузка не включает захват: звонок стартует только по входу
    // в комнату.
    assert!(!controller2.is_running());
    assert_eq!(backend.live_streams(), 0);
}

/// Исчезнувшее устройство при загрузке: предупреждение и системный
/// выбор вместо него.
#[test]
fn restore_missing_device_falls_back_to_system() {
    let (inputs, outputs) = standard_devices();
    let backend = Arc::new(FakeBackend::new(inputs, outputs));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    let repo = MemorySettingsRepository::new();
    repo.save(&AudioSettings::new(
        DeviceChoice::Device("mic-gone".into()),
        DeviceChoice::System,
        100,
        100,
    ))
    .expect("запись");
    let service = SettingsService::new(audio.clone(), Arc::new(repo));
    service.restore_saved();
    let warning = service.startup_warning().expect("предупреждение");
    assert!(warning.contains("mic-gone"), "{warning}");
    assert!(warning.contains("недоступно"), "{warning}");
    assert_eq!(audio.selection().input, DeviceChoice::System);
}

/// Повреждённый файл: предупреждение, значения по умолчанию.
#[test]
fn restore_corrupted_file_warns() {
    let (path, _) = repo_in("corrupted");
    std::fs::write(&path, "{ это не json").expect("запись мусора");
    let backend = Arc::new(FakeBackend::new(standard_devices().0, standard_devices().1));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    let service = SettingsService::new(audio, Arc::new(FileSettingsRepository::new(path)));
    service.restore_saved();
    let warning = service.startup_warning().expect("предупреждение");
    assert!(warning.contains("повреждён"), "{warning}");
    assert_eq!(service.current(), AudioSettings::defaults());
}

/// Неизвестная версия: предупреждение, файл не перезаписан.
#[test]
fn restore_unknown_version_keeps_file() {
    let (path, _) = repo_in("unknown-version");
    let json = serde_json::json!({
        "version": SETTINGS_VERSION + 100,
        "input": "System",
        "output": "System",
        "input_gain_percent": 100,
        "output_gain_percent": 100,
    });
    std::fs::write(&path, serde_json::to_string(&json).expect("json")).expect("запись");
    let backend = Arc::new(FakeBackend::new(standard_devices().0, standard_devices().1));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    let service = SettingsService::new(audio, Arc::new(FileSettingsRepository::new(path.clone())));
    service.restore_saved();
    assert!(service
        .startup_warning()
        .expect("предупреждение")
        .contains("не поддерживается"));
    // Файл чужой версии не затёрт без явного действия.
    let text = std::fs::read_to_string(&path).expect("чтение");
    assert!(
        text.contains(&format!("\"version\":{}", SETTINGS_VERSION + 100)),
        "файл перезаписан: {text}"
    );
}

/// Ошибка записи: применение удалось, выбор действует, пользователь
/// предупреждён «до завершения приложения».
#[test]
fn apply_with_write_failure_explains() {
    let (inputs, outputs) = standard_devices();
    let backend = Arc::new(FakeBackend::new(inputs, outputs));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    // Родительский путь занят файлом: каталог не создать, запись
    // падает (кроссплатформенная имитация отсутствия прав).
    let blocker = temp_dir("write-error");
    let blocker_file = blocker.join("blocker");
    std::fs::write(&blocker_file, "заметка").expect("файл-блокатор");
    let repo = FileSettingsRepository::new(blocker_file.join("settings.json"));
    let service = SettingsService::new(audio.clone(), Arc::new(repo));

    let outcome = service.apply(&AudioSettings::defaults());
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    // Выбор применён (звук бы работал), запись — нет.
    assert_eq!(audio.selection(), DeviceSelection::default());
    let warning = outcome.save_warning.expect("пояснение о записи");
    assert!(
        warning.contains("действуют до завершения приложения"),
        "{warning}"
    );
}

/// Отсутствие устройств: применение сообщает понятную причину.
#[test]
fn apply_without_devices_reports_clearly() {
    let backend = Arc::new(FakeBackend::new(vec![], vec![]));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    let service = SettingsService::new(audio.clone(), Arc::new(MemorySettingsRepository::new()));
    // Выход отсутствует: системный выбор не находит устройство.
    let outcome = service.apply(&AudioSettings::defaults());
    let error = outcome.error.expect("ошибка");
    assert!(error.contains("вывода"), "{error}");

    // Конкретное устройство при пустом списке — исчезнувшее.
    let outcome = service.apply(&AudioSettings::new(
        DeviceChoice::Device("mic-x".into()),
        DeviceChoice::System,
        100,
        100,
    ));
    let error = outcome.error.expect("ошибка");
    assert!(error.contains("недоступно"), "{error}");
    assert!(service.startup_warning().is_none());
}

/// Отмена: локальные проверки остановлены, действующие значения
/// возвращены черновику; выбор в сервисе не изменён.
#[test]
fn cancel_stops_checks_and_restores_values() {
    let (inputs, outputs) = standard_devices();
    let backend = Arc::new(FakeBackend::new(inputs, outputs));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    let service = SettingsService::new(audio.clone(), Arc::new(MemorySettingsRepository::new()));
    audio.set_speaker_test(true).unwrap();
    audio.start_mic_preview().expect("проверка микрофона");

    let current = service.cancel();
    assert!(!audio.speaker_test(), "тест динамиков не остановлен");
    assert!(
        !audio.mic_preview_active(),
        "проверка микрофона не остановлена"
    );
    assert_eq!(current, service.current());
}

// ---------------------------------------------------------------------------
// Сценарий приёмки: подключиться → выключить микрофон → сменить
// гарнитуру → проверить динамики → вернуться в чат.
// ---------------------------------------------------------------------------

#[test]
fn scenario_headset_switch_keeps_mute_and_call() {
    let (inputs, outputs) = standard_devices();
    let backend = Arc::new(FakeBackend::new(inputs, outputs));
    let controller = Arc::new(CpalAudioController::new(backend.clone()));
    let transport = TestTransportHandle::new();
    let clock = Arc::new(TestClock::new());
    let repaint: RepaintHook = Arc::new(|| {});
    let dir = temp_dir("scenario");
    let repo_path = dir.join("settings.json");

    // Один объект контроллера: сетевой поток — как AudioController,
    // настройки — как AudioService (как в боевой сборке).
    let audio_service: Arc<dyn AudioService> = controller.clone();
    let audio_controller: Arc<dyn AudioController> = controller.clone();
    let settings = Arc::new(SettingsService::new(
        audio_service.clone(),
        Arc::new(FileSettingsRepository::new(repo_path.clone())),
    ));
    let container = ClientContainer::with_dependencies(
        repaint,
        clock,
        transport.factory(),
        audio_controller,
        audio_service.clone(),
        settings.clone(),
        Arc::new(client::apps::auth::repositories::MemoryCredentialsRepository::new()),
    );

    // 1. Подключение: сервер выдаёт сессию.
    container.commands.send(UiCommand::Connect {
        server: "ws://rupor.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    transport.push_message(&ServerMessage::Ready {
        token: Some("token-1".into()),
        user_id: 1,
        username: "anya".into(),
    });
    wait_until(|| container.state.snapshot().connected, SCENARIO_TIMEOUT);

    // 2. Вход в голосовой канал: звонок активен, звук запущен.
    container
        .commands
        .send(UiCommand::JoinVoiceChannel { channel_id: 7 });
    transport.push_message(&ServerMessage::VoiceChannelState {
        channel_id: 7,
        guild_id: 1,
        name: "Гостиная".into(),
        members: vec![],
    });
    wait_until(|| controller.is_running(), SCENARIO_TIMEOUT);
    let active = controller.active_devices();
    assert_eq!(active.input.as_ref().map(|d| d.id.as_str()), Some("mic-a"));

    // 3. Микрофон выключен.
    container.commands.send(UiCommand::SetMuted(true));
    wait_until(|| controller.is_muted(), SCENARIO_TIMEOUT);
    assert!(container.state.snapshot().muted);

    // 4. Смена гарнитуры в настройках (нажатие «Применить»).
    let draft = AudioSettings::new(
        DeviceChoice::Device("mic-b".into()),
        DeviceChoice::Device("spk-a".into()),
        120,
        90,
    );
    let outcome = settings.apply(&draft);
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    assert!(outcome.save_warning.is_none());
    // Звонок и mute сохранены, устройства перестроены.
    assert!(controller.is_running(), "звонок не сохранён");
    assert!(controller.is_muted(), "mute не сохранён при смене");
    let active = controller.active_devices();
    assert_eq!(active.input.as_ref().map(|d| d.id.as_str()), Some("mic-b"));
    assert_eq!(active.output.as_ref().map(|d| d.id.as_str()), Some("spk-a"));
    // Выбор сохранён в файл.
    let saved = FileSettingsRepository::new(repo_path)
        .load()
        .expect("чтение")
        .expect("настройки");
    assert_eq!(saved.input, DeviceChoice::Device("mic-b".into()));
    assert_eq!(saved.input_gain_percent, 120);
    assert_eq!(saved.output_gain_percent, 90);

    // 5. Проверка динамиков: тон только в вывод, пакетов в сеть нет,
    // mute не снят.
    audio_service.set_speaker_test(true).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        transport.binary_frames().is_empty(),
        "тестовый сигнал ушёл в сеть"
    );
    assert!(controller.is_muted(), "проверка сняла mute");
    // Тон действительно доходит до воспроизведения: микшер отдаёт
    // ненулевые сэмплы (тестовый сигнал не тишина).
    let mut playback = [0i16; 960];
    backend.pump_playback(&mut playback);
    assert!(
        playback.iter().any(|&sample| sample != 0),
        "тестовый сигнал не дошёл до динамиков"
    );
    // Кадры «микрофона» во время проверки не кодируются (mute).
    backend.feed_capture(&[0i16; 960]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(transport.binary_frames().is_empty());

    // 6. Возврат в чат: окно настроек закрыто (отмена) — локальная
    // проверка остановлена, звонок и mute живы, переподключения нет.
    settings.cancel();
    assert!(!audio_service.speaker_test());
    assert!(controller.is_running());
    assert!(controller.is_muted());
    assert_eq!(
        transport.dialed(),
        vec!["ws://rupor.local/ws".to_string()],
        "неожиданное переподключение"
    );
    // Состояние звонка в UI не пострадало.
    let snapshot = container.state.snapshot();
    assert_eq!(snapshot.call.as_ref().map(|c| c.channel_id), Some(7));
    assert!(snapshot.muted);

    controller.stop();
    assert_eq!(backend.live_streams(), 0);
}

/// Команда смены пароля из настроек доходит до сети: протокольное
/// сообщение с паролем уходит серверу.
#[test]
fn change_password_command_reaches_network() {
    let harness = Harness::start();
    // Команды до подключения игнорируются: сначала вход.
    harness.commands(UiCommand::Connect {
        server: "ws://rupor.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-1".into()),
        user_id: 1,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);

    harness.commands(UiCommand::ChangePassword {
        current_password: "old-pass".into(),
        new_password: "new-pass-123".into(),
    });
    harness.wait(|h| {
        h.sent().iter().any(|msg| {
            matches!(
                msg,
                ClientMessage::ChangePassword {
                    current_password,
                    new_password,
                } if current_password == "old-pass" && new_password == "new-pass-123"
            )
        })
    });
}

/// Ошибка аудио не ломает список настроек: экран получает причину.
#[test]
fn device_list_errors_surface_in_service() {
    let backend = Arc::new(FakeBackend::new(vec![], vec![]));
    let audio: Arc<dyn AudioService> = Arc::new(CpalAudioController::new(backend));
    // Пустые списки — не ошибка, а состояние «устройств нет».
    assert!(audio.input_devices().expect("входы").is_empty());
    assert!(audio.output_devices().expect("выходы").is_empty());
    // Ошибка применения — AudioError с готовым текстом.
    let error = AudioError::NoOutputDevice;
    assert!(error.to_string().contains("вывода"));
}
