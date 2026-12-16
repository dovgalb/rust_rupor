//! Хендлеры приложения каналов: старые комнаты (create/join/leave —
//! данные комнат и голосовое присутствие) и комнаты серверов-сообществ
//! (`channels`: список, создание, переименование, удаление).

mod channels;
mod rooms;

pub use channels::ChannelsHandler;
pub use rooms::RoomsHandler;
