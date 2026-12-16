//! Репозиторий комнат серверов-сообществ: запросы к таблице
//! `channels`. Методы принимают executor: пул вне транзакций или
//! открытую транзакцию внутри Unit of Work.

use protocol::ChannelType;
use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::apps::channels::models::ChannelRecord;
use crate::infrastructure::db::DbError;

#[derive(sqlx::FromRow)]
struct ChannelRow {
    id: i64,
    guild_id: i64,
    name: String,
    channel_type: String,
    position: i64,
}

/// Столбец списка/RETURNING: общий для всех выборок комнаты.
const CHANNEL_COLUMNS: &str = "id, guild_id, name, channel_type, position";

impl ChannelRow {
    fn into_record(self) -> Result<ChannelRecord, DbError> {
        let channel_type = match self.channel_type.as_str() {
            "text" => ChannelType::Text,
            "voice" => ChannelType::Voice,
            // Недостижимо: CHECK-ограничение миграции 0004 допускает
            // только эти два значения.
            other => {
                return Err(DbError::Sql(sqlx::Error::Protocol(format!(
                    "unexpected channel_type: {other}"
                ))));
            }
        };
        Ok(ChannelRecord {
            id: self.id as u64,
            guild_id: self.guild_id as u64,
            name: self.name,
            channel_type,
            position: self.position,
        })
    }
}

/// Репозиторий комнат сообществ (таблица `channels`).
/// Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct ChannelRepository;

impl ChannelRepository {
    /// Создать комнату: позиция — следующая после максимальной
    /// внутри сервера (подзапрос того же оператора, атомарно).
    /// Дубликат имени в пределах сервера отклоняет UNIQUE-индекс;
    /// сопоставление с кодом протокола — задача вызывающего кода.
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        name: &str,
        channel_type: ChannelType,
    ) -> Result<ChannelRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let sql = format!(
            "INSERT INTO channels (guild_id, name, channel_type, position) \
             VALUES (?, ?, ?, (SELECT COALESCE(MAX(position), -1) + 1 FROM channels WHERE guild_id = ?)) \
             RETURNING {CHANNEL_COLUMNS}"
        );
        let row = sqlx::query_as::<_, ChannelRow>(&sql)
            .bind(guild_id as i64)
            .bind(name)
            .bind(channel_type.as_str())
            .bind(guild_id as i64)
            .fetch_one(executor)
            .await?;
        row.into_record()
    }

    /// Создать комнату с явно заданной позицией: стартовая пара
    /// сервера (Unit of Work создания сообщества).
    pub async fn insert_at<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        name: &str,
        channel_type: ChannelType,
        position: i64,
    ) -> Result<ChannelRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let sql = format!(
            "INSERT INTO channels (guild_id, name, channel_type, position) \
             VALUES (?, ?, ?, ?) RETURNING {CHANNEL_COLUMNS}"
        );
        let row = sqlx::query_as::<_, ChannelRow>(&sql)
            .bind(guild_id as i64)
            .bind(name)
            .bind(channel_type.as_str())
            .bind(position)
            .fetch_one(executor)
            .await?;
        row.into_record()
    }

    /// Комната по идентификатору: `None` — комнаты нет.
    pub async fn find_by_id<'e, E>(
        &self,
        executor: E,
        channel_id: u64,
    ) -> Result<Option<ChannelRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, ChannelRow>(
            "SELECT id, guild_id, name, channel_type, position FROM channels WHERE id = ?",
        )
        .bind(channel_id as i64)
        .fetch_optional(executor)
        .await?;
        row.map(ChannelRow::into_record).transpose()
    }

    /// Комнаты сервера: порядок «позиция, затем id» — детерминированный.
    pub async fn list_for_guild<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
    ) -> Result<Vec<ChannelRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let rows = sqlx::query_as::<_, ChannelRow>(
            "SELECT id, guild_id, name, channel_type, position FROM channels \
             WHERE guild_id = ? ORDER BY position, id",
        )
        .bind(guild_id as i64)
        .fetch_all(executor)
        .await?;
        let mut records = Vec::with_capacity(rows.len());
        for row in rows {
            records.push(row.into_record()?);
        }
        Ok(records)
    }

    /// Обновить имя комнаты. Возвращает число изменённых строк:
    /// 0 — комната исчезла между проверкой и записью. Дубликат
    /// имени в пределах сервера отклоняет UNIQUE-индекс.
    pub async fn update_name<'e, E>(
        &self,
        executor: E,
        channel_id: u64,
        name: &str,
    ) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result = sqlx::query("UPDATE channels SET name = ? WHERE id = ?")
            .bind(name)
            .bind(channel_id as i64)
            .execute(executor)
            .await?;
        Ok(result.rows_affected())
    }

    /// Удалить комнату. Возвращает число удалённых строк.
    pub async fn delete<'e, E>(&self, executor: E, channel_id: u64) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result = sqlx::query("DELETE FROM channels WHERE id = ?")
            .bind(channel_id as i64)
            .execute(executor)
            .await?;
        Ok(result.rows_affected())
    }
}
