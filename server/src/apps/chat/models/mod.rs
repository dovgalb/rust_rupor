//! Модели приложения чата: записи сообщений и ошибки сценариев
//! текстового чата комнат сообществ.

use crate::infrastructure::db::DbError;

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("message text does not pass validation (empty)")]
    EmptyMessage,
    #[error("message text is too long")]
    MessageTooLong,
    #[error("message text contains invalid control characters")]
    InvalidMessageText,
    #[error("request id does not pass validation")]
    InvalidRequestId,
    #[error("request id was reused with different text")]
    RequestIdConflict,
    #[error("history query arguments are inconsistent")]
    InvalidHistoryQuery,
    #[error("channel is not a text channel")]
    NotTextChannel,
    #[error("channel not found")]
    ChannelNotFound,
    /// Сообщество не найдено или пользователь в него не входит
    /// (единый код: наличие чужого сообщества не раскрывается).
    #[error("guild not found or user is not a member")]
    GuildNotFound,
    #[error("send rate limit exceeded")]
    TooManyRequests,
    #[error("storage failure: {0}")]
    Storage(#[from] DbError),
}

/// Запись сообщения чата (таблица `messages`): канонический вид
/// сообщения с автором из БД. На провод формы протокола переводится
/// в хендлере.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessageRecord {
    pub id: u64,
    pub channel_id: u64,
    pub author_id: u64,
    pub author_name: String,
    pub text: String,
    pub sent_at: i64,
}

/// Исход записи отправки в БД: новое сообщение либо прежнее сообщение
/// под тем же ключом запроса. Сравнение текстов (идемпотентность или
/// конфликт) — задача сервиса.
#[derive(Debug, Clone, PartialEq)]
pub enum SendStorageOutcome {
    /// Сообщение записано (новый ключ запроса).
    Inserted(ChatMessageRecord),
    /// Ключ запроса уже существует: прежнее сообщение.
    Existing(ChatMessageRecord),
}
