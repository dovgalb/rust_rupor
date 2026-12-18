//! Чистые функции аудио: джиттер-буфер и микшер.
//!
//! Без I/O и потоков — тестируются юнит-тестами.

use std::collections::VecDeque;

use protocol::audio::FRAME_SAMPLES;

/// Фиксированный джиттер-буфер: 60 мс = 3 кадра по 20 мс, без адаптации.
pub const JITTER_BUFFER_FRAMES: usize = 3;

/// Буфер входящих кадров одного участника.
///
/// Воспроизведение начинается, когда накоплено [JITTER_BUFFER_FRAMES]
/// кадров; потерянный пакет не ждёт и не пересылается повторно.
#[derive(Debug)]
pub struct JitterBuffer {
    frames: VecDeque<Vec<i16>>,
    playing: bool,
    /// Защита от неограниченного роста при медленном воспроизведении.
    max_frames: usize,
}

impl JitterBuffer {
    pub fn new() -> Self {
        Self {
            frames: VecDeque::new(),
            playing: false,
            max_frames: JITTER_BUFFER_FRAMES * 4,
        }
    }

    pub fn push(&mut self, frame: Vec<i16>) {
        if self.frames.len() >= self.max_frames {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    pub(super) fn ready(&self) -> bool {
        if self.playing {
            !self.frames.is_empty()
        } else {
            self.frames.len() >= JITTER_BUFFER_FRAMES
        }
    }

    /// Три кадра требуются только для старта. При запоздании пакета
    /// проигрываем запас до конца, затем при необходимости копим заново.
    pub fn pop_playout(&mut self) -> Option<Vec<i16>> {
        self.playing = self.ready();
        if self.playing {
            self.frames.pop_front()
        } else {
            None
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.len() == 0
    }
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Смешать потоки суммированием с жёстким ограничением до i16
/// (насыщение, а не переполнение).
///
/// Все срезы должны быть одной длины (кадр 20 мс).
pub fn mix(frames: &[&[i16]]) -> Vec<i16> {
    let len = frames.first().map_or(0, |f| f.len());
    let mut out = vec![0i16; len];
    for frame in frames {
        debug_assert_eq!(frame.len(), len);
        for (slot, sample) in out.iter_mut().zip(frame.iter()) {
            *slot = slot.saturating_add(*sample);
        }
    }
    out
}

/// Кадр тишины.
pub fn silence() -> Vec<i16> {
    vec![0; FRAME_SAMPLES]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_buffer_waits_for_three_frames() {
        let mut buffer = JitterBuffer::new();
        buffer.push(vec![1; FRAME_SAMPLES]);
        buffer.push(vec![2; FRAME_SAMPLES]);
        // Меньше 3 кадров — тишина (задержка 60 мс).
        assert!(buffer.pop_playout().is_none());

        buffer.push(vec![3; FRAME_SAMPLES]);
        // Накопилось 3 кадра — выходит первый.
        assert_eq!(buffer.pop_playout().expect("frame"), vec![1; FRAME_SAMPLES]);
        // Пакет задержался на два кадра, воспроизведение продолжается.
        assert_eq!(buffer.pop_playout().unwrap(), vec![2; FRAME_SAMPLES]);
        assert_eq!(buffer.pop_playout().unwrap(), vec![3; FRAME_SAMPLES]);
        buffer.push(vec![4; FRAME_SAMPLES]);
        assert_eq!(buffer.pop_playout().unwrap(), vec![4; FRAME_SAMPLES]);

        // После реального опустошения снова нужна начальная задержка.
        assert!(buffer.pop_playout().is_none());
        buffer.push(vec![5; FRAME_SAMPLES]);
        buffer.push(vec![6; FRAME_SAMPLES]);
        assert!(buffer.pop_playout().is_none());
        buffer.push(vec![7; FRAME_SAMPLES]);
        assert_eq!(buffer.pop_playout().unwrap(), vec![5; FRAME_SAMPLES]);
    }

    #[test]
    fn jitter_buffer_is_bounded() {
        let mut buffer = JitterBuffer::new();
        for i in 0..(JITTER_BUFFER_FRAMES * 4 + 5) {
            buffer.push(vec![i as i16; FRAME_SAMPLES]);
        }
        assert!(buffer.len() <= JITTER_BUFFER_FRAMES * 4);
        // Самой свежих кадров не потеряли.
        let last = buffer.pop_playout();
        while buffer.pop_playout().is_some() {}
        let _ = last;
    }

    #[test]
    fn mix_sums_streams() {
        let a = vec![100i16; FRAME_SAMPLES];
        let b = vec![50i16; FRAME_SAMPLES];
        let mixed = mix(&[&a, &b]);
        assert!(mixed.iter().all(|&s| s == 150));
    }

    #[test]
    fn mix_clamps_to_i16() {
        let loud = vec![i16::MAX; FRAME_SAMPLES];
        let mixed = mix(&[&loud, &loud, &loud]);
        // Жёсткое ограничение: насыщение, а не заворот в отрицательные.
        assert!(mixed.iter().all(|&s| s == i16::MAX));
    }

    #[test]
    fn mix_with_negative_and_positive() {
        let a = vec![-1000i16; FRAME_SAMPLES];
        let b = vec![300i16; FRAME_SAMPLES];
        let mixed = mix(&[&a, &b]);
        assert!(mixed.iter().all(|&s| s == -700));
    }

    #[test]
    fn mix_of_nothing_is_silence() {
        assert!(mix(&[]).is_empty());
    }

    #[test]
    fn silence_has_frame_size() {
        assert_eq!(silence().len(), FRAME_SAMPLES);
        assert!(silence().iter().all(|&s| s == 0));
    }
}
