//! Репозиторий сессий: запросы к таблице `sessions`.
//! Токен передаётся клиенту как есть; в БД хранится только его SHA-256.

use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::infrastructure::db::DbError;

/// Репозиторий сессий. Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct SessionRepository;

impl SessionRepository {
    /// Создать сессию пользователя по хэшу токена.
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        user_id: u64,
        token_hash: &str,
    ) -> Result<(), DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        sqlx::query("INSERT INTO sessions (token_hash, user_id) VALUES (?, ?)")
            .bind(token_hash)
            .bind(user_id as i64)
            .execute(executor)
            .await?;
        Ok(())
    }

    /// Найти идентификатор пользователя по хэшу токена.
    /// `None` — токен невалиден или удалён.
    pub async fn user_id_by_token<'e, E>(
        &self,
        executor: E,
        token_hash: &str,
    ) -> Result<Option<u64>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let user_id: Option<i64> =
            sqlx::query_scalar("SELECT user_id FROM sessions WHERE token_hash = ?")
                .bind(token_hash)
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
}
