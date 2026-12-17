//! Аудиоподсистема клиента: интерфейс управления сессией, выбор и смена
//! аудиоустройств, потоки CPAL, кодек, джиттер-буфер, микшер, ресемплер,
//! уровни и локальные проверки.
//!
//! Сетевой поток работает только с [`control::AudioController`]:
//! тесты подменяют реализацию без CPAL и физических устройств.
//! Экран настроек (этап 10) работает с [`control::AudioService`];
//! аппаратный слой устройств и потоков — за [`backend::AudioBackend`],
//! который тесты подменяют фейковым адаптером.

pub mod backend;
pub mod codec;
pub mod control;
pub mod convert;
pub mod devices;
pub mod handlers;
pub mod levels;
pub mod mixer;
pub mod resample;
pub mod streams;

pub use backend::{
    AudioBackend, AudioStream, CaptureCallback, ErrorCallback, PlaybackCallback, StreamErrorCode,
};
pub use control::{AudioController, AudioService, CpalAudioController, NullAudioService};
pub use devices::{
    ActiveDevice, ActiveDevices, ConfigRange, DeviceChoice, DeviceEntry, DeviceInfo,
    DeviceSelection, StreamPlan, WireFormat,
};
pub use levels::{
    AudioRuntime, ToneGenerator, GAIN_DEFAULT_PERCENT, GAIN_MAX_PERCENT, GAIN_MIN_PERCENT,
};
pub use streams::{AudioError, AudioEvent, MicPreview, SessionParams};
