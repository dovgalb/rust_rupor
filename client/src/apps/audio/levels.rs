//! Уровни и усиление аудио: разделяемое состояние сессии и чистые
//! функции измерения/регулировки.
//!
//! [`AudioRuntime`] живёт столько же, сколько контроллер: его читают и
//! меняют UI-поток и рабочие потоки звука (атомарно, без блокировок).
//! Регулировка уровней — атомарная (proc-целочисленная), с защитой от
//! перегрузки (насыщение до границ i16). Локальные проверки (тестовый
//! сигнал, индикатор микрофона) не влияют на сеть и не снимают mute.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Минимальное усиление, процентов.
pub const GAIN_MIN_PERCENT: u32 = 0;
/// Максимальное усиление, процентов (200% — удвоение).
pub const GAIN_MAX_PERCENT: u32 = 200;
/// Усиление по умолчанию: 100% — без изменения.
pub const GAIN_DEFAULT_PERCENT: u32 = 100;

/// Частота локального тестового сигнала, Гц.
pub const TONE_FREQUENCY_HZ: f64 = 440.0;
/// Амплитуда тестового сигнала: запас от перегрузки при любых уровнях.
pub const TONE_AMPLITUDE: i16 = 8_000;

/// Разделяемое состояние аудиоподсистемы: уровень и усиление, флаги
/// локальных проверок и потерянных устройств.
pub struct AudioRuntime {
    /// Пиковый уровень микрофона (0..32768): индикатор UI.
    input_level: AtomicU32,
    input_gain: AtomicU32,
    output_gain: AtomicU32,
    /// Локальная проверка динамиков: тестовый сигнал идёт только в вывод.
    test_tone: AtomicBool,
    /// Выбранный микрофон потерян: передача остановлена до явного выбора.
    capture_lost: AtomicBool,
    /// Устройство вывода потеряно: воспроизведение остановлено.
    output_lost: AtomicBool,
}

impl AudioRuntime {
    pub fn new() -> Self {
        Self {
            input_level: AtomicU32::new(0),
            input_gain: AtomicU32::new(GAIN_DEFAULT_PERCENT),
            output_gain: AtomicU32::new(GAIN_DEFAULT_PERCENT),
            test_tone: AtomicBool::new(false),
            capture_lost: AtomicBool::new(false),
            output_lost: AtomicBool::new(false),
        }
    }

    pub fn input_level(&self) -> u32 {
        self.input_level.load(Ordering::Relaxed)
    }

    pub fn set_input_level(&self, level: u32) {
        self.input_level.store(level, Ordering::Relaxed);
    }

    /// Усиление входа, процентов (с ограничением [GAIN_MIN; GAIN_MAX]).
    pub fn input_gain(&self) -> u32 {
        self.input_gain.load(Ordering::Relaxed)
    }

    pub fn set_input_gain(&self, percent: u32) {
        self.input_gain.store(
            percent.clamp(GAIN_MIN_PERCENT, GAIN_MAX_PERCENT),
            Ordering::Relaxed,
        );
    }

    /// Усиление выхода, процентов.
    pub fn output_gain(&self) -> u32 {
        self.output_gain.load(Ordering::Relaxed)
    }

    pub fn set_output_gain(&self, percent: u32) {
        self.output_gain.store(
            percent.clamp(GAIN_MIN_PERCENT, GAIN_MAX_PERCENT),
            Ordering::Relaxed,
        );
    }

    pub fn test_tone(&self) -> bool {
        self.test_tone.load(Ordering::Relaxed)
    }

    pub fn set_test_tone(&self, on: bool) {
        self.test_tone.store(on, Ordering::Relaxed);
    }

    pub fn capture_lost(&self) -> bool {
        self.capture_lost.load(Ordering::Relaxed)
    }

    pub fn set_capture_lost(&self, lost: bool) {
        self.capture_lost.store(lost, Ordering::Relaxed);
    }

    pub fn output_lost(&self) -> bool {
        self.output_lost.load(Ordering::Relaxed)
    }

    pub fn set_output_lost(&self, lost: bool) {
        self.output_lost.store(lost, Ordering::Relaxed);
    }

    /// Сброс состояния жизни сессии: потеря устройств, уровень, локальная
    /// проверка. Вызывается при запуске и остановке сессии: новая сессия
    /// начинается с чистых флагов. Усиления — настройки пользователя,
    /// не сбрасываются.
    pub fn reset_call_state(&self) {
        self.set_capture_lost(false);
        self.set_output_lost(false);
        self.set_input_level(0);
        self.set_test_tone(false);
    }

    /// Сброс только флагов потерянных устройств: перестройка потоков при
    /// смене устройств продолжает звонок, локальная проверка не гаснет.
    pub fn reset_lost(&self) {
        self.set_capture_lost(false);
        self.set_output_lost(false);
    }
}

impl Default for AudioRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// Применить усиление в процентах к сэмплам с защитой от перегрузки.
///
/// Арифметика целочисленная и симметричная: деление на 100 с усечением к
/// нулю, насыщение до границ i16. 100% — прозрачно, 0% — тишина.
pub fn apply_gain_percent(samples: &mut [i16], percent: u32) {
    if percent == GAIN_DEFAULT_PERCENT {
        return; // частный случай: без изменения
    }
    let gain = i64::from(percent);
    for sample in samples.iter_mut() {
        let value = (i64::from(*sample) * gain) / 100;
        *sample = value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    }
}

/// Пиковый уровень сэмплов (0..32768): индикатор микрофона.
pub fn peak_level(samples: &[i16]) -> u32 {
    samples
        .iter()
        .map(|sample| u32::from(sample.unsigned_abs()))
        .max()
        .unwrap_or(0)
}

/// Генератор локального тестового сигнала для проверки динамиков.
///
/// Сигнал детерминированный (синусолада с постоянной фазовой развёрткой)
/// и не аллоцирует: [`fill_frame`](Self::fill_frame) пишет в буфер
/// вызывающей стороны. Тон не кодируется и не уходит в сеть.
pub struct ToneGenerator {
    phase: f64,
    step: f64,
}

impl ToneGenerator {
    /// Генератор с непрерывной фазой для частоты `rate_hz`.
    pub fn new(rate_hz: u32) -> Self {
        Self {
            phase: 0.0,
            step: 2.0 * std::f64::consts::PI * TONE_FREQUENCY_HZ / f64::from(rate_hz),
        }
    }

    /// Записать один кадр тона в `out`; фаза продолжается со следующего
    /// вызова (сигнал непрерывен между кадрами).
    pub fn fill_frame(&mut self, out: &mut [i16]) {
        for slot in out.iter_mut() {
            *slot = (TONE_AMPLITUDE as f64 * self.phase.sin()).round() as i16;
            self.phase += self.step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_default_is_transparent() {
        let mut samples = [1_000i16, -2_000, 30_000];
        apply_gain_percent(&mut samples, GAIN_DEFAULT_PERCENT);
        assert_eq!(samples, [1_000, -2_000, 30_000]);
    }

    #[test]
    fn gain_scales_symmetrically() {
        let mut samples = [1_000i16, -1_000];
        apply_gain_percent(&mut samples, 150);
        assert_eq!(samples, [1_500, -1_500]);
    }

    #[test]
    fn gain_protection_clamps() {
        // 200% от громкого сигнала: насыщение, а не заворот в отрицательные.
        let mut samples = [30_000i16, -30_000];
        apply_gain_percent(&mut samples, 200);
        assert_eq!(samples, [i16::MAX, i16::MIN]);

        // 0% — тишина.
        let mut samples = [30_000i16, -30_000];
        apply_gain_percent(&mut samples, 0);
        assert_eq!(samples, [0, 0]);
    }

    #[test]
    fn runtime_gains_clamped_and_default() {
        let runtime = AudioRuntime::new();
        assert_eq!(runtime.input_gain(), GAIN_DEFAULT_PERCENT);
        assert_eq!(runtime.output_gain(), GAIN_DEFAULT_PERCENT);
        runtime.set_input_gain(500);
        runtime.set_output_gain(0);
        assert_eq!(runtime.input_gain(), GAIN_MAX_PERCENT);
        assert_eq!(runtime.output_gain(), GAIN_MIN_PERCENT);
    }

    #[test]
    fn runtime_reset_call_state_keeps_gains() {
        let runtime = AudioRuntime::new();
        runtime.set_input_gain(150);
        runtime.set_capture_lost(true);
        runtime.set_output_lost(true);
        runtime.set_input_level(1_000);
        runtime.set_test_tone(true);

        runtime.reset_call_state();
        assert!(!runtime.capture_lost());
        assert!(!runtime.output_lost());
        assert_eq!(runtime.input_level(), 0);
        assert!(!runtime.test_tone());
        // Усиления — настройки пользователя: переживают сброс сессии.
        assert_eq!(runtime.input_gain(), 150);
    }

    #[test]
    fn peak_level_is_max_magnitude() {
        assert_eq!(peak_level(&[]), 0);
        assert_eq!(peak_level(&[0, -5, 3]), 5);
        assert_eq!(peak_level(&[i16::MIN]), 32_768);
        assert_eq!(peak_level(&[100, -200, 50]), 200);
    }

    #[test]
    fn tone_is_bounded_and_deterministic() {
        let mut first = ToneGenerator::new(48_000);
        let mut second = ToneGenerator::new(48_000);
        let mut frame_a = [0i16; 960];
        let mut frame_b = [0i16; 960];
        first.fill_frame(&mut frame_a);
        second.fill_frame(&mut frame_b);
        assert_eq!(frame_a, frame_b);
        assert!(frame_a
            .iter()
            .all(|&sample| sample.unsigned_abs() <= TONE_AMPLITUDE.unsigned_abs()));
        // Тон не тишина: индикатор проверки что-то слышит.
        assert!(frame_a.iter().any(|&sample| sample != 0));
    }

    #[test]
    fn tone_phase_is_continuous_across_frames() {
        // Два вызова по половине кадра == один вызов на весь кадр:
        // фаза не сбрасывается между вызовами.
        let mut split = ToneGenerator::new(48_000);
        let mut split_frames = [0i16; 1_920];
        split.fill_frame(&mut split_frames[..960]);
        split.fill_frame(&mut split_frames[960..]);

        let mut whole = ToneGenerator::new(48_000);
        let mut whole_frames = [0i16; 1_920];
        whole.fill_frame(&mut whole_frames);

        assert_eq!(split_frames, whole_frames);
    }
}
