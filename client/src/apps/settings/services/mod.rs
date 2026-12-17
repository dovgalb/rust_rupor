//! Сервис настроек звука: сценарии применения выбора, загрузки при
//! запуске и отмены. Хранение — за [`crate::apps::settings::repositories`].

pub mod audio_settings;

pub use audio_settings::{ApplyOutcome, SettingsService};
