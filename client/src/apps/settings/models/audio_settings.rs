//! Модель настроек звука: формат файла выбора устройств и уровней.
//!
//! Файл хранит версию формата, выбранные устройства (устойчивые
//! идентификаторы этапа 09) и уровни (усиление в процентах). Секреты
//! не хранятся; список устройств на сервер не отправляется.

use serde::{Deserialize, Serialize};

use crate::apps::audio::devices::{DeviceChoice, DeviceSelection};
use crate::apps::audio::levels::{GAIN_DEFAULT_PERCENT, GAIN_MAX_PERCENT, GAIN_MIN_PERCENT};
use crate::apps::audio::AudioService;

/// Версия формата файла настроек: при изменении формата значение
/// увеличивается. Файл неизвестной версии не перезаписывается без
/// явного действия пользователя.
pub const SETTINGS_VERSION: u32 = 1;

/// Настройки звука: выбор устройств и уровни (усиление в процентах).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSettings {
    /// Версия формата файла.
    pub version: u32,
    /// Выбор микрофона: системное устройство или конкретный идентификатор.
    pub input: DeviceChoice,
    /// Выбор динамиков.
    pub output: DeviceChoice,
    /// Усиление входа, процентов.
    pub input_gain_percent: u32,
    /// Усиление выхода, процентов.
    pub output_gain_percent: u32,
}

impl AudioSettings {
    /// Настройки с приведением уровней к допустимому диапазону.
    pub fn new(
        input: DeviceChoice,
        output: DeviceChoice,
        input_gain_percent: u32,
        output_gain_percent: u32,
    ) -> Self {
        let mut settings = Self {
            version: SETTINGS_VERSION,
            input,
            output,
            input_gain_percent,
            output_gain_percent,
        };
        settings.sanitize();
        settings
    }

    /// Значения по умолчанию: системные устройства, усиление 100%.
    pub fn defaults() -> Self {
        Self {
            version: SETTINGS_VERSION,
            input: DeviceChoice::default(),
            output: DeviceChoice::default(),
            input_gain_percent: GAIN_DEFAULT_PERCENT,
            output_gain_percent: GAIN_DEFAULT_PERCENT,
        }
    }

    /// Текущие настройки из аудиосервиса: единственный источник
    /// истинности — само состояние звука (выбор и усиления).
    pub fn from_audio(audio: &dyn AudioService) -> Self {
        let selection = audio.selection();
        Self {
            version: SETTINGS_VERSION,
            input: selection.input,
            output: selection.output,
            input_gain_percent: audio.input_gain(),
            output_gain_percent: audio.output_gain(),
        }
    }

    /// Выбор устройств как запрос аудиосервиса.
    pub fn selection(&self) -> DeviceSelection {
        DeviceSelection {
            input: self.input.clone(),
            output: self.output.clone(),
        }
    }

    /// Привести загруженные значения к допустимым: усиление в
    /// пределах [GAIN_MIN; GAIN_MAX] (файл мог быть испорчен).
    pub fn sanitize(&mut self) {
        self.input_gain_percent = self
            .input_gain_percent
            .clamp(GAIN_MIN_PERCENT, GAIN_MAX_PERCENT);
        self.output_gain_percent = self
            .output_gain_percent
            .clamp(GAIN_MIN_PERCENT, GAIN_MAX_PERCENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_system_with_transparent_gain() {
        let settings = AudioSettings::defaults();
        assert_eq!(settings.input, DeviceChoice::System);
        assert_eq!(settings.output, DeviceChoice::System);
        assert_eq!(settings.input_gain_percent, GAIN_DEFAULT_PERCENT);
        assert_eq!(settings.output_gain_percent, GAIN_DEFAULT_PERCENT);
        assert_eq!(settings.version, SETTINGS_VERSION);
    }

    #[test]
    fn new_clamps_gains() {
        let settings = AudioSettings::new(
            DeviceChoice::System,
            DeviceChoice::Device("spk-1".into()),
            500,
            u32::MAX,
        );
        assert_eq!(settings.input_gain_percent, GAIN_MAX_PERCENT);
        assert_eq!(settings.output_gain_percent, GAIN_MAX_PERCENT);
    }

    #[test]
    fn selection_round_trip() {
        let settings = AudioSettings::new(
            DeviceChoice::Device("mic-1".into()),
            DeviceChoice::System,
            120,
            90,
        );
        let selection = settings.selection();
        assert_eq!(selection.input, DeviceChoice::Device("mic-1".into()));
        assert_eq!(selection.output, DeviceChoice::System);
        assert_eq!(settings.input_gain_percent, 120);
        assert_eq!(settings.output_gain_percent, 90);
    }

    #[test]
    fn json_round_trip() {
        let settings = AudioSettings::new(
            DeviceChoice::Device("mic-1".into()),
            DeviceChoice::System,
            120,
            90,
        );
        let json = serde_json::to_string(&settings).expect("serialize");
        let restored: AudioSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, settings);
    }
}
