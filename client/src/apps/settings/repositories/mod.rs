//! Репозиторий настроек: инкапсулирует хранение выбора устройств.
//!
//! Реализации: [`FileSettingsRepository`] — JSON-файл в каталоге
//! конфигурации пользователя текущей ОС с атомарной записью;
//! [`MemorySettingsRepository`] — нулевой вариант для тестов и
//! запасной случай недоступного каталога.

pub mod file;
pub mod memory;

pub use file::FileSettingsRepository;
pub use memory::MemorySettingsRepository;

use std::path::PathBuf;

use crate::apps::settings::models::AudioSettings;

/// Ошибка хранения настроек.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Файл не удалось разобрать (повреждён или чужой формат).
    #[error("файл настроек повреждён: {0}")]
    Corrupted(String),
    /// Файл записан версией формата, которую клиент не понимает.
    #[error("версия файла настроек {found} не поддерживается (ожидается версия {supported})")]
    UnknownVersion { found: u32, supported: u32 },
    /// Каталог конфигурации пользователя недоступен на этой ОС.
    #[error("каталог конфигурации недоступен")]
    NoConfigDir,
    /// Ошибка файловой системы (чтение, запись, права).
    #[error("ошибка файловой системы (`{}`): {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Репозиторий настроек звука.
pub trait SettingsRepository: Send + Sync {
    /// Загрузить настройки: `Ok(None)` — файл отсутствует (действуют
    /// значения по умолчанию).
    fn load(&self) -> Result<Option<AudioSettings>, SettingsError>;

    /// Сохранить настройки (атомарная запись: старое содержимое не
    /// повреждается сбоем посреди записи).
    fn save(&self, settings: &AudioSettings) -> Result<(), SettingsError>;
}
