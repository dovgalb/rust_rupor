//! DI-контейнер клиента: сборка всех слоёв в одном месте.
//!
//! Ресурсы процесса (разделяемое состояние, handle команд, сервис
//! звука) — публичные поля. Зависимости цикла (транспорт, управление
//! звуком, часы, репозиторий учётных данных) передаются в
//! [`ClientContainer::with_dependencies`]: тесты подменяют их без
//! живого WebSocket и физических устройств.

use std::sync::Arc;

use crate::apps::audio::backend::CpalBackend;
use crate::apps::audio::{AudioController, AudioService, CpalAudioController, NullAudioService};
use crate::apps::auth::models::SavedCredentials;
use crate::apps::auth::repositories::{
    CredentialsRepository, FileCredentialsRepository, MemoryCredentialsRepository,
};
use crate::apps::auth::session::{self, SessionDeps};
use crate::apps::settings::repositories::{FileSettingsRepository, MemorySettingsRepository};
use crate::apps::settings::services::SettingsService;
use crate::infrastructure::clock::{Clock, SystemClock};
use crate::infrastructure::runtime::{spawn_runtime_thread, NetHandle};
use crate::infrastructure::state::{AppState, RepaintHook, StateStore};
use crate::infrastructure::transport::{ws_transport_factory, TransportFactory};

pub struct ClientContainer {
    /// Разделяемое состояние: снимок для UI, изменения — сетевой поток.
    pub state: Arc<StateStore>,
    /// Handle команд UI в сетевой поток.
    pub commands: NetHandle,
    /// Сервис звука для UI (настройки): списки устройств, выбор, уровни,
    /// локальные проверки. Сетевой поток работает с тем же объектом
    /// через [`AudioController`].
    pub audio_service: Arc<dyn AudioService>,
    /// Сервис настроек звука: применение выбора, сохранение в файл,
    /// загрузка при запуске (этап 10).
    pub settings: Arc<SettingsService>,
    /// Сохранённые учётные данные для предзаполнения экрана входа
    /// (пароль в UI не попадает: только адрес и имя пользователя).
    /// `None` — автовход недоступен, вход вручную.
    pub saved_account: Option<SavedCredentials>,
}

impl ClientContainer {
    /// Боевая сборка: сетевой поток со своим рантаймом, реальный
    /// WebSocket, звук через CPAL, системные часы.
    pub fn spawn(repaint: RepaintHook) -> Self {
        let state = Arc::new(StateStore::new(
            AppState::default(),
            Arc::new(SystemClock),
            repaint,
        ));
        let audio = Arc::new(CpalAudioController::new(Arc::new(CpalBackend)));
        let audio_service: Arc<dyn AudioService> = audio.clone();
        let settings = Self::build_settings(audio_service.clone());
        // Сохранённый выбор загружается при запуске: выбор и усиления
        // применяются без включения захвата (звонок стартует только
        // по входу в комнату).
        settings.restore_saved();
        let (credentials, saved_account) = Self::build_credentials();
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport: ws_transport_factory(),
            audio: audio.clone(),
            credentials,
        };
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net", move || session::run(cmd_rx, deps));
        Self {
            state,
            commands,
            audio_service,
            settings,
            saved_account,
        }
    }

    /// Сборка с подменяемыми зависимостями: цикл запускается в отдельном
    /// потоке так же, как в бою, но транспорт, звук, часы и репозиторий
    /// учётных данных — тестовые. Точка входа для интеграционных тестов
    /// клиента.
    pub fn with_dependencies(
        repaint: RepaintHook,
        clock: Arc<dyn Clock>,
        transport: TransportFactory,
        audio: Arc<dyn AudioController>,
        service: Arc<dyn AudioService>,
        settings: Arc<SettingsService>,
        credentials: Arc<dyn CredentialsRepository>,
    ) -> Self {
        let state = Arc::new(StateStore::new(AppState::default(), clock, repaint));
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport,
            audio,
            credentials: Arc::clone(&credentials),
        };
        // Предзаполнение экрана входа: загрузка из репозитория
        // best effort (ошибки сообщит автовход сетевого цикла).
        let saved_account = credentials.load().ok().flatten();
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net-test", move || session::run(cmd_rx, deps));
        Self {
            state,
            commands,
            audio_service: service,
            settings,
            saved_account,
        }
    }

    /// Сборка для тестов интерфейса: состояние и мёртвый handle команд,
    /// сетевого цикла нет. Сервис звука — нулевой объект: UI-тесты не
    /// требуют устройств и звуковой подсистемы. Настройки и учётные
    /// данные — в памяти: тесты интерфейса не трогают каталог
    /// конфигурации пользователя.
    pub fn for_ui_tests(state: Arc<StateStore>) -> Self {
        let (commands, cmd_rx) = NetHandle::channel();
        drop(cmd_rx);
        let audio_service: Arc<dyn AudioService> = Arc::new(NullAudioService);
        Self {
            state,
            commands,
            settings: Arc::new(SettingsService::new(
                audio_service.clone(),
                Arc::new(MemorySettingsRepository::new()),
            )),
            audio_service,
            saved_account: None,
        }
    }

    /// Сервис настроек: файловый репозиторий в каталоге конфигурации
    /// пользователя текущей ОС; если каталог недоступен — репозиторий
    /// в памяти и предупреждение (настройки действуют до завершения
    /// приложения).
    fn build_settings(audio: Arc<dyn AudioService>) -> Arc<SettingsService> {
        match FileSettingsRepository::platform() {
            Ok(repo) => Arc::new(SettingsService::new(audio, Arc::new(repo))),
            Err(_) => {
                let service = Arc::new(SettingsService::new(
                    audio,
                    Arc::new(MemorySettingsRepository::new()),
                ));
                service.note_warning("Каталог конфигурации недоступен: настройки не сохраняются");
                service
            }
        }
    }

    /// Репозиторий учётных данных и предзаполнение экрана входа:
    /// файловый репозиторий в каталоге конфигурации пользователя; если
    /// каталог недоступен — репозиторий в памяти (автовход недоступен,
    /// вход вручную). Ошибка чтения файла не фатальна: её сообщит
    /// автовход сетевого цикла.
    fn build_credentials() -> (Arc<dyn CredentialsRepository>, Option<SavedCredentials>) {
        match FileCredentialsRepository::platform() {
            Ok(repo) => {
                let repo: Arc<dyn CredentialsRepository> = Arc::new(repo);
                let saved_account = repo.load().ok().flatten();
                (repo, saved_account)
            }
            Err(_) => (Arc::new(MemoryCredentialsRepository::new()), None),
        }
    }
}
