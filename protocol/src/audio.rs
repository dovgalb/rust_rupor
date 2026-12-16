//! Константы аудиоконтракта. Единственное место, где они заданы.
//!
//! 48 kHz, mono, кадр 20 мс (960 сэмплов), Opus VoIP 32 кбит/с.

/// Частота дискретизации, Гц.
pub const SAMPLE_RATE_HZ: u32 = 48_000;
/// Число каналов (mono).
pub const CHANNELS: usize = 1;
/// Длительность кадра, мс.
pub const FRAME_DURATION_MS: u64 = 20;
/// Размер кадра в сэмплах: 48000 * 20 / 1000 = 960.
pub const FRAME_SAMPLES: usize = 960;
/// Битрейт кодирования, бит/с.
pub const BITRATE_BPS: u32 = 32_000;
/// Максимальный размер бинарного кадра (заголовок + Opus payload).
/// Теоретический максимум Opus-пакета — 1275 байт, плюс заголовок 12 байт.
pub const MAX_AUDIO_FRAME_BYTES: usize = 1500;
