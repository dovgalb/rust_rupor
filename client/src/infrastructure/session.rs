//! Контекст одного соединения: транспорт, каналы закодированных
//! аудиокадров и признак запрошенного выхода.
//!
//! Сессией управляет цикл в [`crate::apps::auth::session`]; обработчики
//! приложений работают через этот контекст, не зная о транспорт-типах.

use protocol::ClientMessage;

use super::transport::{Transport, TransportError};

/// Контекст соединения внутри одной сессии.
pub struct NetSession {
    /// Поля публичны для цикла `select!`: borrows по непересекающимся
    /// полям (транспорт, кольцо кадров) должны сосуществовать.
    pub(crate) transport: Box<dyn Transport>,
    pub(crate) frames_rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    logout_requested: bool,
}

impl NetSession {
    /// Собрать сессию из готового соединения.
    pub fn new(transport: Box<dyn Transport>) -> Self {
        let (frames_tx, frames_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            transport,
            frames_rx,
            frames_tx,
            logout_requested: false,
        }
    }

    /// Sender закодированных кадров: клонируется в аудиосессию.
    pub fn frames_sender(&self) -> tokio::sync::mpsc::UnboundedSender<Vec<u8>> {
        self.frames_tx.clone()
    }

    /// Отправить сообщение протокола серверу.
    pub async fn send_message(&mut self, msg: &ClientMessage) -> Result<(), TransportError> {
        let json = serde_json::to_string(msg).expect("serialize");
        self.transport.send_text(json).await
    }

    /// Отправить бинарный кадр (закодированный аудиокадр).
    pub async fn send_binary(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.transport.send_binary(frame).await
    }

    /// Запрошен ли logout (отличие «разлогин» от «обрыв»).
    pub fn logout_requested(&self) -> bool {
        self.logout_requested
    }

    pub fn request_logout(&mut self) {
        self.logout_requested = true;
    }
}
