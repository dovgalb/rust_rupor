//! Приложение каналов: комнаты серверов-сообществ (`channels`,
//! этап 05): список, создание, переименование и удаление с проверкой
//! членства и прав. Старые комнаты (`rooms`) перенесены в сообщества
//! миграцией `0006_voice_channels.sql` (этап 08).

pub mod handlers;
pub mod models;
pub mod repositories;
pub mod services;

pub use handlers::ChannelsHandler;
pub use models::{ChannelError, ChannelRecord, DEFAULT_CHANNELS};
pub use repositories::ChannelRepository;
pub use services::ChannelsService;
