//! Сетевой поток клиента: отдельный поток со своим tokio-рантаймом и
//! handle команд для UI-потока.
//!
//! UI общается с сетевым потоком командами ([`crate::infrastructure::state::UiCommand`],
//! unbounded-канал) и читает состояние через снимок. Что выполняется
//! внутри цикла — дело [`crate::apps::auth::session`].

use std::future::Future;
use std::thread::JoinHandle;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::state::UiCommand;

/// Handle сетевого потока для UI.
pub struct NetHandle {
    cmd_tx: UnboundedSender<UiCommand>,
}

impl NetHandle {
    /// Отправить команду (неблокируется; при мёртвом потоке — игнор).
    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Создать пару каналов команд: rx передаётся циклу сетевого потока.
    pub(crate) fn channel() -> (Self, UnboundedReceiver<UiCommand>) {
        let (cmd_tx, cmd_rx) = unbounded_channel();
        (Self { cmd_tx }, cmd_rx)
    }
}

/// Запустить async-цикл в отдельном потоке со своим многопоточным
/// рантаймом. Блокировка и таймеры доступны внутри цикла.
pub fn spawn_runtime_thread<F, Fut>(name: &str, main: F) -> JoinHandle<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(main());
        })
        .expect("spawn runtime thread")
}
