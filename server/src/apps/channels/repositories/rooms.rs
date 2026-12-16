//! Репозиторий старых комнат: запросы к таблице `rooms`.

use sqlx::sqlite::SqlitePool;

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
            let result = sqlx::query("INSERT INTO rooms (code, name, owner_id) VALUES (?, ?, ?)")
                .bind(&code)
                .bind(name)
                .bind(owner_id as i64)
                .execute(pool)
                .await;
            match result {
                Ok(result) => {
                    return Ok(RoomRecord {
                        id: result.last_insert_rowid() as u64,
                        code,
                        name: name.to_string(),
                        owner_id,
                    })
                }
                // Коллизия кода: UNIQUE-индекс отклонил дубликат —
                // генерируем новый код.
                Err(sqlx::Error::Database(db))
                    if db.kind() == sqlx::error::ErrorKind::UniqueViolation =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            }
        }
        // Коллизии кодов длины 6 и алфавита 32 символа при лимите
        // участников практически невозможны; это баг генератора.
        Err(DbError::Sql(sqlx::Error::Protocol(
            "failed to generate unique room code".into(),
        )))
    }

    /// Найти комнату по коду (код уже нормализован вызывающим кодом).
    pub async fn find_by_code(
        &self,
        pool: &SqlitePool,
        code: &str,
    ) -> Result<Option<RoomRecord>, DbError> {
        let row = sqlx::query_as::<_, RoomRow>(
            "SELECT id, code, name, owner_id FROM rooms WHERE code = ?",
        )
        .bind(code)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(RoomRow::into_record))
    }
}
