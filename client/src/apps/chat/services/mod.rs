//! Сервисы приложения чата: чистая логика без состояния и ввода-вывода.

mod merge;
mod request_id;

pub use merge::{merge_messages, trim_history};
pub use request_id::{make_request_id, now_nanos};
