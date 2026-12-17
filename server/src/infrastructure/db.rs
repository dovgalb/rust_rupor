//! SQLite: пул подключений и миграции.
//!
//! Запросы инкапсулированы в репозиториях приложений ([crate::apps]);
//! здесь только подключение и схема. Онлайн-состояние в БД не пишется:
//! комнаты живут в памяти ([crate::apps::audio]), здесь только
//! персистентные данные.

use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use super::legacy_rooms;

/// Таймаут ожидания блокировки записи (SQLite сериализует писателей).
/// Гонка параллельных регистраций ждёт завершения первой транзакции
/// и затем получает ошибку уникальности вместо SQLITE_BUSY.
/// Работает именно в WAL-режиме: писатель не требует эксклюзивной
/// блокировки у читателей, поэтому второй писатель ждёт завершения
/// первой транзакции, а не встаёт в дедлок «чтение → запись».
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// Ошибка подсистемы БД.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("failed to run migrations: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("legacy rooms transfer: community for owner {0} is missing")]
    MissingGuild(i64),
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
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(BUSY_TIMEOUT)
            // Ограничения FOREIGN KEY по умолчанию выключены в SQLite;
            // включены явно: схема объявляет REFERENCES, и удаление
            // комнаты обязано удалять её историю (ON DELETE CASCADE
            // миграции 0005_chat.sql). PRAGMA действует на каждое
            // новое соединение пула.
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        // Вторая часть миграции 0006: голосовые каналы старых комнат и
        // дедупликация имён (последовательный алгоритм — см. legacy_rooms).
        legacy_rooms::transfer_legacy_rooms(&pool).await?;
        Ok(Self { pool })
    }

    /// Пул подключений. Передаётся репозиториям как executor вне транзакций.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

/// Нарушение UNIQUE-индекса: гонка записи проиграла уже записанной
/// строке (например, две параллельные регистрации одного имени).
pub fn is_unique_violation(error: &DbError) -> bool {
    match error {
        DbError::Sql(sqlx::Error::Database(db)) => {
            db.kind() == sqlx::error::ErrorKind::UniqueViolation
        }
        _ => false,
    }
}
