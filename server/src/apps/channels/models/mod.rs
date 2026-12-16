//! Модели приложения каналов: записи и ошибки старых комнат
//! (`rooms`, перенос на этапе 08) и комнаты серверов-сообществ
//! (`channels`, этап 05).

use protocol::ChannelType;

use crate::infrastructure::db::DbError;

#[derive(Debug, thiserror::Error)]
pub enum RoomsError {
    #[error("room name does not pass validation")]
    InvalidRoomName,
    #[error("storage failure: {0}")]
    Storage(#[from] DbError),
}

/// Запись старой комнаты (таблица `rooms`).
#[derive(Debug, Clone, PartialEq)]
pub struct RoomRecord {
    pub id: u64,
    pub code: String,
    pub name: String,
    pub owner_id: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("channel name does not pass validation")]
    InvalidChannelName,
    #[error("channel with the same name already exists in the guild")]
    ChannelNameTaken,
    #[error("channel not found or user is not a member of its guild")]
    ChannelNotFound,
    /// Сообщество не найдено или пользователь в него не входит
    /// (единый код: наличие чужого сообщества не раскрывается).
    #[error("guild not found or user is not a member")]
    GuildNotFound,
    #[error("action requires the guild owner")]
    NotGuildOwner,
    #[error("storage failure: {0}")]
    Storage(#[from] DbError),
}

/// Запись комнаты сервера-сообщества (таблица `channels`).
/// Сообщество однозначно вычисляется по `guild_id` записи.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelRecord {
    pub id: u64,
    pub guild_id: u64,
    pub name: String,
    pub channel_type: ChannelType,
    pub position: i64,
}

/// Стартовая пара комнат нового сервера: имя, тип, порядок отображения.
/// Создаётся вместе с сервером и владельцем одной транзакцией
/// ([crate::apps::guilds::uow::GuildUnitOfWork::create]); для
/// существующих серверов та же пара добавляется однократным
/// бэкфиллом миграции `0004_channels.sql` (SQL не может импортировать
/// константы Rust — значения должны совпадать).
pub const DEFAULT_CHANNELS: [(&str, ChannelType, i64); 2] = [
    ("общий", ChannelType::Text, 0),
    ("Гостиная", ChannelType::Voice, 1),
];
