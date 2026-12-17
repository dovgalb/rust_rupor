//! DI-контейнер клиента: сборка всех слоёв в одном месте.
//!
//! Ресурсы процесса (разделяемое состояние, handle команд, сервис
//! звука) — публичные поля. Зависимости цикла (транспорт, управление
//! звуком, часы) передаются в [`ClientContainer::with_dependencies`]:
//! тесты подменяют их без живого WebSocket и физических устройств.

use std::sync::Arc;

use crate::apps::audio::backend::CpalBackend;
use crate::apps::audio::{AudioController, AudioService, CpalAudioController, NullAudioService};
use crate::apps::auth::session::{self, SessionDeps};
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
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport: ws_transport_factory(),
            audio: audio.clone(),
        };
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net", move || session::run(cmd_rx, deps));
        Self {
            state,
            commands,
            audio_service: audio,
        }
    }

    /// Сборка с подменяемыми зависимостями: цикл запускается в отдельном
    /// потоке так же, как в бою, но транспорт, звук и часы — тестовые.
    /// Точка входа для интеграционных тестов клиента.
    pub fn with_dependencies(
        repaint: RepaintHook,
        clock: Arc<dyn Clock>,
        transport: TransportFactory,
        audio: Arc<dyn AudioController>,
        service: Arc<dyn AudioService>,
    ) -> Self {
        let state = Arc::new(StateStore::new(AppState::default(), clock, repaint));
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport,
            audio,
        };
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net-test", move || session::run(cmd_rx, deps));
        Self {
            state,
            commands,
            audio_service: service,
        }
    }

    /// Сборка для тестов интерфейса: состояние и мёртвый handle команд,
    /// сетевого цикла нет. Сервис звука — нулевой объект: UI-тесты не
    /// требуют устройств и звуковой подсистемы.
    pub fn for_ui_tests(state: Arc<StateStore>) -> Self {
        let (commands, cmd_rx) = NetHandle::channel();
        drop(cmd_rx);
        Self {
            state,
            commands,
            audio_service: Arc::new(NullAudioService),
        }
    }
}
