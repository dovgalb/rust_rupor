//! Контекст одного соединения: транспорт и канал закодированных
//! аудиокадров.
//!
//! Сессией управляет цикл в [`crate::apps::auth::session`]; обработчики
//! приложений работают через этот контекст, не зная о транспорт-типах.
//! Причину завершения сессии (выход, обрыв, отзыв токена) определяет
//! сам цикл: [`crate::apps::auth::session::SessionEnd`].

use protocol::ClientMessage;

use super::transport::{Transport, TransportError};

/// Контекст соединения внутри одной сессии.
pub struct NetSession {
    /// Поля публичны для цикла `select!`: borrows по непересекающимся
    /// полям (транспорт, кольцо кадров) должны сосуществовать.
    pub(crate) transport: Box<dyn Transport>,
    pub(crate) frames_rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

impl NetSession {
    /// Собрать сессию из готового соединения.
    pub fn new(transport: Box<dyn Transport>) -> Self {
        let (frames_tx, frames_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            transport,
            frames_rx,
            frames_tx,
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
}
