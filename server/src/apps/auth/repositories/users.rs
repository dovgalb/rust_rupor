//! Репозиторий пользователей: запросы к таблице `users`.

use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::infrastructure::db::DbError;

/// Запись пользователя в виде хранения (таблица `users`).
/// Хэш пароля не покидает слой репозиториев.
#[derive(Debug, Clone)]
pub struct UserRecord {
    pub id: u64,
    pub username: String,
    pub username_norm: String,
    /// Хэш пароля (Argon2id, формат PHC).
    pub password_hash: String,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: i64,
    username: String,
    username_norm: String,
    password_hash: String,
}

impl UserRow {
    fn into_record(self) -> UserRecord {
        UserRecord {
            id: self.id as u64,
            username: self.username,
            username_norm: self.username_norm,
            password_hash: self.password_hash,
        }
    }
}

/// Репозиторий пользователей. Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct UserRepository;

impl UserRepository {
    /// Найти по нормализованному username (сравнение без учёта регистра).
    pub async fn find_by_norm<'e, E>(
        &self,
        executor: E,
        username_norm: &str,
    ) -> Result<Option<UserRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, username, username_norm, password_hash FROM users WHERE username_norm = ?",
        )
        .bind(username_norm)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(UserRow::into_record))
    }

    pub async fn find_by_id<'e, E>(
        &self,
        executor: E,
        id: u64,
    ) -> Result<Option<UserRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, username, username_norm, password_hash FROM users WHERE id = ?",
        )
        .bind(id as i64)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(UserRow::into_record))
    }

    /// Создать пользователя. Уникальность гарантирует вызывающий код
    /// (проверка в той же транзакции, UNIQUE-индекс — последняя линия).
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        username: &str,
        username_norm: &str,
        password_hash: &str,
    ) -> Result<UserRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let id = sqlx::query(
            "INSERT INTO users (username, username_norm, password_hash) VALUES (?, ?, ?)",
        )
        .bind(username)
        .bind(username_norm)
        .bind(password_hash)
        .execute(executor)
        .await?
        .last_insert_rowid();
        Ok(UserRecord {
            id: id as u64,
            username: username.to_string(),
            username_norm: username_norm.to_string(),
            password_hash: password_hash.to_string(),
        })
    }

    /// Обновить хэш пароля (смена пароля). Возвращает число изменённых
    /// строк: 0 означает, что пользователь исчез между проверкой и записью.
    pub async fn update_password_hash<'e, E>(
        &self,
        executor: E,
        user_id: u64,
        password_hash: &str,
    ) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result = sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(password_hash)
            .bind(user_id as i64)
            .execute(executor)
            .await?;
        Ok(result.rows_affected())
    }
}
