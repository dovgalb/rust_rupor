//! Ресемплер линейной интерполяции для mono i16.
//!
//! Используется, когда частота устройства отличается от контрактных
//! 48 kHz: BT-гарнитура в режиме Hands-Free живёт на 16/24 kHz, часть
//! устройств Windows — на 44.1 kHz.
//!
//! Ресемплер хранит состояние: дробную позицию следующего выходного
//! сэмпла и соседний сэмпл на границе куска. Весь расчёт — чистая
//! функция состояния и входа, побочных эффектов нет, поэтому модуль
//! полностью покрыт юнит-тестами.

/// Ресемплер линейной интерполяции, mono, i16.
pub struct LinearResampler {
    /// Сколько сэмплов входа приходится на один выходной
    /// (`input_rate / output_rate`).
    step: f64,
    /// Позиция следующего выходного сэмпла относительно первого сэмпла
    /// входа следующего вызова `process`. Может быть отрицательной только
    /// сразу после границы куска — тогда заполнен `carry`.
    pos: f64,
    /// Соседний слева сэмпл на границе кусков: последний сэмпл предыдущего
    /// входа. Смысл имеет только при `pos < 0.0`.
    carry: Option<i16>,
}

impl LinearResampler {
    /// Создать ресемплер из `input_rate` Hz в `output_rate` Hz.
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        Self {
            step: input_rate as f64 / output_rate as f64,
            pos: 0.0,
            carry: None,
        }
    }

    /// Прересемплить `input`, дописав результат в `output`.
    ///
    /// Состояние сохраняется между вызовами: следующий вызов продолжает
    /// интерполяцию с места остановки предыдущего. На длинном отрезке
    /// длина выхода равна `длина_входа * output_rate / input_rate`.
    pub fn process(&mut self, input: &[i16], output: &mut Vec<i16>) {
        let len = input.len();
        if len == 0 {
            return;
        }
        loop {
            let floor = self.pos.floor();
            if floor < 0.0 {
                // Позиция до начала куска: сосед слева — последний сэмпл
                // предыдущего входа (`carry`), сосед справа — первый
                // сэмпл текущего куска.
                let left = self
                    .carry
                    .expect("carry заполнен при отрицательной позиции")
                    as f64;
                output.push(lerp(left, input[0] as f64, self.pos - floor));
                self.pos += self.step;
                continue;
            }
            let i0 = floor as usize;
            // Сосед справа должен быть внутри текущего куска; иначе
            // нужен следующий вход.
            if i0 + 1 >= len {
                break;
            }
            output.push(lerp(
                input[i0] as f64,
                input[i0 + 1] as f64,
                self.pos - floor,
            ));
            self.pos += self.step;
        }
        // Позиция дошла до конца куска: сдвигаем начало отсчёта так,
        // чтобы вход следующего вызова продолжал поток.
        self.pos -= len as f64;
        if self.pos < 0.0 {
            // Сосед слева — последний сэмпл этого куска, сосед справа —
            // первый сэмпл следующего куска.
            self.carry = Some(input[len - 1]);
        } else {
            self.carry = None;
        }
    }
}

/// Линейная интерполяция между `left` и `right` на доле `t` ∈ [0, 1).
/// Результат лежит между соседями, поэтому переполнения i16 не бывает.
fn lerp(left: f64, right: f64, t: f64) -> i16 {
    (left + (right - left) * t).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTRACT: u32 = 48_000;

    /// Растущая последовательность 0, 1, 2, ... — удобна для проверки
    /// позиций: сэмпл с номером i равен i.
    fn ramp(len: usize) -> Vec<i16> {
        (0..len as i16).collect()
    }

    /// Постоянный сигнал проходит без искажений при любом отношении.
    #[test]
    fn constant_signal_is_transparent() {
        let mut resampler = LinearResampler::new(24_000, CONTRACT);
        let input = vec![7i16; 480];
        let mut output = Vec::new();
        resampler.process(&input, &mut output);
        assert!(output.iter().all(|&sample| sample == 7));
        // Длина ≈ 2×480; точное значение зависит от того, где заканчивается
        // последний выходной сэмпл внутри куска.
        assert!((950..=970).contains(&output.len()));
    }

    /// Понижение в 2 раза: из рампы выборка каждого второго сэмпла.
    #[test]
    fn downsampling_by_two() {
        let mut resampler = LinearResampler::new(CONTRACT, 24_000);
        let input = ramp(480);
        let mut output = Vec::new();
        resampler.process(&input, &mut output);
        // Выходы на позициях 0, 2, ..., 478: t = 0, значение равно
        // самому сэмплу входа.
        assert_eq!(output, (0..480i16).step_by(2).collect::<Vec<_>>());
    }

    /// Дробка на куски не влияет на результат: состояние переносится
    /// между вызовами точно. Допуск 1 LSB — из-за накопления float-дрейфа
    /// на точных границах округления (позиция ровно на .5): при дробке
    /// отсчёт периодически сбрасывается, дрейф другой.
    #[test]
    fn chunked_equals_oneshot() {
        let input = ramp(960);

        let mut one_shot = Vec::new();
        LinearResampler::new(44_100, CONTRACT).process(&input, &mut one_shot);

        let mut chunked = Vec::new();
        let mut resampler = LinearResampler::new(44_100, CONTRACT);
        for chunk in input.chunks(7) {
            resampler.process(chunk, &mut chunked);
        }

        assert!(chunked.len() >= one_shot.len());
        for (a, b) in chunked.iter().zip(&one_shot[..]) {
            assert!(
                (a - b).abs() <= 1,
                "расхождение на границе куска: {a} != {b}"
            );
        }
    }

    /// Round-trip 48k → 44.1k → 48k сохраняет низкочастотную синусоиду
    /// в пределах пары LSB (ошибка линейной интерполяции мала, основной
    /// вклад вносит округление).
    #[test]
    fn round_trip_preserves_low_frequency() {
        let n = 4_800;
        let original: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f64 / CONTRACT as f64;
                (4_000.0 * (2.0 * std::f64::consts::PI * 100.0 * t).sin()).round() as i16
            })
            .collect();

        let mut downsampled = Vec::new();
        LinearResampler::new(CONTRACT, 44_100).process(&original, &mut downsampled);
        let mut upsampled = Vec::new();
        LinearResampler::new(44_100, CONTRACT).process(&downsampled, &mut upsampled);

        let common = upsampled.len().min(original.len());
        let max_diff = upsampled[..common]
            .iter()
            .zip(&original[..common])
            .map(|(a, b)| (a - b).abs())
            .max()
            .expect("пустой результат");
        assert!(max_diff <= 2, "ошибка round-trip: {max_diff} LSB");
    }

    /// Пустой вход — no-op: состояние и выход не меняются.
    #[test]
    fn empty_input_is_noop() {
        let mut resampler = LinearResampler::new(CONTRACT, 24_000);
        let mut output = Vec::new();
        resampler.process(&[], &mut output);
        assert!(output.is_empty());
    }
}
