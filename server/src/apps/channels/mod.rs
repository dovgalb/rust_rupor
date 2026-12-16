//! Приложение каналов: старые комнаты (`rooms`, перенос на этапе 08)
//! и комнаты серверов-сообществ (`channels`, этап 05): список,
//! создание, переименование и удаление с проверкой членства и прав.

pub mod code;
pub mod handlers;
pub mod models;
pub mod repositories;
pub mod services;

pub use handlers::{ChannelsHandler, RoomsHandler};
pub use models::{ChannelError, ChannelRecord, RoomRecord, RoomsError, DEFAULT_CHANNELS};
pub use repositories::{ChannelRepository, RoomRepository};
pub use services::{ChannelsService, RoomsService};
