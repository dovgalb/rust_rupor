//! Модель сохранённых учётных данных: формат файла автовхода.
//!
//! Файл хранит адрес сервера, имя пользователя и пароль — только для
//! автовхода на этом компьютере (флаг «Запомнить пароль»). Пароль
//! хранится в открытом виде в каталоге конфигурации пользователя:
//! это осознанный выбор удобства локального клиента; файл не
//! отправляется на сервер и не попадает в снимок состояния UI.

use serde::{Deserialize, Serialize};

/// Версия формата файла учётных данных: при изменении формата значение
/// увеличивается. Файл неизвестной версии не перезаписывается без
/// явного действия пользователя.
pub const CREDENTIALS_VERSION: u32 = 1;

/// Ошибка хранения учётных данных: репозиторий сообщает о сбое,
/// модель — о невалидных данных.
#[derive(Debug, thiserror::Error)]
pub enum CredentialsError {
    /// Файл не удалось разобрать (повреждён или чужой формат).
    #[error("файл учётных данных повреждён: {0}")]
    Corrupted(String),
    /// Файл записан версией формата, которую клиент не понимает.
    #[error(
        "версия файла учётных данных {found} не поддерживается (ожидается версия {supported})"
    )]
    UnknownVersion { found: u32, supported: u32 },
    /// Каталог конфигурации пользователя недоступен на этой ОС.
    #[error("каталог конфигурации недоступен")]
    NoConfigDir,
    /// Ошибка файловой системы (чтение, запись, права).
    #[error("ошибка файловой системы (`{}`): {source}", path.display())]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
}

/// Сохранённые учётные данные для автовхода.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCredentials {
    /// Версия формата файла.
    pub version: u32,
    /// Адрес сервера (`ws://...` или `wss://...`).
    pub server: String,
    /// Имя пользователя.
    pub username: String,
    /// Пароль в открытом виде (локальный файл автовхода).
    pub password: String,
}

impl SavedCredentials {
    /// Учётные данные с текущей версией формата.
    pub fn new(
        server: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            version: CREDENTIALS_VERSION,
            server: server.into(),
            username: username.into(),
            password: password.into(),
        }
    }

    /// Проверка пригодности к автовходу: версия формата совпадает,
    /// все поля непустые. Чужая версия — ошибка разбора (файл не
    /// перезаписывается без явного действия пользователя).
    pub fn validate(&self) -> Result<(), CredentialsError> {
        if self.version != CREDENTIALS_VERSION {
            return Err(CredentialsError::UnknownVersion {
                found: self.version,
                supported: CREDENTIALS_VERSION,
            });
        }
        if self.server.trim().is_empty()
            || self.username.trim().is_empty()
            || self.password.is_empty()
        {
            return Err(CredentialsError::Corrupted(
                "пустые поля учётных данных".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_credentials_pass_validation() {
        let creds = SavedCredentials::new("ws://host/ws", "anya", "password123");
        assert!(creds.validate().is_ok());
        assert_eq!(creds.version, CREDENTIALS_VERSION);
    }

    #[test]
    fn empty_fields_are_rejected() {
        let creds = SavedCredentials::new("ws://host/ws", "  ", "password123");
        assert!(creds.validate().is_err());
        let creds = SavedCredentials::new("ws://host/ws", "anya", "");
        assert!(creds.validate().is_err());
    }

    #[test]
    fn unknown_version_is_rejected() {
        let mut creds = SavedCredentials::new("ws://host/ws", "anya", "password123");
        creds.version = CREDENTIALS_VERSION + 100;
        assert!(matches!(
            creds.validate(),
            Err(CredentialsError::UnknownVersion { .. })
        ));
    }

    #[test]
    fn json_round_trip() {
        let creds = SavedCredentials::new("wss://host/ws", "anya", "password123");
        let json = serde_json::to_string(&creds).expect("serialize");
        let restored: SavedCredentials = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, creds);
    }
}
