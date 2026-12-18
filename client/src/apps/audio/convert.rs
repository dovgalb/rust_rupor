//! Чистые преобразования сэмплов между форматом устройства и рабочим
//! форматом потоков (mono i16).
//!
//! Колбэки cpal не аллоцируют: преобразования пишут в заранее выделенные
//! буферы вызывающей стороны. Все функции — чистые, покрыты юнит-тестами.

/// f32 из диапазона [-1, 1] → i16 с жёстким ограничением (защита от
/// перегрузки). Возвращает число записанных сэмплов.
pub fn f32_to_i16(src: &[f32], dst: &mut [i16]) -> usize {
    let count = src.len().min(dst.len());
    for (slot, &sample) in dst[..count].iter_mut().zip(&src[..count]) {
        *slot = (sample * 32767.0)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }
    count
}

/// i16 → f32 диапазона [-1, 1]: деление на 32768 (тот же множитель,
/// что и в обратном направлении воспроизведения).
pub fn i16_to_f32(src: &[i16], dst: &mut [f32]) -> usize {
    let count = src.len().min(dst.len());
    for (slot, &sample) in dst[..count].iter_mut().zip(&src[..count]) {
        *slot = sample as f32 / 32768.0;
    }
    count
}

/// Стерео i16 → mono i16 на месте (берётся первый канал кадра).
/// Запись в `samples[i]` не затрагивает читаемый `samples[2 * i]`,
/// поэтому преобразование безопасно на месте. Возвращает новую длину
/// (число кадров).
pub fn downmix_stereo_in_place(samples: &mut [i16]) -> usize {
    let frames = samples.len() / 2;
    for index in 0..frames {
        samples[index] = samples[2 * index];
    }
    frames
}

/// Как и для стереомикрофона, берём первый канал каждого полного кадра.
/// На многоканальной звуковой карте остальные входы могут быть независимыми.
pub(super) fn read_interleaved<T: cpal::Sample>(
    src: &[T],
    dst: &mut [i16],
    channels: usize,
) -> usize
where
    i16: cpal::FromSample<T>,
{
    use cpal::Sample;
    let frames = (src.len() / channels).min(dst.len());
    for (slot, frame) in dst.iter_mut().zip(src.chunks_exact(channels)) {
        *slot = i16::from_sample(frame[0]);
    }
    frames
}

/// Голос идёт в переднюю пару (либо единственный канал). Остальные
/// каналы, в том числе сабвуфер, заполняем тишиной в формате устройства.
pub(super) fn write_interleaved<T: cpal::Sample + cpal::FromSample<i16>>(
    mono: &[i16],
    dst: &mut [T],
    channels: usize,
) {
    for (frame, &sample) in dst.chunks_exact_mut(channels).zip(mono) {
        let (front, rest) = frame.split_at_mut(channels.min(2));
        front.fill(T::from_sample(sample));
        rest.fill(T::EQUILIBRIUM);
    }
    let written = mono.len().min(dst.len() / channels) * channels;
    dst[written..].fill(T::EQUILIBRIUM);
}

pub fn write_i16_interleaved(mono: &[i16], dst: &mut [i16], channels: u16) {
    write_interleaved(mono, dst, channels.into());
}

pub fn write_f32_interleaved(mono: &[i16], dst: &mut [f32], channels: u16) {
    write_interleaved(mono, dst, channels.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_to_i16_scales_and_clamps() {
        let src = [0.0f32, 1.0, -1.0, 0.5, -0.5, 2.0, -3.0];
        let mut dst = [0i16; 7];
        let count = f32_to_i16(&src, &mut dst);
        assert_eq!(count, 7);
        assert_eq!(dst[0], 0);
        assert_eq!(dst[1], 32767);
        assert_eq!(dst[2], -32767);
        assert_eq!(dst[3], 16384); // 0.5 * 32767 округляется
        assert_eq!(dst[5], 32767); // перегрузка ограничена, а не заёрнута
        assert_eq!(dst[6], -32768); // нижняя граница i16, а не заворот
    }

    #[test]
    fn i16_to_f32_round_trip_within_one_lsb() {
        let src = [0i16, 1_000, -1_000, i16::MAX, i16::MIN];
        let mut mid = [0f32; 5];
        i16_to_f32(&src, &mut mid);
        let mut back = [0i16; 5];
        f32_to_i16(&mid, &mut back);
        for (original, round) in src.iter().zip(&back) {
            assert!((original - round).abs() <= 1, "{original} -> {round}");
        }
    }

    #[test]
    fn i16_to_f32_matches_playback_scale() {
        // Множитель воспроизведения: i16::MAX → ~1.0.
        let mut dst = [0f32; 1];
        i16_to_f32(&[i16::MAX], &mut dst);
        assert!((dst[0] - 1.0).abs() < 0.001);
    }

    #[test]
    fn downmix_takes_first_channel_in_place() {
        let mut samples = [1i16, 10, 2, 20, 3, 30];
        let frames = downmix_stereo_in_place(&mut samples);
        assert_eq!(frames, 3);
        assert_eq!(&samples[..3], &[1, 2, 3]);
    }

    #[test]
    fn downmix_odd_length_drops_last_sample() {
        let mut samples = [1i16, 10, 2];
        assert_eq!(downmix_stereo_in_place(&mut samples), 1);
        assert_eq!(samples[0], 1);
    }

    #[test]
    fn write_i16_mono_is_copy() {
        let mono = [1i16, 2, 3];
        let mut dst = [0i16; 3];
        write_i16_interleaved(&mono, &mut dst, 1);
        assert_eq!(dst, [1, 2, 3]);
    }

    #[test]
    fn write_i16_stereo_duplicates() {
        let mono = [1i16, 2];
        let mut dst = [0i16; 4];
        write_i16_interleaved(&mono, &mut dst, 2);
        assert_eq!(dst, [1, 1, 2, 2]);
    }

    #[test]
    fn write_f32_stereo_converts_and_duplicates() {
        let mono = [16384i16];
        let mut dst = [0f32; 2];
        write_f32_interleaved(&mono, &mut dst, 2);
        assert!((dst[0] - 0.5).abs() < 0.001);
        assert_eq!(dst[0], dst[1]);
    }

    #[test]
    fn pcm_variants_preserve_signal_and_silence() {
        fn round_trip<T: cpal::Sample + cpal::FromSample<i16>>()
        where
            i16: cpal::FromSample<T>,
        {
            let input = [i16::MIN, -16384, 0, 16384, 32512];
            let mut wire = [T::EQUILIBRIUM; 30];
            write_interleaved(&input, &mut wire, 6);
            let mut output = [0; 5];
            assert_eq!(read_interleaved(&wire, &mut output, 6), input.len());
            assert_eq!(input, output);
        }
        round_trip::<i8>();
        round_trip::<u8>();
        round_trip::<i16>();
        round_trip::<u16>();
        round_trip::<cpal::I24>();
        round_trip::<cpal::U24>();
        round_trip::<i32>();
        round_trip::<u32>();
        round_trip::<i64>();
        round_trip::<u64>();
        round_trip::<f32>();
        round_trip::<f64>();
    }

    #[test]
    fn surround_uses_front_pair_and_unsigned_silence() {
        let mut dst = [1u16; 17];
        write_interleaved(&[i16::MIN, i16::MAX], &mut dst, 8);
        assert_eq!(&dst[..2], &[0, 0]);
        assert_eq!(&dst[2..8], &[32768; 6]);
        assert_eq!(&dst[8..10], &[65535, 65535]);
        assert_eq!(&dst[10..], &[32768; 7]);
    }

    #[test]
    fn multichannel_capture_preserves_frame_boundaries() {
        let mut mono = [0; 2];
        let src = [i32::MIN, 5, 6, 7, i32::MAX, 1, 2, 3, 4];
        assert_eq!(read_interleaved(&src, &mut mono, 4), 2);
        assert_eq!(mono, [i16::MIN, i16::MAX]);
    }

    #[test]
    fn write_stops_at_buffer_end() {
        let mono = [1i16, 2, 3];
        let mut dst = [0i16; 2];
        write_i16_interleaved(&mono, &mut dst, 1);
        assert_eq!(dst, [1, 2]);
    }
}
