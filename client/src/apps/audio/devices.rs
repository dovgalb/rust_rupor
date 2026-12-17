//! Выбор аудиоустройств: списки, запрос и активное устройство, согласование
//! конфигурации потока.
//!
//! Правила этапа 09:
//! * раздельные списки входов и выходов; на каждое направление —
//!   «Системное по умолчанию» или конкретное устройство;
//! * устойчивый идентификатор устройства (платформа cpal даёт `DeviceId`,
//!   стабильный между запусками): совпадающие имена различаются именно им,
//!   выбор по случайному индексу не делается;
//! * запрошенное [`DeviceSelection`] и фактически активное [`ActiveDevices`]
//!   — разные понятия: сессию может не быть, устройство может исчезнуть;
//! * реальные конфигурации входа и выхода согласуются отдельно
//!   ([`negotiate_input`] / [`negotiate_output`]): формат сэмплов, каналы,
//!   частота; неподдерживаемые форматы дают понятную ошибку.

use serde::{Deserialize, Serialize};

use protocol::audio::SAMPLE_RATE_HZ;

use super::streams::AudioError;

/// Карточка устройства для списков UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceInfo {
    /// Устойчивый идентификатор (строка `cpal::DeviceId`).
    pub id: String,
    pub name: String,
    /// Является ли устройством системным по умолчанию для направления.
    pub is_default: bool,
}

/// Запрос на направление: системное устройство по умолчанию или конкретное.
/// Deserialize — для загрузки сохранённого выбора (этап 10).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DeviceChoice {
    /// Системное по умолчанию (или первое устройство, если дефолта нет).
    #[default]
    System,
    /// Конкретное устройство по идентификатору.
    Device(String),
}

/// Запрошенный выбор устройств: микрофон и динамики отдельно.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DeviceSelection {
    pub input: DeviceChoice,
    pub output: DeviceChoice,
}

/// Фактически используемое устройство (во время живой сессии).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActiveDevice {
    pub id: String,
    pub name: String,
}

/// Фактически активные устройства сессии. `None` — направление отсутствует
/// (например, слушаем без микрофона) или сессии нет.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct ActiveDevices {
    pub input: Option<ActiveDevice>,
    pub output: Option<ActiveDevice>,
}

impl ActiveDevices {
    pub fn none() -> Self {
        Self::default()
    }
}

/// Формат сэмплов на проводе устройства: поддерживаются i16 и f32.
/// Прочие форматы (u16, i32, …) в сессию не берутся — согласование
/// вернёт [`AudioError::UnsupportedFormat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WireFormat {
    I16,
    F32,
}

/// Диапазон конфигураций устройства: формат, каналы, частоты.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigRange {
    pub format: WireFormat,
    pub channels: u16,
    pub min_rate: u32,
    pub max_rate: u32,
}

/// Устройство Hardware-слоя: карточка + возможности для согласования.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEntry {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// Частота дефолтного формата устройства (заведомо рабочая).
    pub default_rate: u32,
    pub ranges: Vec<ConfigRange>,
}

impl DeviceEntry {
    /// Карточка устройства для списка UI.
    pub fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            is_default: self.is_default,
        }
    }
}

/// Согласованная конфигурация потока железа.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamPlan {
    pub rate: u32,
    pub channels: u16,
    pub format: WireFormat,
}

/// Согласовать конфигурацию входа: предпочтителен i16 (данные микрофона
/// сразу в рабочем формате), затем f32.
pub fn negotiate_input(entry: &DeviceEntry) -> Result<StreamPlan, AudioError> {
    negotiate(entry, &[WireFormat::I16, WireFormat::F32])
}

/// Согласовать конфигурацию выхода: предпочтителен f32 (формат колбэка
/// воспроизведения), затем i16.
pub fn negotiate_output(entry: &DeviceEntry) -> Result<StreamPlan, AudioError> {
    negotiate(entry, &[WireFormat::F32, WireFormat::I16])
}

/// Согласование: формат из списка предпочтений, каналы mono → stereo,
/// частота контрактная (48 kHz), если устройство её держит, иначе дефолтная.
/// Пустой результат по всем комбинациям — понятная ошибка формата.
fn negotiate(
    entry: &DeviceEntry,
    preferred_formats: &[WireFormat],
) -> Result<StreamPlan, AudioError> {
    for &format in preferred_formats {
        for &channels in &[1u16, 2u16] {
            let matching: Vec<&ConfigRange> = entry
                .ranges
                .iter()
                .filter(|range| range.format == format && range.channels == channels)
                .collect();
            if matching.is_empty() {
                continue;
            }
            if matching
                .iter()
                .any(|range| rates_cover(&range.min_rate, &range.max_rate, SAMPLE_RATE_HZ))
            {
                return Ok(StreamPlan {
                    rate: SAMPLE_RATE_HZ,
                    channels,
                    format,
                });
            }
            if matching
                .iter()
                .any(|range| rates_cover(&range.min_rate, &range.max_rate, entry.default_rate))
            {
                return Ok(StreamPlan {
                    rate: entry.default_rate,
                    channels,
                    format,
                });
            }
        }
    }
    Err(AudioError::UnsupportedFormat)
}

fn rates_cover(min: &u32, max: &u32, rate: u32) -> bool {
    *min <= rate && rate <= *max
}

/// Разрешить запрос в список устройств.
///
/// * `System` — дефолтное устройство, иначе первое в списке (детерминированно);
///   список пуст — `Ok(None)` (направление отсутствует: например, слушаем
///   без микрофона).
/// * `Device(id)` — устройство по устойчивому идентификатору; исчезнувшее —
///   [`AudioError::DeviceNotFound`]. Выбор по индексу не делается.
pub fn resolve_choice<'a>(
    entries: &'a [DeviceEntry],
    choice: &DeviceChoice,
) -> Result<Option<&'a DeviceEntry>, AudioError> {
    match choice {
        DeviceChoice::System => Ok(entries
            .iter()
            .find(|entry| entry.is_default)
            .or_else(|| entries.first())),
        DeviceChoice::Device(id) => match find_by_id(entries, id) {
            Some(entry) => Ok(Some(entry)),
            None => Err(AudioError::DeviceNotFound),
        },
    }
}

/// Найти устройство по устойчивому идентификатору (совпадающие имена
/// различаются именно им).
pub fn find_by_id<'a>(entries: &'a [DeviceEntry], id: &str) -> Option<&'a DeviceEntry> {
    entries.iter().find(|entry| entry.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, is_default: bool, ranges: Vec<ConfigRange>) -> DeviceEntry {
        DeviceEntry {
            id: id.into(),
            name: "Устройство".into(),
            is_default,
            default_rate: 48_000,
            ranges,
        }
    }

    fn range(format: WireFormat, channels: u16, min: u32, max: u32) -> ConfigRange {
        ConfigRange {
            format,
            channels,
            min_rate: min,
            max_rate: max,
        }
    }

    /// Контрактная частота 48 kHz предпочитается, если устройство её держит
    /// (перенос тестов выбора частоты этапа 02).
    #[test]
    fn contract_rate_wins_when_supported() {
        let device = entry(
            "a",
            true,
            vec![
                range(WireFormat::I16, 1, 8_000, 8_000),
                range(WireFormat::I16, 1, 44_100, 48_000),
            ],
        );
        let plan = negotiate_input(&device).expect("план");
        assert_eq!(
            plan,
            StreamPlan {
                rate: 48_000,
                channels: 1,
                format: WireFormat::I16,
            }
        );
    }

    /// Без контрактной частоты берётся дефолтный формат устройства
    /// (сценарий BT-гарнитуры в режиме Hands-Free).
    #[test]
    fn default_rate_when_contract_unsupported() {
        let device = DeviceEntry {
            default_rate: 24_000,
            ..entry(
                "a",
                true,
                vec![
                    range(WireFormat::I16, 1, 8_000, 8_000),
                    range(WireFormat::I16, 1, 16_000, 16_000),
                    range(WireFormat::I16, 1, 24_000, 24_000),
                ],
            )
        };
        let plan = negotiate_input(&device).expect("план");
        assert_eq!(plan.rate, 24_000);
    }

    /// Пустой список диапазонов — согласование невозможно: понятная ошибка.
    #[test]
    fn no_ranges_is_unsupported_format() {
        let device = entry("a", true, vec![]);
        assert!(matches!(
            negotiate_input(&device),
            Err(AudioError::UnsupportedFormat)
        ));
        assert!(matches!(
            negotiate_output(&device),
            Err(AudioError::UnsupportedFormat)
        ));
    }

    /// Вход предпочитает i16, выход — f32: форматы колбэков не смешиваются.
    #[test]
    fn preferred_formats_differ_by_direction() {
        let device = entry(
            "a",
            true,
            vec![
                range(WireFormat::I16, 1, 48_000, 48_000),
                range(WireFormat::F32, 1, 48_000, 48_000),
            ],
        );
        assert_eq!(
            negotiate_input(&device).expect("вход").format,
            WireFormat::I16
        );
        assert_eq!(
            negotiate_output(&device).expect("выход").format,
            WireFormat::F32
        );
    }

    /// Стерео-фолбэк: если mono-формата нет, а stereo есть — берём stereo
    /// (преобразование в mono делает поток, см. `convert`).
    #[test]
    fn stereo_fallback_when_mono_unsupported() {
        let device = entry("a", true, vec![range(WireFormat::I16, 2, 48_000, 48_000)]);
        let plan = negotiate_input(&device).expect("план");
        assert_eq!(plan.channels, 2);
        assert_eq!(plan.format, WireFormat::I16);
    }

    /// Частоты устройства не покрывают ни контрактную, ни дефолтную:
    /// понятная ошибка вместо случайного выбора.
    #[test]
    fn rates_outside_everything_is_unsupported() {
        let device = DeviceEntry {
            default_rate: 44_100,
            ..entry("a", true, vec![range(WireFormat::I16, 1, 8_000, 16_000)])
        };
        assert!(matches!(
            negotiate_input(&device),
            Err(AudioError::UnsupportedFormat)
        ));
    }

    /// System: дефолтное устройство; без дефолта — первое (детерминированно).
    #[test]
    fn system_choice_prefers_default_then_first() {
        let devices = vec![
            entry("a", false, vec![]),
            entry("b", true, vec![]),
            entry("c", false, vec![]),
        ];
        let resolved = resolve_choice(&devices, &DeviceChoice::System)
            .expect("system")
            .expect("устройство");
        assert_eq!(resolved.id, "b");

        let no_default = vec![entry("a", false, vec![]), entry("b", false, vec![])];
        let resolved = resolve_choice(&no_default, &DeviceChoice::System)
            .expect("system")
            .expect("устройство");
        assert_eq!(resolved.id, "a");
    }

    /// Пустой список: System — направления нет (`Ok(None)`), конкретное
    /// устройство — ошибка исчезнувшего устройства.
    #[test]
    fn empty_list_system_is_none_specific_is_error() {
        let resolved = resolve_choice(&[], &DeviceChoice::System);
        assert!(resolved.is_ok_and(|value| value.is_none()));
        assert!(matches!(
            resolve_choice(&[], &DeviceChoice::Device("mic".into())),
            Err(AudioError::DeviceNotFound)
        ));
    }

    /// Одинаковые имена различаются идентификатором: выбирается нужное.
    #[test]
    fn same_names_resolved_by_id() {
        let mut first = entry("mic-1", true, vec![]);
        first.name = "Гарнитура".into();
        let mut second = entry("mic-2", false, vec![]);
        second.name = "Гарнитура".into();
        let devices = vec![first, second];

        let chosen = resolve_choice(&devices, &DeviceChoice::Device("mic-2".into()))
            .expect("выбор")
            .expect("устройство");
        assert_eq!(chosen.id, "mic-2");

        assert!(matches!(
            resolve_choice(&devices, &DeviceChoice::Device("mic-3".into())),
            Err(AudioError::DeviceNotFound)
        ));
    }
}
