//! Репозитории приложения каналов: запросы к таблицам `rooms`
//! (старые комнаты, перенос на этапе 08) и `channels`
//! (комнаты серверов-сообществ). Методы принимают executor — пул вне
//! транзакций или открытую транзакцию внутри Unit of Work.

mod channels;
mod rooms;

pub use channels::ChannelRepository;
pub use rooms::RoomRepository;
