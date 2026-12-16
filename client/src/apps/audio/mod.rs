//! Аудиоподсистема клиента: интерфейс управления сессией, потоки CPAL,
//! кодек, джиттер-буфер, микшер и ресемплер.
//!
//! Сетевой поток работает только с [`control::AudioController`]:
//! тесты подменяют реализацию без CPAL и физических устройств.

pub mod codec;
pub mod control;
pub mod handlers;
pub mod mixer;
pub mod resample;
pub mod streams;

pub use control::{AudioController, CpalAudioController};
pub use streams::{AudioError, AudioEvent};
