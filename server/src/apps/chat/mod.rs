//! Приложение текстового чата комнат серверов-сообществ (этап 06):
//! подписки на комнаты, отправка сообщений с идемпотентностью по
//! ключу запроса клиента, история страницами по курсору стабильных ID.
//! Сообщения хранятся в БД (`messages`), подписки — в памяти.

pub mod handlers;
pub mod models;
pub mod rate;
pub mod repositories;
pub mod services;
pub mod subscriptions;
pub mod uow;

pub use handlers::ChatHandler;
pub use models::{ChatError, ChatMessageRecord, SendStorageOutcome};
pub use rate::SendRateLimiter;
pub use subscriptions::ChatSubscriptions;
