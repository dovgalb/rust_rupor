//! Аппаратный слой аудиоподсистемы: перечисление устройств и открытие
//! потоков ([`AudioBackend`]).
//!
//! Реализация [`CpalBackend`] работает с CPAL; тесты этапа 09 подменяют
//! трейт фейковым адаптером и проверяют сценарии отключения, отказа
//! разрешения, занятой системы и сбоя второго потока без физического
//! железа.
//!
//! Правила колбэков (п. 6 этапа 09): в колбэках нет блокировок, аллокаций,
//! форматирования ошибок, логов и сетевых вызовов — колбэки используют
//! заранее выделенные стековые буферы и кольцевые буферы rtrb; ошибки
//! потоков передаются рабочим потокам кодом ([`StreamErrorCode`]), текст
//! печатает рабочий поток. Преобразования PCM и каналов
//! выполняют чистые функции из [`convert`](super::convert).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::convert;
use super::devices::{ConfigRange, DeviceEntry, StreamPlan, WireFormat};
use super::streams::AudioError;

/// Максимум сэмплов устройства, обрабатываемых за один проход колбэка.
/// Стек: 4800 * 2 байта на буфер — безопасно для аудио-потока.
pub const MAX_CALLBACK_SAMPLES: usize = 4_800;

/// Код ошибки аудиопотока. Колбэк складывает код в атомик (без аллокаций
/// и форматирования); рабочий поток забирает код и печатает текст.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamErrorCode {
    /// Устройство отключено или стало недоступно.
    DeviceNotAvailable = 1,
    /// Аудиосистема занята другим приложением.
    DeviceBusy = 2,
    /// Доступ запрещён (например, разрешение на микрофон в macOS).
    PermissionDenied = 3,
    /// Несовместимая конфигурация потока.
    UnsupportedConfig = 4,
    /// Прочая ошибка.
    Other = 5,
}

impl StreamErrorCode {
    /// Означает ли ошибка потерю устройства: передачу/воспроизведение
    /// нужно остановить до явного выбора нового устройства.
    pub fn is_lost(self) -> bool {
        matches!(self, Self::DeviceNotAvailable | Self::PermissionDenied)
    }

    /// Человекочитаемый текст для рабочего потока.
    pub fn text(self) -> &'static str {
        match self {
            Self::DeviceNotAvailable => "устройство недоступно (отключено)",
            Self::DeviceBusy => "аудиосистема занята",
            Self::PermissionDenied => "доступ к устройству запрещён",
            Self::UnsupportedConfig => "неподдерживаемая конфигурация потока",
            Self::Other => "прочая ошибка",
        }
    }

    /// Код для слота `AtomicU8` (0 — ошибки нет).
    pub fn slot(self) -> u8 {
        self as u8
    }

    /// Раскодировать слот; 0 (нет ошибки) и неизвестные значения — `None`.
    pub fn from_slot(slot: u8) -> Option<Self> {
        match slot {
            1 => Some(Self::DeviceNotAvailable),
            2 => Some(Self::DeviceBusy),
            3 => Some(Self::PermissionDenied),
            4 => Some(Self::UnsupportedConfig),
            5 => Some(Self::Other),
            _ => None,
        }
    }

    fn from_cpal(kind: cpal::ErrorKind) -> Self {
        match kind {
            cpal::ErrorKind::DeviceNotAvailable => Self::DeviceNotAvailable,
            cpal::ErrorKind::DeviceBusy => Self::DeviceBusy,
            cpal::ErrorKind::PermissionDenied => Self::PermissionDenied,
            cpal::ErrorKind::UnsupportedConfig => Self::UnsupportedConfig,
            _ => Self::Other,
        }
    }
}

/// Открытый поток: [`play`](AudioStream::play) запускает данные,
/// деструктор останавливает поток и освобождает ресурсы.
pub trait AudioStream: Send {
    fn play(&self) -> Result<(), AudioError>;
}

/// Колбэк захвата: получает порции mono i16 (формат устройства и каналы
/// уже преобразованы внутри потока).
pub type CaptureCallback = Box<dyn FnMut(&[i16]) + Send>;

/// Колбэк воспроизведения: заполняет буфер сэмплами mono i16
/// (незаполненный остаток — тишина).
pub type PlaybackCallback = Box<dyn FnMut(&mut [i16]) + Send>;

/// Колбэк ошибки потока: получает код ошибки (в колбэке не форматируется).
pub type ErrorCallback = Box<dyn Fn(StreamErrorCode) + Send>;

/// Аппаратный слой: списки устройств и открытие потоков.
///
/// Колбэки потоков получают и отдают сэмплы в рабочем формате потоков
/// (mono i16): преобразование формата устройства и числа каналов
/// выполняет реализация внутри потока, колбэк сессии о железе не знает.
pub trait AudioBackend: Send + Sync {
    /// Список устройств ввода в детерминированном порядке платформы.
    fn input_devices(&self) -> Result<Vec<DeviceEntry>, AudioError>;

    /// Список устройств вывода.
    fn output_devices(&self) -> Result<Vec<DeviceEntry>, AudioError>;

    /// Открыть поток ввода на устройстве по согласованной конфигурации.
    fn open_input(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: CaptureCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError>;

    /// Открыть поток вывода на устройстве по согласованной конфигурации.
    fn open_output(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: PlaybackCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError>;
}

/// Реализация поверх CPAL.
pub struct CpalBackend;

impl CpalBackend {
    /// Списать устройства направления в карточки. Устройство, отключившееся
    /// во время перечисления, пропускается: список не падает целиком.
    fn list(input: bool) -> Result<Vec<DeviceEntry>, AudioError> {
        let host = cpal::default_host();
        let default_id = if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
        .and_then(|device| device.id().ok());
        let devices: Vec<cpal::Device> = if input {
            host.input_devices()?.collect()
        } else {
            host.output_devices()?.collect()
        };

        let mut entries = Vec::with_capacity(devices.len());
        for device in devices {
            let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
                continue;
            };
            let direction = if input { "вход" } else { "выход" };
            let name = description.name();
            let (default, supported) = if input {
                (
                    device.default_input_config(),
                    device.supported_input_configs().map(collect_ranges),
                )
            } else {
                (
                    device.default_output_config(),
                    device.supported_output_configs().map(collect_ranges),
                )
            };
            let mut ranges = match supported {
                Ok(ranges) => ranges,
                Err(error) => {
                    eprintln!("[audio] {direction} {name:?}, запрос форматов: {error}");
                    Vec::new()
                }
            };
            let default_rate = match default {
                Ok(config) => {
                    // Некоторые драйверы сообщают рабочую конфигурацию
                    // по умолчанию отдельно от списка доступных форматов.
                    let rate = config.sample_rate();
                    if let Some(format) = wire_format(config.sample_format()) {
                        let range = ConfigRange {
                            format,
                            channels: config.channels(),
                            min_rate: rate,
                            max_rate: rate,
                        };
                        if !ranges.contains(&range) {
                            ranges.push(range);
                        }
                    } else {
                        eprintln!("[audio] {direction} {name:?}, неподдерживаемый формат по умолчанию: {}", config.sample_format());
                    }
                    rate
                }
                Err(error) => {
                    eprintln!("[audio] {direction} {name:?}, запрос формата по умолчанию: {error}");
                    if ranges.is_empty() {
                        continue;
                    }
                    0
                }
            };
            entries.push(DeviceEntry {
                id: id.to_string(),
                name: description.name().to_string(),
                is_default: default_id
                    .as_ref()
                    .is_some_and(|default_id| *default_id == id),
                default_rate,
                ranges,
            });
        }
        Ok(entries)
    }

    /// Найти устройство по устойчивому идентификатору повторным
    /// перечислением: `cpal` не гарантирует доступ к устройству по
    /// сохранённому id, а перечисление детерминировано.
    fn find_device(input: bool, id: &str) -> Result<cpal::Device, AudioError> {
        let host = cpal::default_host();
        let found = if input {
            host.input_devices()?
                .find(|device| device_id_matches(device, id))
        } else {
            host.output_devices()?
                .find(|device| device_id_matches(device, id))
        };
        found.ok_or(AudioError::DeviceNotFound)
    }
}

// Для ввода и вывода CPAL требует конкретный тип сэмпла при сборке потока.
macro_rules! build_stream {
    ($build:ident, $device:expr, $plan:expr, $samples:expr, $error:expr) => {{
        let config = stream_config($plan);
        match $plan.format {
            WireFormat::I16 => $build::<i16>($device, config, $samples, $error),
            WireFormat::F32 => $build::<f32>($device, config, $samples, $error),
            WireFormat::I32 => $build::<i32>($device, config, $samples, $error),
            WireFormat::I24 => $build::<cpal::I24>($device, config, $samples, $error),
            WireFormat::U16 => $build::<u16>($device, config, $samples, $error),
            WireFormat::F64 => $build::<f64>($device, config, $samples, $error),
            WireFormat::U32 => $build::<u32>($device, config, $samples, $error),
            WireFormat::U24 => $build::<cpal::U24>($device, config, $samples, $error),
            WireFormat::I8 => $build::<i8>($device, config, $samples, $error),
            WireFormat::U8 => $build::<u8>($device, config, $samples, $error),
            WireFormat::I64 => $build::<i64>($device, config, $samples, $error),
            WireFormat::U64 => $build::<u64>($device, config, $samples, $error),
        }
    }};
}

impl AudioBackend for CpalBackend {
    fn input_devices(&self) -> Result<Vec<DeviceEntry>, AudioError> {
        Self::list(true)
    }

    fn output_devices(&self) -> Result<Vec<DeviceEntry>, AudioError> {
        Self::list(false)
    }

    fn open_input(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: CaptureCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        let cpal_device = Self::find_device(true, &device.id)?;
        let stream = build_stream!(build_input, cpal_device, plan, on_samples, on_error)?;
        Ok(Box::new(CpalStream { stream }))
    }

    fn open_output(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: PlaybackCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        let cpal_device = Self::find_device(false, &device.id)?;
        let stream = build_stream!(build_output, cpal_device, plan, on_samples, on_error)?;
        Ok(Box::new(CpalStream { stream }))
    }
}

/// Хэндл потока CPAL: деструктор останавливает захват/воспроизведение.
struct CpalStream {
    stream: cpal::Stream,
}

impl AudioStream for CpalStream {
    fn play(&self) -> Result<(), AudioError> {
        // Поток создаётся остановленным: play запускает передачу данных.
        self.stream.play().map_err(map_cpal_error)
    }
}

// Порции измеряются в полных кадрах. Граница буфера mono не должна
// разрывать кадр, даже если число каналов не делит MAX_CALLBACK_SAMPLES.
fn build_input<T: cpal::SizedSample>(
    device: cpal::Device,
    config: cpal::StreamConfig,
    mut on_samples: CaptureCallback,
    on_error: ErrorCallback,
) -> Result<cpal::Stream, AudioError>
where
    i16: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels);
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                let mut mono = [0i16; MAX_CALLBACK_SAMPLES];
                for chunk in data.chunks(MAX_CALLBACK_SAMPLES * channels) {
                    let len = convert::read_interleaved(chunk, &mut mono, channels);
                    on_samples(&mono[..len]);
                }
            },
            move |error: cpal::Error| on_error(StreamErrorCode::from_cpal(error.kind())),
            None,
        )
        .map_err(map_cpal_error)
}

fn build_output<T: cpal::SizedSample + cpal::FromSample<i16>>(
    device: cpal::Device,
    config: cpal::StreamConfig,
    mut on_samples: PlaybackCallback,
    on_error: ErrorCallback,
) -> Result<cpal::Stream, AudioError> {
    let channels = usize::from(config.channels);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let mut mono = [0i16; MAX_CALLBACK_SAMPLES];
                for chunk in data.chunks_mut(MAX_CALLBACK_SAMPLES * channels) {
                    let frames = chunk.len() / channels;
                    on_samples(&mut mono[..frames]);
                    convert::write_interleaved(&mono[..frames], chunk, channels);
                }
            },
            move |error: cpal::Error| on_error(StreamErrorCode::from_cpal(error.kind())),
            None,
        )
        .map_err(map_cpal_error)
}

fn stream_config(plan: &StreamPlan) -> cpal::StreamConfig {
    cpal::StreamConfig {
        channels: plan.channels,
        sample_rate: plan.rate,
        buffer_size: cpal::BufferSize::Default,
    }
}

fn wire_format(format: cpal::SampleFormat) -> Option<WireFormat> {
    Some(match format {
        cpal::SampleFormat::I16 => WireFormat::I16,
        cpal::SampleFormat::F32 => WireFormat::F32,
        cpal::SampleFormat::I32 => WireFormat::I32,
        cpal::SampleFormat::I24 => WireFormat::I24,
        cpal::SampleFormat::U16 => WireFormat::U16,
        cpal::SampleFormat::F64 => WireFormat::F64,
        cpal::SampleFormat::U32 => WireFormat::U32,
        cpal::SampleFormat::U24 => WireFormat::U24,
        cpal::SampleFormat::I8 => WireFormat::I8,
        cpal::SampleFormat::U8 => WireFormat::U8,
        cpal::SampleFormat::I64 => WireFormat::I64,
        cpal::SampleFormat::U64 => WireFormat::U64,
        _ => return None,
    })
}

fn collect_ranges(
    configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Vec<ConfigRange> {
    configs
        .filter_map(|config| {
            Some(ConfigRange {
                format: wire_format(config.sample_format())?,
                channels: config.channels(),
                min_rate: config.min_sample_rate(),
                max_rate: config.max_sample_rate(),
            })
        })
        .collect()
}

fn device_id_matches(device: &cpal::Device, id: &str) -> bool {
    device
        .id()
        .is_ok_and(|device_id| device_id.to_string() == id)
}

/// Ошибка CPAL в понятную ошибку сессии: отказ разрешения, занятая
/// система, исчезнувшее устройство и неподдерживаемая конфигурация
/// различаются, прочее оборачивается как есть.
fn map_cpal_error(error: cpal::Error) -> AudioError {
    eprintln!("[audio] CPAL {:?}: {error}", error.kind());
    match error.kind() {
        cpal::ErrorKind::PermissionDenied => AudioError::PermissionDenied,
        cpal::ErrorKind::DeviceBusy => AudioError::DeviceBusy,
        cpal::ErrorKind::DeviceNotAvailable => AudioError::DeviceNotFound,
        cpal::ErrorKind::UnsupportedConfig => AudioError::UnsupportedFormat,
        _ => AudioError::Cpal(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_slots_round_trip() {
        for code in [
            StreamErrorCode::DeviceNotAvailable,
            StreamErrorCode::DeviceBusy,
            StreamErrorCode::PermissionDenied,
            StreamErrorCode::UnsupportedConfig,
            StreamErrorCode::Other,
        ] {
            assert_eq!(StreamErrorCode::from_slot(code.slot()), Some(code));
        }
        // 0 — слот «ошибки нет».
        assert_eq!(StreamErrorCode::from_slot(0), None);
    }

    #[test]
    fn lost_codes_are_disconnect_and_denied() {
        assert!(StreamErrorCode::DeviceNotAvailable.is_lost());
        assert!(StreamErrorCode::PermissionDenied.is_lost());
        assert!(!StreamErrorCode::DeviceBusy.is_lost());
        assert!(!StreamErrorCode::UnsupportedConfig.is_lost());
        assert!(!StreamErrorCode::Other.is_lost());
    }
}
