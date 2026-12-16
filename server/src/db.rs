//! Доступ к SQLite: пользователи, сессии, комнаты.
//!
//! Состояние онлайн-участников в БД не пишется: комнаты живут в памяти
//! ([crate::rooms]), здесь только персистентные данные.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

use crate::auth;
use crate::constants::{ROOM_CODE_ALPHABET, ROOM_CODE_LEN, ROOM_CODE_MAX_ATTEMPTS};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("failed to run migrations: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub username_norm: String,
    pub password_hash: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RoomRow {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub owner_id: i64,
}

pub struct Db {
    pool: SqlitePool,
}

impl Db {
    /// Подключиться к файлу SQLite (создать при необходимости) и наложить
    /// миграции.
    pub async fn connect(path: &Path) -> Result<Self, DbError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    /// Создать пользователя. Возвращает `None`, если нормализованный
    /// username уже занят (сравнение без учёта регистра).
    pub async fn create_user(
        &self,
        username: &str,
        username_norm: &str,
        password_hash: &str,
    ) -> Result<Option<UserRow>, DbError> {
        if self.find_user_by_norm(username_norm).await?.is_some() {
            return Ok(None);
        }
        let id = sqlx::query(
            "INSERT INTO users (username, username_norm, password_hash) VALUES (?, ?, ?)",
        )
        .bind(username)
        .bind(username_norm)
        .bind(password_hash)
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        Ok(Some(UserRow {
            id: id as i64,
            username: username.to_string(),
            username_norm: username_norm.to_string(),
            password_hash: password_hash.to_string(),
        }))
    }

    pub async fn find_user_by_norm(&self, username_norm: &str) -> Result<Option<UserRow>, DbError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, username, username_norm, password_hash FROM users WHERE username_norm = ?",
        )
        .bind(username_norm)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn find_user_by_id(&self, id: u64) -> Result<Option<UserRow>, DbError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, username, username_norm, password_hash FROM users WHERE id = ?",
        )
        .bind(id as i64)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Создать сессию: токен отдаётся клиенту, в БД хранится только его
    /// SHA-256 в hex.
    pub async fn create_session(&self, user_id: u64) -> Result<String, DbError> {
        let token = auth::generate_token();
        let hash = auth::token_hash(&token);
        sqlx::query("INSERT INTO sessions (token_hash, user_id) VALUES (?, ?)")
            .bind(hash)
            .bind(user_id as i64)
            .execute(&self.pool)
            .await?;
        Ok(token)
    }

    /// Найти пользователя по токену. `None` — токен невалиден или удалён.
    pub async fn user_by_token(&self, token: &str) -> Result<Option<UserRow>, DbError> {
        let hash = auth::token_hash(token);
        let user_id: Option<i64> = sqlx::query_scalar("SELECT user_id FROM sessions WHERE token_hash = ?")
            .bind(hash)
            .fetch_optional(&self.pool)
            .await?;
        let Some(user_id) = user_id else {
            return Ok(None);
        };
        Ok(self.find_user_by_id(user_id as u64).await?)
    }

    /// Удалить сессию (logout). Отсутствующий токен — не ошибка.
    pub async fn delete_session(&self, token: &str) -> Result<(), DbError> {
        let hash = auth::token_hash(token);
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Создать комнату с уникальным кодом. Код генерируется заново при
    /// коллизии (до `ROOM_CODE_MAX_ATTEMPTS` попыток).
    pub async fn create_room(
        &self,
        name: &str,
        owner_id: u64,
    ) -> Result<RoomRow, DbError> {
        for _ in 0..ROOM_CODE_MAX_ATTEMPTS {
            let code = generate_room_code();
            let existing = self.find_room_by_code(&code).await?;
            if existing.is_some() {
                continue;
            }
            let id = sqlx::query("INSERT INTO rooms (code, name, owner_id) VALUES (?, ?, ?)")
                .bind(&code)
                .bind(name)
                .bind(owner_id as i64)
                .execute(&self.pool)
                .await?
                .last_insert_rowid();
            return Ok(RoomRow {
                id: id as i64,
                code,
                name: name.to_string(),
                owner_id: owner_id as i64,
            });
        }
        // Коллизии кодов при длине 6 и алфавите 32 символа практически
        // невозможны; здесь это баг генератора, а не состояние БД.
        panic!("failed to generate unique room code")
    }

    pub async fn find_room_by_code(&self, code: &str) -> Result<Option<RoomRow>, DbError> {
        let row = sqlx::query_as::<_, RoomRow>(
            "SELECT id, code, name, owner_id FROM rooms WHERE code = ?",
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }
}

/// Сгенерировать код комнаты из [ROOM_CODE_ALPHABET] длиной
/// [ROOM_CODE_LEN].
pub fn generate_room_code() -> String {
    use rand::Rng;
    (0..ROOM_CODE_LEN)
        .map(|_| ROOM_CODE_ALPHABET[rand::rng().random_range(0..ROOM_CODE_ALPHABET.len())])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_code_shape() {
        for _ in 0..100 {
            let code = generate_room_code();
            assert_eq!(code.len(), ROOM_CODE_LEN);
            assert!(code
                .chars()
                .all(|c| ROOM_CODE_ALPHABET.contains(&c)));
        }
    }

    #[test]
    fn room_codes_differ() {
        // Вероятность совпадения двух кодов ничтожна; проверка — что
        // генератор не ленивый константный.
        let codes: std::collections::HashSet<String> =
            (0..50).map(|_| generate_room_code()).collect();
        assert!(codes.len() > 1);
    }

    // Интеграционные тесты БД (хэш пароля, уникальность, токены) —
    // в server/tests/auth_flow.rs через живой сервер.
}