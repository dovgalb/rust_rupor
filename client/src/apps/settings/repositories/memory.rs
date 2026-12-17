//! Репозиторий настроек в памяти: тестовый двойник и запасной вариант,
//! когда каталог конфигурации пользователя недоступен (настройки
//! действуют до завершения приложения).

use std::sync::Mutex;

use super::{SettingsError, SettingsRepository};
use crate::apps::settings::models::AudioSettings;

#[derive(Default)]
pub struct MemorySettingsRepository {
    inner: Mutex<Option<AudioSettings>>,
}

impl MemorySettingsRepository {
    pub fn new() -> Self {
        Self::default()
    }

    /// Сохранённые настройки (для проверок в тестах).
    pub fn stored(&self) -> Option<AudioSettings> {
        self.inner.lock().expect("memory repo lock").clone()
    }
}

impl SettingsRepository for MemorySettingsRepository {
    fn load(&self) -> Result<Option<AudioSettings>, SettingsError> {
        Ok(self.inner.lock().expect("memory repo lock").clone())
    }

    fn save(&self, settings: &AudioSettings) -> Result<(), SettingsError> {
        *self.inner.lock().expect("memory repo lock") = Some(settings.clone());
        Ok(())
    }
}
