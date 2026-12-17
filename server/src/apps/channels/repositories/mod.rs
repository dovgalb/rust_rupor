//! Репозиторий приложения каналов: запросы к таблице `channels`
//! (комнаты серверов-сообществ). Методы принимают executor — пул вне
//! транзакций или открытую транзакцию внутри Unit of Work.

mod channels;

pub use channels::ChannelRepository;
