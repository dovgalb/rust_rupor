//! Сервис настроек звука: объединяет аудиосервис этапа 09 и репозиторий.
//!
//! Сценарии:
//! * загрузка при запуске: сохранённый выбор применяется без включения
//!   захвата (звонок стартует только по входу в комнату); исчезнувшее
//!   устройство заменяется системным с предупреждением;
//! * применение: выбор и усиления передаются аудиосервису, затем
//!   настройка сохраняется в файл; если применение удалось, а запись —
//!   нет, возвращается пояснение «действуют до завершения приложения»;
//! * отмена: локальные проверки останавливаются, черновик получает
//!   действующие значения; звонок и mute не затрагиваются.

use std::sync::{Arc, Mutex};

use crate::apps::audio::devices::{DeviceChoice, DeviceInfo, DeviceSelection};
use crate::apps::audio::AudioService;
use crate::apps::settings::models::AudioSettings;
use crate::apps::settings::repositories::{SettingsError, SettingsRepository};

/// Результат применения настроек.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    /// Ошибка применения (выбор не изменён, прежние устройства работают).
    pub error: Option<String>,
    /// Настройки применены, но не сохранены (пояснение для пользователя).
    pub save_warning: Option<String>,
}

/// Сервис настроек звука для экрана настроек и запуска клиента.
pub struct SettingsService {
    audio: Arc<dyn AudioService>,
    repo: Arc<dyn SettingsRepository>,
    /// Предупреждение загрузки (исчезнувшее устройство, повреждённый
    /// файл, чужая версия): показывается экраном настроек.
    warning: Mutex<Option<String>>,
}

impl SettingsService {
    pub fn new(audio: Arc<dyn AudioService>, repo: Arc<dyn SettingsRepository>) -> Self {
        Self {
            audio,
            repo,
            warning: Mutex::new(None),
        }
    }

    /// Загрузка сохранённых настроек при запуске: выбор и усиления
    /// применяются к аудиосервису без включения захвата. Ошибки
    /// загрузки (повреждённый файл, чужая версия, нет каталога) не
    /// фатальны: действуют значения по умолчанию, причина — в
    /// [`startup_warning`](Self::startup_warning).
    pub fn restore_saved(&self) {
        let warning = match self.repo.load() {
            Ok(None) => None,
            Ok(Some(saved)) => self.apply_saved(&saved),
            Err(error) => Some(load_error_text(&error)),
        };
        *self.warning.lock().expect("settings warning lock") = warning;
    }

    /// Применить сохранённые настройки: сверка с текущими списками
    /// устройств, выбор и усиления. Исчезнувшее конкретное устройство
    /// заменяется системным с предупреждением (предлагаем доступные
    /// варианты: список устройств экран получает из аудиосервиса).
    fn apply_saved(&self, saved: &AudioSettings) -> Option<String> {
        let mut warnings = Vec::new();
        let input = self.reconcile_choice(
            &saved.input,
            self.audio.input_devices().ok(),
            "Микрофон",
            &mut warnings,
        );
        let output = self.reconcile_choice(
            &saved.output,
            self.audio.output_devices().ok(),
            "Динамики",
            &mut warnings,
        );
        let mut settings = saved.clone();
        settings.sanitize();
        let selection = DeviceSelection { input, output };
        match self.audio.apply_selection(selection) {
            Ok(()) => {
                self.audio.set_input_gain(settings.input_gain_percent);
                self.audio.set_output_gain(settings.output_gain_percent);
                if warnings.is_empty() {
                    None
                } else {
                    Some(warnings.join("; "))
                }
            }
            Err(error) => Some(format!("Сохранённые настройки не применены: {error}")),
        }
    }

    /// Сверка сохранённого выбора с текущим списком устройств:
    /// исчезнувшее конкретное устройство → системное + предупреждение.
    fn reconcile_choice(
        &self,
        choice: &DeviceChoice,
        devices: Option<Vec<DeviceInfo>>,
        label: &str,
        warnings: &mut Vec<String>,
    ) -> DeviceChoice {
        let DeviceChoice::Device(id) = choice else {
            return choice.clone();
        };
        let Some(devices) = devices else {
            // Список не получен: выбор оставляем, проверку выполнит
            // apply_selection (и сообщит понятную ошибку).
            return choice.clone();
        };
        if devices.iter().any(|device| device.id == *id) {
            return choice.clone();
        }
        // Имя исчезнувшего устройства неизвестно (в настройках хранится
        // только идентификатор): предупреждаем по идентификатору.
        warnings.push(format!(
            "{label}: устройство «{id}» больше недоступно — выбрано системное"
        ));
        DeviceChoice::System
    }

    /// Предупреждение загрузки (см. [`restore_saved`](Self::restore_saved)).
    pub fn startup_warning(&self) -> Option<String> {
        self.warning.lock().expect("settings warning lock").clone()
    }

    /// Добавить предупреждение (сборка зависимостей: например, каталог
    /// конфигурации недоступен).
    pub fn note_warning(&self, text: &str) {
        let mut guard = self.warning.lock().expect("settings warning lock");
        let existing = guard.get_or_insert_with(String::new);
        if !existing.is_empty() {
            existing.push_str("; ");
        }
        existing.push_str(text);
    }

    /// Действующие настройки: единственный источник истинности —
    /// аудиосервис (запрошенный выбор и усиления).
    pub fn current(&self) -> AudioSettings {
        AudioSettings::from_audio(self.audio.as_ref())
    }

    /// Значения по умолчанию для кнопки «Восстановить по умолчанию».
    pub fn defaults(&self) -> AudioSettings {
        AudioSettings::defaults()
    }

    /// Применить черновик: выбор и усиления — аудиосервису, затем
    /// сохранение в репозиторий. При ошибке применения выбор не
    /// меняется (гарантия [`AudioService::apply_selection`]).
    pub fn apply(&self, draft: &AudioSettings) -> ApplyOutcome {
        let mut settings = draft.clone();
        settings.sanitize();
        if let Err(error) = self.audio.apply_selection(settings.selection()) {
            return ApplyOutcome {
                error: Some(error.to_string()),
                save_warning: None,
            };
        }
        self.audio.set_input_gain(settings.input_gain_percent);
        self.audio.set_output_gain(settings.output_gain_percent);

        // Применение удалось: предупреждение загрузки устарело.
        *self.warning.lock().expect("settings warning lock") = None;

        let save_warning = match self.repo.save(&settings) {
            Ok(()) => None,
            Err(error) => Some(format!(
                "Настройки применены, но не сохранены: {}. Они действуют до завершения приложения.",
                save_error_text(&error)
            )),
        };
        ApplyOutcome {
            error: None,
            save_warning,
        }
    }

    /// Отмена: остановка локальных проверок (тест динамиков, проверка
    /// микрофона) и действующие значения для черновика. Звонок и mute
    /// не затрагиваются.
    pub fn cancel(&self) -> AudioSettings {
        self.audio.stop_mic_preview();
        let _ = self.audio.set_speaker_test(false);
        self.current()
    }
}

/// Текст ошибки загрузки для пользователя.
fn load_error_text(error: &SettingsError) -> String {
    match error {
        SettingsError::Corrupted(details) => {
            format!("Файл настроек повреждён ({details}) — действуют значения по умолчанию")
        }
        SettingsError::UnknownVersion { found, supported } => {
            format!(
                "Версия файла настроек {found} не поддерживается (формат клиента — {supported}): действуют значения по умолчанию; файл не перезаписан"
            )
        }
        SettingsError::NoConfigDir => {
            "Каталог конфигурации недоступен: настройки не сохраняются".to_string()
        }
        SettingsError::Io { path, source } => {
            format!(
                "Не удалось прочитать настройки (`{}`): {source}",
                path.display()
            )
        }
    }
}

/// Текст ошибки записи для пользователя.
fn save_error_text(error: &SettingsError) -> String {
    match error {
        SettingsError::NoConfigDir => "каталог конфигурации недоступен".to_string(),
        SettingsError::Io { path, source } => {
            format!("запись в `{}` не удалась: {source}", path.display())
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::audio::devices::{ActiveDevice, ActiveDevices, DeviceSelection};
    use crate::apps::audio::levels::GAIN_DEFAULT_PERCENT;
    use crate::apps::audio::streams::AudioError;
    use crate::apps::settings::repositories::MemorySettingsRepository;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Тестовый аудиосервис: управляемые списки устройств, выбор,
    /// усиления и флаги локальных проверок.
    struct FakeAudio {
        inputs: Vec<DeviceInfo>,
        outputs: Vec<DeviceInfo>,
        selection: Mutex<DeviceSelection>,
        apply_fails: AtomicBool,
        input_gain: Mutex<u32>,
        output_gain: Mutex<u32>,
        speaker_test: Mutex<bool>,
        preview: Mutex<bool>,
    }

    impl FakeAudio {
        fn new(inputs: Vec<DeviceInfo>, outputs: Vec<DeviceInfo>) -> Self {
            Self {
                inputs,
                outputs,
                selection: Mutex::new(DeviceSelection::default()),
                apply_fails: AtomicBool::new(false),
                input_gain: Mutex::new(GAIN_DEFAULT_PERCENT),
                output_gain: Mutex::new(GAIN_DEFAULT_PERCENT),
                speaker_test: Mutex::new(false),
                preview: Mutex::new(false),
            }
        }

        fn device(id: &str, name: &str, is_default: bool) -> DeviceInfo {
            DeviceInfo {
                id: id.into(),
                name: name.into(),
                is_default,
            }
        }
    }

    impl AudioService for FakeAudio {
        fn input_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
            Ok(self.inputs.clone())
        }
        fn output_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
            Ok(self.outputs.clone())
        }
        fn selection(&self) -> DeviceSelection {
            self.selection.lock().expect("selection").clone()
        }
        fn active_devices(&self) -> ActiveDevices {
            ActiveDevices {
                input: Some(ActiveDevice {
                    id: "active-in".into(),
                    name: "Активный вход".into(),
                }),
                output: Some(ActiveDevice {
                    id: "active-out".into(),
                    name: "Активный выход".into(),
                }),
            }
        }
        fn apply_selection(&self, selection: DeviceSelection) -> Result<(), AudioError> {
            if self.apply_fails.load(Ordering::Relaxed) {
                return Err(AudioError::DeviceNotFound);
            }
            *self.selection.lock().expect("selection") = selection;
            Ok(())
        }
        fn input_level(&self) -> u32 {
            0
        }
        fn input_gain(&self) -> u32 {
            *self.input_gain.lock().expect("gain")
        }
        fn set_input_gain(&self, percent: u32) {
            *self.input_gain.lock().expect("gain") = percent;
        }
        fn output_gain(&self) -> u32 {
            *self.output_gain.lock().expect("gain")
        }
        fn set_output_gain(&self, percent: u32) {
            *self.output_gain.lock().expect("gain") = percent;
        }
        fn speaker_test(&self) -> bool {
            *self.speaker_test.lock().expect("test")
        }
        fn set_speaker_test(&self, on: bool) -> Result<(), AudioError> {
            *self.speaker_test.lock().expect("test") = on;
            Ok(())
        }
        fn mic_preview_active(&self) -> bool {
            *self.preview.lock().expect("preview")
        }
        fn start_mic_preview(&self) -> Result<(), AudioError> {
            *self.preview.lock().expect("preview") = true;
            Ok(())
        }
        fn stop_mic_preview(&self) {
            *self.preview.lock().expect("preview") = false;
        }
        fn is_capture_lost(&self) -> bool {
            false
        }
        fn is_output_lost(&self) -> bool {
            false
        }
    }

    fn standard_service() -> (
        Arc<SettingsService>,
        Arc<FakeAudio>,
        Arc<MemorySettingsRepository>,
    ) {
        let audio = Arc::new(FakeAudio::new(
            vec![
                FakeAudio::device("mic-a", "Микрофон A", true),
                FakeAudio::device("mic-b", "Гарнитура B", false),
            ],
            vec![FakeAudio::device("spk-a", "Колонки", true)],
        ));
        let repo = Arc::new(MemorySettingsRepository::new());
        // Приведение к интерфейсу: сервис хранит зависимость за трейтом.
        let audio_boxed: Arc<dyn AudioService> = audio.clone();
        let service = Arc::new(SettingsService::new(audio_boxed, repo.clone()));
        (service, audio, repo)
    }

    #[test]
    fn restore_without_file_keeps_defaults() {
        let (service, _, _) = standard_service();
        service.restore_saved();
        assert!(service.startup_warning().is_none());
        assert_eq!(service.current(), AudioSettings::defaults());
    }

    #[test]
    fn restore_applies_saved_selection_and_gains() {
        let (service, audio, repo) = standard_service();
        repo.save(&AudioSettings::new(
            DeviceChoice::Device("mic-b".into()),
            DeviceChoice::System,
            120,
            80,
        ))
        .expect("запись");
        service.restore_saved();
        assert!(service.startup_warning().is_none());
        assert_eq!(
            service.current().input,
            DeviceChoice::Device("mic-b".into())
        );
        assert_eq!(service.current().input_gain_percent, 120);
        assert_eq!(service.current().output_gain_percent, 80);
        assert_eq!(*audio.input_gain.lock().expect("gain"), 120);
    }

    #[test]
    fn restore_falls_back_to_system_when_device_gone() {
        let (service, _, repo) = standard_service();
        repo.save(&AudioSettings::new(
            DeviceChoice::Device("mic-gone".into()),
            DeviceChoice::Device("spk-a".into()),
            100,
            100,
        ))
        .expect("запись");
        service.restore_saved();
        let warning = service.startup_warning().expect("предупреждение");
        assert!(
            warning.contains("mic-gone"),
            "в предупреждении имя: {warning}"
        );
        assert!(warning.contains("Микрофон"));
        // Выбор исправлен на системный и применён.
        assert_eq!(service.current().input, DeviceChoice::System);
        assert_eq!(
            service.current().output,
            DeviceChoice::Device("spk-a".into())
        );
    }

    #[test]
    fn restore_corrupted_file_warns_and_keeps_defaults() {
        struct CorruptRepo;
        impl crate::apps::settings::repositories::SettingsRepository for CorruptRepo {
            fn load(&self) -> Result<Option<AudioSettings>, SettingsError> {
                Err(SettingsError::Corrupted("битый json".into()))
            }
            fn save(&self, _: &AudioSettings) -> Result<(), SettingsError> {
                Ok(())
            }
        }
        let audio = Arc::new(FakeAudio::new(vec![], vec![]));
        let audio_boxed: Arc<dyn AudioService> = audio;
        let service = SettingsService::new(audio_boxed, Arc::new(CorruptRepo));
        service.restore_saved();
        let warning = service.startup_warning().expect("предупреждение");
        assert!(warning.contains("повреждён"), "{warning}");
        assert_eq!(service.current(), AudioSettings::defaults());
    }

    #[test]
    fn restore_unknown_version_does_not_overwrite_file() {
        struct UnknownVersionRepo {
            saves: Mutex<usize>,
        }
        impl crate::apps::settings::repositories::SettingsRepository for UnknownVersionRepo {
            fn load(&self) -> Result<Option<AudioSettings>, SettingsError> {
                Err(SettingsError::UnknownVersion {
                    found: 999,
                    supported: 1,
                })
            }
            fn save(&self, _: &AudioSettings) -> Result<(), SettingsError> {
                *self.saves.lock().expect("saves") += 1;
                Ok(())
            }
        }
        let audio = Arc::new(FakeAudio::new(vec![], vec![]));
        let audio_boxed: Arc<dyn AudioService> = audio;
        let repo = Arc::new(UnknownVersionRepo {
            saves: Mutex::new(0),
        });
        let service = SettingsService::new(audio_boxed, repo.clone());
        service.restore_saved();
        // Загрузка не записывает файл: перезапись — только явное
        // действие пользователя (кнопка «Применить»).
        assert_eq!(*repo.saves.lock().expect("saves"), 0);
        assert!(service
            .startup_warning()
            .expect("предупреждение")
            .contains("999"));
    }

    #[test]
    fn apply_error_keeps_previous_selection() {
        let (service, audio, _) = standard_service();
        audio.apply_fails.store(true, Ordering::Relaxed);
        let outcome = service.apply(&AudioSettings::defaults());
        let error = outcome.error.expect("ошибка применения");
        assert!(error.contains("недоступно"), "{error}");
        // Выбор не изменён.
        assert_eq!(service.current(), AudioSettings::defaults());
        assert!(outcome.save_warning.is_none());
    }

    #[test]
    fn apply_saves_and_clears_warning() {
        let (service, _, repo) = standard_service();
        service.note_warning("временное предупреждение");
        let draft = AudioSettings::new(
            DeviceChoice::Device("mic-b".into()),
            DeviceChoice::System,
            150,
            100,
        );
        let outcome = service.apply(&draft);
        assert!(outcome.error.is_none());
        assert!(outcome.save_warning.is_none());
        assert!(service.startup_warning().is_none());
        assert_eq!(repo.stored().expect("сохранено"), draft);
        assert_eq!(service.current(), draft);
    }

    #[test]
    fn apply_success_with_write_failure_explains() {
        struct BrokenRepo;
        impl crate::apps::settings::repositories::SettingsRepository for BrokenRepo {
            fn load(&self) -> Result<Option<AudioSettings>, SettingsError> {
                Ok(None)
            }
            fn save(&self, _: &AudioSettings) -> Result<(), SettingsError> {
                Err(SettingsError::Io {
                    path: "/tmp/settings.json".into(),
                    source: std::io::Error::other("нет прав"),
                })
            }
        }
        let audio = Arc::new(FakeAudio::new(vec![], vec![]));
        let audio_boxed: Arc<dyn AudioService> = audio;
        let service = SettingsService::new(audio_boxed, Arc::new(BrokenRepo));
        let outcome = service.apply(&AudioSettings::defaults());
        assert!(outcome.error.is_none());
        let warning = outcome.save_warning.expect("пояснение о записи");
        assert!(
            warning.contains("действуют до завершения приложения"),
            "{warning}"
        );
    }

    #[test]
    fn cancel_stops_local_checks_and_returns_current() {
        let (service, audio, _) = standard_service();
        audio.set_speaker_test(true).unwrap();
        audio.start_mic_preview().expect("проверка");
        audio.set_input_gain(130);
        let current = service.cancel();
        assert!(!audio.speaker_test());
        assert!(!audio.mic_preview_active());
        // Действующие значения: усиление 130 дошло до черновика.
        assert_eq!(current.input_gain_percent, 130);
    }

    #[test]
    fn defaults_are_restorable_draft() {
        let (service, _, _) = standard_service();
        assert_eq!(service.defaults(), AudioSettings::defaults());
        assert_eq!(
            service.defaults().version,
            crate::apps::settings::models::SETTINGS_VERSION
        );
    }
}
