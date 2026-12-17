//! Неотправленное сообщение: жизненный цикл от отправки до
//! подтверждения сервера или ошибки.
//!
//! `request_id` — ключ идемпотентности: повторная отправка использует
//! тот же ключ и тот же текст, сервер вернёт то же сообщение без
//! новой записи и рассылки.

use protocol::ChatMessage;
use serde::Serialize;

/// Отправляемое сообщение чата.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PendingMessage {
    /// Идентификатор запроса (ключ идемпотентности отправки).
    pub request_id: String,
    /// Комната отправки.
    pub channel_id: u64,
    /// Текст сообщения (нормализованный: trim на стороне клиента).
    pub text: String,
    /// Состояние отправки.
    pub state: PendingState,
}

/// Состояние отправки сообщения.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum PendingState {
    /// Отправлено серверу, подтверждение ещё не получено.
    Sending,
    /// Сервер подтвердил отправку (`chat_message_sent`): сообщение
    /// получило ID. Как только сообщение попадёт в загруженную
    /// историю, pending удаляется.
    Sent { message: ChatMessage },
    /// Сервер вернул ошибку, привязанную к запросу (`request_id`):
    /// пользователь может повторить отправку с тем же `request_id`.
    Failed { error: String },
}
