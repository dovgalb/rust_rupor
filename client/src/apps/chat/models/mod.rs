//! Модели приложения чата: состояние переписки и неотправленные
//! сообщения. Типы сериализуются: состояние входит в снимок для UI.

mod chat_state;
mod history_request;
mod pending_message;

pub use chat_state::{ChatState, HISTORY_MEMORY_LIMIT, HISTORY_PAGE_SIZE};
pub use history_request::HistoryRequest;
pub use pending_message::{PendingMessage, PendingState};
