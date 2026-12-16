//! Сценарии старых комнат: создание записи комнаты и поиск по коду.
//! Вход в голосовое присутствие выполняет хендлер через приложение audio.

use crate::apps::channels::models::{RoomRecord, RoomsError};
use crate::apps::channels::repositories::RoomRepository;
use crate::infrastructure::db::Db;

pub struct RoomsService {
    db: Db,
    rooms: RoomRepository,
}

impl RoomsService {
    pub fn new(db: Db, rooms: RoomRepository) -> Self {
        Self { db, rooms }
    }

    /// Создать комнату: проверить имя и сохранить запись с уникальным кодом.
    pub async fn create(&self, owner_id: u64, name: &str) -> Result<RoomRecord, RoomsError> {
        protocol::validate_room_name(name).map_err(|_| RoomsError::InvalidRoomName)?;
        self.rooms
            .create(self.db.pool(), name.trim(), owner_id)
            .await
            .map_err(RoomsError::Storage)
    }

    /// Найти комнату по коду. `None` — комнаты с таким кодом нет.
    pub async fn find_by_code(&self, code: &str) -> Result<Option<RoomRecord>, RoomsError> {
        self.rooms
            .find_by_code(self.db.pool(), code)
            .await
            .map_err(RoomsError::Storage)
    }
}
