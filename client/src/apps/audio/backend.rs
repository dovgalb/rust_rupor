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
//! печатает рабочий поток. Преобразования формата и каналов (i16/f32,
//! mono/stereo) — чистые функции из [`convert`](super::convert).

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
            let (default_rate, ranges) = if input {
                let (Ok(default_config), Ok(configs)) = (
                    device.default_input_config(),
                    device.supported_input_configs(),
                ) else {
                    continue;
                };
                (default_config.sample_rate(), collect_ranges(configs))
            } else {
                let (Ok(default_config), Ok(configs)) = (
                    device.default_output_config(),
                    device.supported_output_configs(),
                ) else {
                    continue;
                };
                (default_config.sample_rate(), collect_ranges(configs))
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
        let stream = match plan.format {
            WireFormat::I16 => build_input::<i16>(
                cpal_device,
                stream_config(plan),
                plan.channels,
                on_samples,
                on_error,
            )?,
            WireFormat::F32 => build_input::<f32>(
                cpal_device,
                stream_config(plan),
                plan.channels,
                on_samples,
                on_error,
            )?,
        };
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
        let stream = match plan.format {
            WireFormat::I16 => build_output::<i16>(
                cpal_device,
                stream_config(plan),
                plan.channels,
                on_samples,
                on_error,
            )?,
            WireFormat::F32 => build_output::<f32>(
                cpal_device,
                stream_config(plan),
                plan.channels,
                on_samples,
                on_error,
            )?,
        };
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
        self.stream.play().map_err(AudioError::Cpal)
    }
}

/// Преобразование сэмплов устройства в рабочий формат (mono i16) и обратно.
trait DeviceSamples: cpal::SizedSample {
    /// Порция сэмплов устройства → i16 в `dst`.
    fn to_i16(chunk: &[Self], dst: &mut [i16]) -> usize;
    /// Mono i16 → буфер устройства с чередованием каналов.
    fn from_mono_i16(mono: &[i16], dst: &mut [Self], channels: u16);
}

impl DeviceSamples for i16 {
    fn to_i16(chunk: &[i16], dst: &mut [i16]) -> usize {
        let count = chunk.len().min(dst.len());
        dst[..count].copy_from_slice(&chunk[..count]);
        count
    }

    fn from_mono_i16(mono: &[i16], dst: &mut [i16], channels: u16) {
        convert::write_i16_interleaved(mono, dst, channels);
    }
}

impl DeviceSamples for f32 {
    fn to_i16(chunk: &[f32], dst: &mut [i16]) -> usize {
        convert::f32_to_i16(chunk, dst)
    }

    fn from_mono_i16(mono: &[i16], dst: &mut [f32], channels: u16) {
        convert::write_f32_interleaved(mono, dst, channels);
    }
}

/// Поток ввода: колбэк только конвертирует сэмпл и кладёт в кольцо
/// сессии (через `on_samples`); аллокаций, блокировок и логов нет.
fn build_input<T: DeviceSamples>(
    device: cpal::Device,
    config: cpal::StreamConfig,
    channels: u16,
    mut on_samples: CaptureCallback,
    on_error: ErrorCallback,
) -> Result<cpal::Stream, AudioError> {
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                let mut buffer = [0i16; MAX_CALLBACK_SAMPLES];
                for chunk in data.chunks(MAX_CALLBACK_SAMPLES) {
                    let converted = T::to_i16(chunk, &mut buffer);
                    let len = if channels == 2 {
                        convert::downmix_stereo_in_place(&mut buffer[..converted])
                    } else {
                        converted
                    };
                    on_samples(&buffer[..len]);
                }
            },
            move |error: cpal::Error| {
                // Колбэк: только код ошибки, без форматирования.
                on_error(StreamErrorCode::from_cpal(error.kind()));
            },
            None,
        )
        .map_err(map_cpal_error)
}

/// Поток вывода: колбэк запрашивает mono i16 у сессии (`on_samples`) и
/// конвертирует его в формат устройства; аллокаций и блокировок нет.
fn build_output<T: DeviceSamples>(
    device: cpal::Device,
    config: cpal::StreamConfig,
    channels: u16,
    mut on_samples: PlaybackCallback,
    on_error: ErrorCallback,
) -> Result<cpal::Stream, AudioError> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let mut mono = [0i16; MAX_CALLBACK_SAMPLES];
                for chunk in data.chunks_mut(MAX_CALLBACK_SAMPLES) {
                    let frames = chunk.len() / channels as usize;
                    if frames == 0 {
                        break;
                    }
                    // Сессия заполняет буфер целиком: что не пришло из
                    // кольца — тишина (естественный андерабан).
                    on_samples(&mut mono[..frames]);
                    T::from_mono_i16(&mono[..frames], chunk, channels);
                }
            },
            move |error: cpal::Error| {
                on_error(StreamErrorCode::from_cpal(error.kind()));
            },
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

fn collect_ranges(
    configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Vec<ConfigRange> {
    configs
        .filter_map(|config| {
            // Форматы, которые сессия не поддерживает, пропускаются:
            // если устройством нечего предложить, согласование вернёт
            // понятную ошибку неподдерживаемого формата.
            let format = match config.sample_format() {
                cpal::SampleFormat::I16 => WireFormat::I16,
                cpal::SampleFormat::F32 => WireFormat::F32,
                _ => return None,
            };
            Some(ConfigRange {
                format,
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
