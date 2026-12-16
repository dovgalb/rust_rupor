//! Конфигурация сервера из переменных окружения.
//!
//! `RAST_RUPOR_BIND_ADDR` — адрес bind (по умолчанию `0.0.0.0:8080`),
//! `RAST_RUPOR_DB_PATH` — путь к файлу SQLite (по умолчанию `rast_rupor.db`).

use std::net::SocketAddr;
use std::path::PathBuf;

const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8080";
const DEFAULT_DB_PATH: &str = "rast_rupor.db";

pub const ENV_BIND_ADDR: &str = "RAST_RUPOR_BIND_ADDR";
pub const ENV_DB_PATH: &str = "RAST_RUPOR_DB_PATH";

#[derive(Debug, Clone)]
pub struct Config {
    pub bind_addr: SocketAddr,
    pub db_path: PathBuf,
}

impl Config {
    /// Собрать конфиг из окружения. Ошибку парсинга возвращает вызывающий
    /// код на старте; в рантайме конфиг неизменен.
    pub fn from_env() -> Result<Self, ConfigError> {
        let bind_raw =
            std::env::var(ENV_BIND_ADDR).unwrap_or_else(|_| DEFAULT_BIND_ADDR.to_string());
        let bind_addr = bind_raw
            .parse::<SocketAddr>()
            .map_err(|_| ConfigError::BadBindAddr(bind_raw))?;

        let db_path = PathBuf::from(
            std::env::var(ENV_DB_PATH).unwrap_or_else(|_| DEFAULT_DB_PATH.to_string()),
        );

        Ok(Config { bind_addr, db_path })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid bind address: {0}")]
    BadBindAddr(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bind_addr_is_parsed() {
        // Значения окружения могут быть заданы вне теста, поэтому проверяем
        // только парсинг дефолта напрямую.
        let addr: SocketAddr = DEFAULT_BIND_ADDR.parse().expect("default must parse");
        assert_eq!(addr.port(), 8080);
    }

    #[test]
    fn bad_bind_addr_is_rejected() {
        assert!("not-an-address".parse::<SocketAddr>().is_err());
    }
}
