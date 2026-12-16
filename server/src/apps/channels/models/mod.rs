//! Модели приложения старых комнат: запись комнаты и ошибки.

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
