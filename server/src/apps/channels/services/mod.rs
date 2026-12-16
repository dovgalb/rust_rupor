//! Сценарии приложения каналов: старые комнаты (`rooms`) и комнаты
//! серверов-сообществ (`channels`).

mod channels;
mod rooms;

pub use channels::ChannelsService;
pub use rooms::RoomsService;
