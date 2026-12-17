//! Репозиторий учётных данных в памяти: тесты и запасной случай
//! недоступного каталога конфигурации.

use std::sync::Mutex;

use super::CredentialsRepository;
use crate::apps::auth::models::{CredentialsError, SavedCredentials};

/// [`CredentialsRepository`] с содержимым в памяти процесса.
#[derive(Default)]
pub struct MemoryCredentialsRepository {
    inner: Mutex<Option<SavedCredentials>>,
}

impl MemoryCredentialsRepository {
    pub fn new() -> Self {
        Self::default()
    }

    /// Текущее содержимое (проверки в тестах): `None` — автовход
    /// недоступен.
    pub fn stored(&self) -> Option<SavedCredentials> {
        self.inner.lock().expect("credentials lock").clone()
    }

    /// Предзаполнить содержимое (тест автовхода): данные считаются
    /// валидными, проверка при загрузке не выполняется.
    pub fn seed(&self, credentials: SavedCredentials) {
        *self.inner.lock().expect("credentials lock") = Some(credentials);
    }
}

impl CredentialsRepository for MemoryCredentialsRepository {
    fn load(&self) -> Result<Option<SavedCredentials>, CredentialsError> {
        Ok(self.stored())
    }

    fn save(&self, credentials: &SavedCredentials) -> Result<(), CredentialsError> {
        *self.inner.lock().expect("credentials lock") = Some(credentials.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), CredentialsError> {
        *self.inner.lock().expect("credentials lock") = None;
        Ok(())
    }
}
