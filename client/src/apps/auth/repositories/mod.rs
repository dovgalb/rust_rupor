//! Репозиторий сохранённых учётных данных: инкапсулирует хранение
//! автовхода.
//!
//! Реализации: [`FileCredentialsRepository`] — JSON-файл в каталоге
//! конфигурации пользователя текущей ОС с атомарной записью (на Unix
//! права доступа 0600); [`MemoryCredentialsRepository`] — вариант для
//! тестов и запасной случай недоступного каталога.

pub mod file;
pub mod memory;

pub use file::FileCredentialsRepository;
pub use memory::MemoryCredentialsRepository;

use crate::apps::auth::models::{CredentialsError, SavedCredentials};

/// Репозиторий сохранённых учётных данных.
pub trait CredentialsRepository: Send + Sync {
    /// Загрузить учётные данные: `Ok(None)` — файл отсутствует
    /// (автовход недоступен). Ошибка разбора или чужая версия —
    /// `Err` (файл не перезаписывается чтением).
    fn load(&self) -> Result<Option<SavedCredentials>, CredentialsError>;

    /// Сохранить учётные данные (атомарная запись: старое содержимое
    /// не повреждается сбоем посреди записи).
    fn save(&self, credentials: &SavedCredentials) -> Result<(), CredentialsError>;

    /// Удалить сохранённые учётные данные: файл отсутствует —
    /// успех (идемпотентно). Вызывается при выходе из аккаунта и
    /// смене пароля.
    fn clear(&self) -> Result<(), CredentialsError>;
}
