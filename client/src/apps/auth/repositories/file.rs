//! Файловый репозиторий учётных данных: JSON-файл `auth.json` в
//! каталоге конфигурации пользователя, атомарная запись.
//!
//! Пароль хранится в открытом виде: это локальный файл автовхода
//! текущего пользователя ОС (права 0600 на Unix). Каталог —
//! [`config_dir`](crate::infrastructure::config_dir::config_dir).

use std::fs;
use std::path::PathBuf;

use super::CredentialsRepository;
use crate::apps::auth::models::{CredentialsError, SavedCredentials};
use crate::infrastructure::config_dir::config_dir;

/// Имя файла учётных данных в каталоге конфигурации.
pub const CREDENTIALS_FILE_NAME: &str = "auth.json";

/// Реализация [`CredentialsRepository`] поверх файла.
pub struct FileCredentialsRepository {
    path: PathBuf,
}

impl FileCredentialsRepository {
    /// Репозиторий по конкретному пути файла (тесты используют
    /// временный каталог).
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Репозиторий в каталоге конфигурации пользователя текущей ОС.
    pub fn platform() -> Result<Self, CredentialsError> {
        let dir = config_dir().ok_or(CredentialsError::NoConfigDir)?;
        Ok(Self::new(dir.join(CREDENTIALS_FILE_NAME)))
    }

    /// Путь файла учётных данных.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl CredentialsRepository for FileCredentialsRepository {
    fn load(&self) -> Result<Option<SavedCredentials>, CredentialsError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            // Файл отсутствует: автовхода нет, действует экран входа.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(CredentialsError::Io {
                    path: self.path.clone(),
                    source: e,
                })
            }
        };
        let credentials: SavedCredentials =
            serde_json::from_str(&text).map_err(|e| CredentialsError::Corrupted(e.to_string()))?;
        // Чужая версия и пустые поля — ошибка разбора: файл не
        // перезаписывается без явного действия пользователя.
        credentials.validate()?;
        Ok(Some(credentials))
    }

    fn save(&self, credentials: &SavedCredentials) -> Result<(), CredentialsError> {
        // Атомарная запись: временный файл в том же каталоге и
        // переименование. Сбой между записью и переименованием не
        // повреждает старый файл.
        let dir = self.path.parent().ok_or_else(|| CredentialsError::Io {
            path: self.path.clone(),
            source: std::io::Error::other("некорректный путь файла учётных данных"),
        })?;
        fs::create_dir_all(dir).map_err(|e| CredentialsError::Io {
            path: dir.to_path_buf(),
            source: e,
        })?;
        let tmp = self.path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(credentials).map_err(|e| {
            CredentialsError::Corrupted(format!("сериализация учётных данных не удалась: {e}"))
        })?;
        if let Err(e) = fs::write(&tmp, json) {
            return Err(CredentialsError::Io {
                path: tmp,
                source: e,
            });
        }
        restrict_permissions(&tmp);
        if let Err(e) = fs::rename(&tmp, &self.path) {
            // Недозаписанный временный файл убираем: старый нетронут.
            let _ = fs::remove_file(&tmp);
            return Err(CredentialsError::Io {
                path: self.path.clone(),
                source: e,
            });
        }
        Ok(())
    }

    fn clear(&self) -> Result<(), CredentialsError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            // Файла нет: автовход уже не сохраняется (идемпотентно).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CredentialsError::Io {
                path: self.path.clone(),
                source: e,
            }),
        }
    }
}

/// Права только для владельца файла (пароль): на Unix 0600.
#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

/// На других ОС права не меняются (best effort).
#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_path(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("время")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "rupor-credentials-{name}-{}-{id}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn sample() -> SavedCredentials {
        SavedCredentials::new("ws://host/ws", "anya", "password123")
    }

    #[test]
    fn missing_file_is_none() {
        let repo = FileCredentialsRepository::new(unique_path("missing"));
        assert!(repo.load().expect("чтение").is_none());
    }

    #[test]
    fn save_then_load_round_trip() {
        let path = unique_path("round-trip");
        let repo = FileCredentialsRepository::new(path.clone());
        repo.save(&sample()).expect("запись");
        // «Перезапуск»: новый экземпляр репозитория на том же пути.
        let restored = FileCredentialsRepository::new(path.clone())
            .load()
            .expect("чтение")
            .expect("учётные данные");
        assert_eq!(restored, sample());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clear_removes_file() {
        let path = unique_path("clear");
        let repo = FileCredentialsRepository::new(path.clone());
        repo.save(&sample()).expect("запись");
        repo.clear().expect("удаление");
        assert!(!path.exists());
        // Повторная очистка: успех (идемпотентно).
        repo.clear().expect("повторная очистка");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clear_without_file_is_success() {
        let repo = FileCredentialsRepository::new(unique_path("clear-empty"));
        assert!(repo.clear().is_ok());
    }

    #[test]
    fn corrupted_file_is_reported() {
        let path = unique_path("corrupted");
        fs::write(&path, "{ это не json").expect("запись мусора");
        let repo = FileCredentialsRepository::new(path.clone());
        assert!(matches!(repo.load(), Err(CredentialsError::Corrupted(_))));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn unknown_version_is_reported_and_file_kept() {
        let path = unique_path("unknown-version");
        let json = serde_json::json!({
            "version": crate::apps::auth::models::CREDENTIALS_VERSION + 100,
            "server": "ws://host/ws",
            "username": "anya",
            "password": "password123",
        });
        fs::write(&path, serde_json::to_string(&json).expect("json")).expect("запись");
        let repo = FileCredentialsRepository::new(path.clone());
        assert!(matches!(
            repo.load(),
            Err(CredentialsError::UnknownVersion { .. })
        ));
        // Файл не перезаписан чтением: содержимое нетронуто.
        assert!(path.exists());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_creates_missing_directory() {
        let dir = unique_path("dir");
        let path = dir.join("nested").join(CREDENTIALS_FILE_NAME);
        let repo = FileCredentialsRepository::new(path.clone());
        repo.save(&sample()).expect("запись в новый каталог");
        assert!(path.exists());
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_has_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let path = unique_path("permissions");
        let repo = FileCredentialsRepository::new(path.clone());
        repo.save(&sample()).expect("запись");
        let mode = fs::metadata(&path)
            .expect("метаданные")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "права файла: {mode:o}");
        let _ = fs::remove_file(&path);
    }
}
