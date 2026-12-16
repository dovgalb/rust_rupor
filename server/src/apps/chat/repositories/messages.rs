//! Репозиторий сообщений чата: запросы к таблице `messages`.
//! Методы принимают executor: пул вне транзакций или открытая
//! транзакция внутри Unit of Work.

use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::apps::chat::models::ChatMessageRecord;
use crate::infrastructure::db::DbError;

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: i64,
    channel_id: i64,
    author_id: i64,
    author_name: String,
    text: String,
    sent_at: i64,
}

impl MessageRow {
    fn into_record(self) -> ChatMessageRecord {
        ChatMessageRecord {
            id: self.id as u64,
            channel_id: self.channel_id as u64,
            author_id: self.author_id as u64,
            author_name: self.author_name,
            text: self.text,
            sent_at: self.sent_at,
        }
    }
}

/// Столбец выборки с именем автора: канонический вид сообщения.
const MESSAGE_SELECT: &str = "SELECT m.id, m.channel_id, m.author_id, \
     u.username AS author_name, m.text, m.sent_at \
     FROM messages m JOIN users u ON u.id = m.author_id";

/// Репозиторий сообщений чата (таблица `messages`).
/// Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct MessageRepository;

impl MessageRepository {
    /// Сообщение по ключу запроса автора (идемпотентная повторная
    /// отправка): `None`, если ключ свободен.
    pub async fn find_by_request<'e, E>(
        &self,
        executor: E,
        author_id: u64,
        request_id: &str,
    ) -> Result<Option<ChatMessageRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let sql = format!("{MESSAGE_SELECT} WHERE m.author_id = ? AND m.request_id = ?");
        let row = sqlx::query_as::<_, MessageRow>(&sql)
            .bind(author_id as i64)
            .bind(request_id)
            .fetch_optional(executor)
            .await?;
        Ok(row.map(MessageRow::into_record))
    }

    /// Записать сообщение и вернуть каноническую запись: имя автора
    /// подставляется скалярным подзапросом в `RETURNING` — вставка
    /// и выборка одним statement'ом (executor не перемещается между
    /// запросами). Конфликт ключа запроса отклоняет UNIQUE-индекс;
    /// обычно ключ проверен в той же транзакции до вставки.
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        channel_id: u64,
        author_id: u64,
        request_id: &str,
        text: &str,
        sent_at: i64,
    ) -> Result<ChatMessageRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let sql = "INSERT INTO messages (channel_id, author_id, request_id, text, sent_at) \
             VALUES (?, ?, ?, ?, ?) \
             RETURNING id, channel_id, author_id, text, sent_at, \
                 (SELECT username FROM users WHERE id = author_id) AS author_name";
        let row = sqlx::query_as::<_, MessageRow>(sql)
            .bind(channel_id as i64)
            .bind(author_id as i64)
            .bind(request_id)
            .bind(text)
            .bind(sent_at)
            .fetch_one(executor)
            .await?;
        Ok(row.into_record())
    }

    /// Страница истории комнаты по курсору стабильных ID. Ответ —
    /// в хронологическом порядке (по возрастанию ID) во всех
    /// направлениях:
    /// - `before_id` — сообщения старше курсора (прокрутка вверх);
    /// - `after_id` — сообщения новее курсора (догрузка пропусков);
    /// - без курсора — последние сообщения комнаты.
    pub async fn page<'e, E>(
        &self,
        executor: E,
        channel_id: u64,
        before_id: Option<u64>,
        after_id: Option<u64>,
        limit: u64,
    ) -> Result<Vec<ChatMessageRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        // Направление задается условием и порядком выборки: старые
        // страницы читаются «с хвоста» и переворачиваются, чтобы
        // ответ всегда был хронологическим.
        let (condition, order, reverse) = match (before_id, after_id) {
            (Some(_), _) => (" AND m.id < ?", "DESC", true),
            (None, Some(_)) => (" AND m.id > ?", "ASC", false),
            (None, None) => ("", "DESC", true),
        };
        let sql = format!(
            "{MESSAGE_SELECT} WHERE m.channel_id = ?{condition} ORDER BY m.id {order} LIMIT ?"
        );
        let mut query = sqlx::query_as::<_, MessageRow>(&sql).bind(channel_id as i64);
        if let Some(cursor) = before_id.or(after_id) {
            query = query.bind(cursor as i64);
        }
        let rows = query.bind(limit as i64).fetch_all(executor).await?;

        let mut records: Vec<ChatMessageRecord> =
            rows.into_iter().map(MessageRow::into_record).collect();
        if reverse {
            records.reverse();
        }
        Ok(records)
    }

    /// Максимальный ID сообщения комнаты: 0, если сообщений нет.
    /// Нужен при подписке: курсор «на момент подписки».
    pub async fn max_id<'e, E>(&self, executor: E, channel_id: u64) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let max: Option<i64> =
            sqlx::query_scalar("SELECT MAX(id) FROM messages WHERE channel_id = ?")
                .bind(channel_id as i64)
                .fetch_one(executor)
                .await?;
        Ok(max.unwrap_or(0) as u64)
    }
}
