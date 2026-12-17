//! Каталог конфигурации пользователя: общий для репозиториев файла
//! (настройки звука, сохранённые учётные данные).
//!
//! Каталоги (без сторонних зависимостей, только `std::env`):
//! * macOS: `~/Library/Application Support/Rupor`;
//! * Linux: `$XDG_CONFIG_HOME/Rupor` или `~/.config/Rupor`;
//! * Windows: `%APPDATA%\Rupor`.

use std::path::PathBuf;

/// Имя каталога настроек в каталоге конфигурации пользователя.
pub const CONFIG_DIR_NAME: &str = "Rupor";

/// Каталог конфигурации пользователя: `None` — домашний каталог
/// определить не удалось.
pub fn config_dir() -> Option<PathBuf> {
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

    #[test]
    fn config_dir_contains_app_name() {
        // Домашний каталог задан окружением теста: путь заканчивается
        // именем каталога приложения.
        let dir = config_dir().expect("каталог конфигурации");
        assert!(dir.ends_with(CONFIG_DIR_NAME), "{}", dir.display());
    }
}
