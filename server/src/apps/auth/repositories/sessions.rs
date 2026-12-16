//! Репозиторий сессий: запросы к таблице `sessions`.
//! Токен передаётся клиенту как есть; в БД хранится только его SHA-256.
//! Сессия действима, пока `expires_at > now` (unix-секунды).

use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::infrastructure::db::DbError;

/// Репозиторий сессий. Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct SessionRepository;

impl SessionRepository {
    /// Создать сессию пользователя по хэшу токена со сроком действия
    /// `expires_at` (unix-секунды, границы включительно: сессия
    /// действима при `now < expires_at`).
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        user_id: u64,
        token_hash: &str,
        expires_at: i64,
    ) -> Result<(), DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        sqlx::query("INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(user_id as i64)
            .bind(expires_at)
            .execute(executor)
            .await?;
        Ok(())
    }

    /// Найти идентификатор пользователя по хэшу токена.
    /// `None` — токен невалиден, удалён или истёк (`expires_at <= now`).
    pub async fn user_id_by_token<'e, E>(
        &self,
        executor: E,
        token_hash: &str,
        now_secs: i64,
    ) -> Result<Option<u64>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let user_id: Option<i64> = sqlx::query_scalar(
            "SELECT user_id FROM sessions WHERE token_hash = ? AND expires_at > ?",
        )
        .bind(token_hash)
        .bind(now_secs)
        .fetch_optional(executor)
        .await?;
        Ok(user_id.map(|id| id as u64))
    }

    /// Удалить сессию (logout). Отсутствующий токен — не ошибка.
    pub async fn delete<'e, E>(&self, executor: E, token_hash: &str) -> Result<(), DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(token_hash)
            .execute(executor)
            .await?;
        Ok(())
    }

    /// Отозвать все сессии пользователя (смена пароля).
    pub async fn delete_by_user<'e, E>(&self, executor: E, user_id: u64) -> Result<(), DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user_id as i64)
            .execute(executor)
            .await?;
        Ok(())
    }
}
