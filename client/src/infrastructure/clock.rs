//! Источник времени клиента.
//!
//! Метки «говорит» и фильтр подсветки в снимке считаются по миллисекундам
//! из этого источника. Тесты подменяют часы, чтобы проверять окно
//! подсветки без ожидания реального времени.

use std::sync::OnceLock;
use std::time::Instant;

/// Источник монотонного времени в миллисекундах.
pub trait Clock: Send + Sync {
    /// Текущее время в миллисекундах (относительно произвольной точки
    /// отсчёта; важны только разности).
    fn now_ms(&self) -> u64;
}

/// Часы операционной системы: монотонный источник от первой инициализации.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
    }
}
