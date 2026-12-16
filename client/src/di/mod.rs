//! DI-контейнер клиента: сборка всех слоёв в одном месте.
//!
//! Ресурсы процесса (разделяемое состояние, handle команд) — публичные
//! поля. Зависимости цикла (транспорт, управление звуком, часы)
//! передаются в [`ClientContainer::with_dependencies`]: тесты
//! подменяют их без живого WebSocket и физических устройств.

use std::sync::Arc;

use crate::apps::audio::{AudioController, CpalAudioController};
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
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport: ws_transport_factory(),
            audio: Arc::new(CpalAudioController::new()),
        };
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net", move || session::run(cmd_rx, deps));
        Self { state, commands }
    }

    /// Сборка с подменяемыми зависимостями: цикл запускается в отдельном
    /// потоке так же, как в бою, но транспорт, звук и часы — тестовые.
    /// Точка входа для интеграционных тестов клиента.
    pub fn with_dependencies(
        repaint: RepaintHook,
        clock: Arc<dyn Clock>,
        transport: TransportFactory,
        audio: Arc<dyn AudioController>,
    ) -> Self {
        let state = Arc::new(StateStore::new(AppState::default(), clock, repaint));
        let deps = SessionDeps {
            state: Arc::clone(&state),
            transport,
            audio,
        };
        let (commands, cmd_rx) = NetHandle::channel();
        spawn_runtime_thread("rupor-net-test", move || session::run(cmd_rx, deps));
        Self { state, commands }
    }

    /// Сборка для тестов интерфейса: состояние и мёртвый handle команд,
    /// сетевого цикла нет.
    pub fn for_ui_tests(state: Arc<StateStore>) -> Self {
        let (commands, cmd_rx) = NetHandle::channel();
        drop(cmd_rx);
        Self { state, commands }
    }
}
