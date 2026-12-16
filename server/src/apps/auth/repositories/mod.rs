//! Репозитории аутентификации: запросы к таблицам `users` и `sessions`.
//! Методы принимают executor — пул вне транзакций или открытую
//! транзакцию внутри Unit of Work.

mod sessions;
mod users;

pub use sessions::SessionRepository;
pub use users::{UserRecord, UserRepository};
