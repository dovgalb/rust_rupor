//! Разбор и сборка заголовка бинарного аудиокадра.
//!
//! Формат кадра, little-endian:
//! `user_id: u64`, `seq: u32`, затем Opus payload.
//! Сервер ретранслирует кадры как есть; проверяющий код использует
//! клиент при приёме.

/// Размер заголовка: u64 + u32.
pub const HEADER_LEN: usize = 8 + 4;

use crate::audio::MAX_AUDIO_FRAME_BYTES;

/// Ошибка разбора кадра.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Кадр короче заголовка.
    TooShort,
    /// Кадр больше допустимого максимума.
    TooLarge,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooShort => write!(f, "audio frame is shorter than header"),
            FrameError::TooLarge => {
                write!(f, "audio frame exceeds {MAX_AUDIO_FRAME_BYTES} bytes")
            }
        }
    }
}

impl std::error::Error for FrameError {}

/// Собрать заголовок кадра (8 байт user_id + 4 байта seq, LE).
pub fn build_header(user_id: u64, seq: u32) -> [u8; HEADER_LEN] {
    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(&user_id.to_le_bytes());
    header[8..].copy_from_slice(&seq.to_le_bytes());
    header
}

/// Разобрать бинарный кадр: проверить размер и достать поля заголовка.
///
/// Чужой или слишком большой кадр отбрасывается вызывающей стороной;
/// здесь проверяются только размер и длина заголовка.
pub fn parse_header(frame: &[u8]) -> Result<(u64, u32, &[u8]), FrameError> {
    if frame.len() > MAX_AUDIO_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    if frame.len() < HEADER_LEN {
        return Err(FrameError::TooShort);
    }
    let user_id = u64::from_le_bytes(frame[..8].try_into().expect("8 bytes"));
    let seq = u32::from_le_bytes(frame[8..HEADER_LEN].try_into().expect("4 bytes"));
    Ok((user_id, seq, &frame[HEADER_LEN..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let header = build_header(0x0102_0304_0506_0708, 42);
        let frame = [header.as_slice(), b"payload"].concat();
        let (user_id, seq, payload) = parse_header(&frame).expect("parse");
        assert_eq!(user_id, 0x0102_0304_0506_0708);
        assert_eq!(seq, 42);
        assert_eq!(payload, b"payload");
    }

    #[test]
    fn little_endian_layout() {
        let header = build_header(1, 2);
        assert_eq!(header[..8], [1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(header[8..], [2, 0, 0, 0]);
    }

    #[test]
    fn too_short_frame_is_rejected() {
        assert_eq!(
            parse_header(&[0u8; HEADER_LEN - 1]),
            Err(FrameError::TooShort)
        );
        assert_eq!(parse_header(&[]), Err(FrameError::TooShort));
    }

    #[test]
    fn too_large_frame_is_rejected() {
        let frame = vec![0u8; MAX_AUDIO_FRAME_BYTES + 1];
        assert_eq!(parse_header(&frame), Err(FrameError::TooLarge));
    }

    #[test]
    fn empty_payload_is_allowed() {
        let header = build_header(7, 0);
        let (user_id, seq, payload) = parse_header(&header).expect("parse");
        assert_eq!(user_id, 7);
        assert_eq!(seq, 0);
        assert!(payload.is_empty());
    }
}
