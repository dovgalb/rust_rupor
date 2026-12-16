//! Репозитории приложения чата: запросы к таблице `messages`.
//! Методы принимают executor — пул вне транзакций или открытую
//! транзакцию внутри Unit of Work.

mod messages;

pub use messages::MessageRepository;
