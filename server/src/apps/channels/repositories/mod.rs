//! Репозиторий старых комнат: запросы к таблице `rooms`.

use sqlx::sqlite::{Sqlite, SqlitePool};
use sqlx::Executor;

use crate::apps::channels::code::generate_room_code;
use crate::apps::channels::models::RoomRecord;
use crate::constants::ROOM_CODE_MAX_ATTEMPTS;
use crate::infrastructure::db::DbError;

#[derive(sqlx::FromRow)]
struct RoomRow {
    id: i64,
    code: String,
    name: String,
    owner_id: i64,
}

impl RoomRow {
    fn into_record(self) -> RoomRecord {
        RoomRecord {
            id: self.id as u64,
            code: self.code,
            name: self.name,
            owner_id: self.owner_id as u64,
        }
    }
}

/// Репозиторий старых комнат. Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct RoomRepository;

impl RoomRepository {
    /// Создать комнату с уникальным кодом. Код генерируется заново при
    /// коллизии (до `ROOM_CODE_MAX_ATTEMPTS` попыток).
    pub async fn create(
        &self,
        pool: &SqlitePool,
        name: &str,
        owner_id: u64,
    ) -> Result<RoomRecord, DbError> {
        for _ in 0..ROOM_CODE_MAX_ATTEMPTS {
            let code = generate_room_code();
            if self.find_by_code(pool, &code).await?.is_some() {
                continue;
            }
            return self.insert(pool, &code, name, owner_id).await;
        }
        // Коллизии кодов при длине 6 и алфавите 32 символа практически
        // невозможны; здесь это баг генератора, а не состояние БД.
        panic!("failed to generate unique room code")
    }

    /// Найти комнату по коду. Коды хранятся и сравниваются как есть.
    pub async fn find_by_code<'e, E>(
        &self,
        executor: E,
        code: &str,
    ) -> Result<Option<RoomRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, RoomRow>(
            "SELECT id, code, name, owner_id FROM rooms WHERE code = ?",
        )
        .bind(code)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(RoomRow::into_record))
    }

    async fn insert<'e, E>(
        &self,
        executor: E,
        code: &str,
        name: &str,
        owner_id: u64,
    ) -> Result<RoomRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let id = sqlx::query("INSERT INTO rooms (code, name, owner_id) VALUES (?, ?, ?)")
            .bind(code)
            .bind(name)
            .bind(owner_id as i64)
            .execute(executor)
            .await?
            .last_insert_rowid();
        Ok(RoomRecord {
            id: id as u64,
            code: code.to_string(),
            name: name.to_string(),
            owner_id,
        })
    }
}
