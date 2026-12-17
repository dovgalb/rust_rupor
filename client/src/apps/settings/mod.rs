//! Настройки клиента (этап 10): выбор аудиоустройств и уровней,
//! сохранение выбора в каталоге конфигурации пользователя.
//!
//! Слои: `models` (формат сохраняемых настроек), `repositories`
//! (хранение: файл с атомарной записью и память для тестов),
//! `services` (сценарии применения, загрузки при запуске и отмены),
//! `views` (экран: учётная запись, голос и звук). Сетевые команды
//! раздела (смена пароля, выход) обслуживает приложение auth:
//! у настроек своей сетевой обязанности нет.
//!
//! Аудиосервис этапа 09 подключается через [`crate::di::ClientContainer`].

pub mod models;
pub mod repositories;
pub mod services;
pub mod views;

pub use models::{AudioSettings, SETTINGS_VERSION};
pub use repositories::{FileSettingsRepository, MemorySettingsRepository, SettingsRepository};
pub use services::{ApplyOutcome, SettingsService};
pub use views::{SettingsScreen, SettingsSection};
