//! SQLite: пул подключений и миграции.
//!
//! Запросы инкапсулированы в репозиториях приложений ([crate::apps]);
//! здесь только подключение и схема. Онлайн-состояние в БД не пишется:
//! комнаты живут в памяти ([crate::apps::audio]), здесь только
//! персистентные данные.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

/// Ошибка подсистемы БД.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("failed to run migrations: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
}

/// Пул подключений к SQLite с наложенными миграциями.
/// Клонирование дешёвое: пул внутри уже разделяемый.
#[derive(Clone)]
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

    /// Пул подключений. Передаётся репозиториям как executor вне транзакций.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}
