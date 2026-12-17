//! Файловый репозиторий настроек: JSON в каталоге конфигурации
//! пользователя соответствующей ОС, атомарная запись.
//!
//! Каталоги (без сторонних зависимостей, только `std::env`):
//! * macOS: `~/Library/Application Support/Rupor`;
//! * Linux: `$XDG_CONFIG_HOME/Rupor` или `~/.config/Rupor`;
//! * Windows: `%APPDATA%\Rupor`.
//!
//! Секреты в файл не записываются; список устройств на сервер не
//! отправляется.

use std::fs;
use std::path::{Path, PathBuf};

use super::{SettingsError, SettingsRepository};
use crate::apps::settings::models::{AudioSettings, SETTINGS_VERSION};

/// Имя каталога настроек в каталоге конфигурации пользователя.
pub const CONFIG_DIR_NAME: &str = "Rupor";
/// Имя файла настроек.
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Реализация [`SettingsRepository`] поверх файла.
pub struct FileSettingsRepository {
    path: PathBuf,
}

impl FileSettingsRepository {
    /// Репозиторий по конкретному пути файла (тесты используют
    /// временный каталог).
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Репозиторий в каталоге конфигурации пользователя текущей ОС.
    pub fn platform() -> Result<Self, SettingsError> {
        let dir = config_dir().ok_or(SettingsError::NoConfigDir)?;
        Ok(Self::new(dir.join(SETTINGS_FILE_NAME)))
    }

    /// Путь файла настроек.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl SettingsRepository for FileSettingsRepository {
    fn load(&self) -> Result<Option<AudioSettings>, SettingsError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            // Файл отсутствует: настроек ещё нет, действуют по умолчанию.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(SettingsError::Io {
                    path: self.path.clone(),
                    source: e,
                })
            }
        };
        let mut settings: AudioSettings =
            serde_json::from_str(&text).map_err(|e| SettingsError::Corrupted(e.to_string()))?;
        if settings.version != SETTINGS_VERSION {
            // Чужая версия: файл не перезаписывается без явного
            // действия пользователя, выбор игнорируется.
            return Err(SettingsError::UnknownVersion {
                found: settings.version,
                supported: SETTINGS_VERSION,
            });
        }
        settings.sanitize();
        Ok(Some(settings))
    }

    fn save(&self, settings: &AudioSettings) -> Result<(), SettingsError> {
        // Атомарная запись: временный файл в том же каталоге и
        // переименование. Сбой между записью и переименованием не
        // повреждает старый файл.
        let dir = self.path.parent().ok_or_else(|| SettingsError::Io {
            path: self.path.clone(),
            source: std::io::Error::other("некорректный путь файла настроек"),
        })?;
        fs::create_dir_all(dir).map_err(|e| SettingsError::Io {
            path: dir.to_path_buf(),
            source: e,
        })?;
        let tmp = self.path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(settings).map_err(|e| {
            SettingsError::Corrupted(format!("сериализация настроек не удалась: {e}"))
        })?;
        if let Err(e) = fs::write(&tmp, json) {
            return Err(SettingsError::Io {
                path: tmp,
                source: e,
            });
        }
        if let Err(e) = fs::rename(&tmp, &self.path) {
            // Недозаписанный временный файл убираем: старый нетронут.
            let _ = fs::remove_file(&tmp);
            return Err(SettingsError::Io {
                path: self.path.clone(),
                source: e,
            });
        }
        Ok(())
    }
}

/// Каталог конфигурации пользователя: `std::env`, без дополнительных
/// зависимостей. `None` — домашний каталог определить не удалось.
fn config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let dir = home_dir().map(|home| {
        home.join("Library")
            .join("Application Support")
            .join(CONFIG_DIR_NAME)
    });
    #[cfg(target_os = "linux")]
    let dir = xdg_config_home()
        .or_else(|| home_dir().map(|home| home.join(".config")))
        .map(|base| base.join(CONFIG_DIR_NAME));
    #[cfg(target_os = "windows")]
    let dir = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join("AppData").join("Ro")))
        .map(|base| base.join(CONFIG_DIR_NAME));
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let dir = home_dir().map(|home| home.join(format!(".{CONFIG_DIR_NAME}")));
    dir
}

/// `$XDG_CONFIG_HOME`, если задан и непустой.
#[cfg(target_os = "linux")]
fn xdg_config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Домашний каталог процесса.
fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::audio::devices::DeviceChoice;
    use crate::apps::audio::levels::GAIN_MAX_PERCENT;

    fn unique_path(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("время")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "rupor-settings-{name}-{}-{id}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn sample() -> AudioSettings {
        AudioSettings::new(
            DeviceChoice::Device("mic-1".into()),
            DeviceChoice::System,
            120,
            90,
        )
    }

    #[test]
    fn missing_file_is_none() {
        let repo = FileSettingsRepository::new(unique_path("missing"));
        assert!(repo.load().expect("чтение").is_none());
    }

    #[test]
    fn save_then_load_round_trip() {
        let path = unique_path("round-trip");
        let repo = FileSettingsRepository::new(path.clone());
        repo.save(&sample()).expect("запись");
        // «Перезапуск»: новый экземпляр репозитория на том же пути.
        let restored = FileSettingsRepository::new(path.clone())
            .load()
            .expect("чтение")
            .expect("настройки");
        assert_eq!(restored, sample());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_creates_missing_directory() {
        let dir = unique_path("dir");
        let path = dir.join("nested").join(SETTINGS_FILE_NAME);
        let repo = FileSettingsRepository::new(path.clone());
        repo.save(&sample()).expect("запись в новый каталог");
        assert!(path.exists());
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupted_file_is_reported() {
        let path = unique_path("corrupted");
        fs::write(&path, "{ это не json").expect("запись мусора");
        let repo = FileSettingsRepository::new(path.clone());
        assert!(matches!(repo.load(), Err(SettingsError::Corrupted(_))));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn unknown_version_is_reported_and_file_kept() {
        let path = unique_path("unknown-version");
        // Файл «будущей» версии: разбор проходит, версия чужая.
        let json = serde_json::json!({
            "version": SETTINGS_VERSION + 100,
            "input": "System",
            "output": "System",
            "input_gain_percent": 100,
            "output_gain_percent": 100,
        });
        fs::write(&path, serde_json::to_string(&json).expect("json")).expect("запись");
        let repo = FileSettingsRepository::new(path.clone());
        assert!(matches!(
            repo.load(),
            Err(SettingsError::UnknownVersion { .. })
        ));
        // Файл не перезаписан чтением: содержимое нетронуто.
        assert!(path.exists());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn write_error_when_parent_is_a_file() {
        // Родительский путь занят файлом: каталог не создать, запись
        // падает с понятной ошибкой (кроссплатформенная имитация
        // отсутствия прав).
        let blocker = unique_path("blocker");
        fs::write(&blocker, "заметка").expect("файл-блокатор");
        let repo = FileSettingsRepository::new(blocker.join(SETTINGS_FILE_NAME));
        let error = repo.save(&sample()).expect_err("запись должна упасть");
        assert!(matches!(error, SettingsError::Io { .. }));
        let _ = fs::remove_file(&blocker);
    }

    #[test]
    fn gains_from_file_are_clamped() {
        let path = unique_path("clamp");
        let json = serde_json::json!({
            "version": SETTINGS_VERSION,
            "input": "System",
            "output": "System",
            "input_gain_percent": 5000,
            "output_gain_percent": 0,
        });
        fs::write(&path, serde_json::to_string(&json).expect("json")).expect("запись");
        let repo = FileSettingsRepository::new(path.clone());
        let settings = repo.load().expect("чтение").expect("настройки");
        assert_eq!(settings.input_gain_percent, GAIN_MAX_PERCENT);
        let _ = fs::remove_file(&path);
    }
}
