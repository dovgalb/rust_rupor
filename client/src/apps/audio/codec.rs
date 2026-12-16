//! Граница кодека: транспорт и остальной клиент не зависят от Opus.
//!
//! Реализация — `opus` (libopus). Если линковка libopus недоступна,
//! сборка падает с ошибкой линкера: см. README (brew install opus /
//! vcpkg install opus).

use protocol::audio::{BITRATE_BPS, CHANNELS, FRAME_SAMPLES, SAMPLE_RATE_HZ};

/// Ошибка кодека.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("failed to create opus {what}: {source}")]
    Create {
        what: &'static str,
        source: opus::Error,
    },
    #[error("opus encode failed: {0}")]
    Encode(opus::Error),
    #[error("opus decode failed: {0}")]
    Decode(opus::Error),
    #[error("opus packet too large for buffer")]
    PacketTooLarge,
}

/// Кодировщик/декодировщик аудиокадра.
///
/// `encode`: кадр [i16] mono 48 kHz → пакет.
/// `decode`: пакет → сэмплы [i16] mono (возвращает число сэмплов).
pub trait AudioCodec: Send {
    fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, CodecError>;
    fn decode(&mut self, packet: &[u8], out: &mut [i16]) -> Result<usize, CodecError>;
}

/// Opus-кодировщик: VoIP, mono, 48 kHz, [BITRATE_BPS] бит/с.
pub struct OpusEncodeCodec {
    encoder: opus::Encoder,
}

impl OpusEncodeCodec {
    pub fn new() -> Result<Self, CodecError> {
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE_HZ,
            opus::Channels::Mono,
            opus::Application::Voip,
        )
        .map_err(|source| CodecError::Create {
            what: "encoder",
            source,
        })?;
        // Битрейт из аудиоконтракта (константы в `protocol::audio`).
        encoder
            .set_bitrate(opus::Bitrate::Bits(BITRATE_BPS as i32))
            .map_err(|source| CodecError::Create {
                what: "encoder bitrate",
                source,
            })?;
        Ok(Self { encoder })
    }
}

impl AudioCodec for OpusEncodeCodec {
    fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, CodecError> {
        // Максимум пакета — из аудиоконтракта (заголовок вычитается
        // вызывающей стороной отдельно; здесь — чистый payload).
        let max_payload = protocol::audio::MAX_AUDIO_FRAME_BYTES - protocol::frame::HEADER_LEN;
        let packet = self
            .encoder
            .encode_vec(pcm, max_payload)
            .map_err(CodecError::Encode)?;
        Ok(packet)
    }

    fn decode(&mut self, _packet: &[u8], _out: &mut [i16]) -> Result<usize, CodecError> {
        // Кодировщик не декодирует.
        Err(CodecError::PacketTooLarge)
    }
}

/// Opus-декодировщик: mono, 48 kHz.
pub struct OpusDecodeCodec {
    decoder: opus::Decoder,
}

impl OpusDecodeCodec {
    pub fn new() -> Result<Self, CodecError> {
        let decoder =
            opus::Decoder::new(SAMPLE_RATE_HZ, opus::Channels::Mono).map_err(|source| {
                CodecError::Create {
                    what: "decoder",
                    source,
                }
            })?;
        Ok(Self { decoder })
    }
}

impl AudioCodec for OpusDecodeCodec {
    fn encode(&mut self, _pcm: &[i16]) -> Result<Vec<u8>, CodecError> {
        // Декодировщик не кодирует.
        Err(CodecError::PacketTooLarge)
    }

    fn decode(&mut self, packet: &[u8], out: &mut [i16]) -> Result<usize, CodecError> {
        // fec=false: потерянный пакет не восстанавливается (ТЗ: без ретрансляций).
        let samples = self
            .decoder
            .decode(packet, out, false)
            .map_err(CodecError::Decode)?;
        Ok(samples)
    }
}

/// Создать кодировщик за трейт-границей.
pub fn new_encode_codec() -> Result<Box<dyn AudioCodec>, CodecError> {
    Ok(Box::new(OpusEncodeCodec::new()?))
}

/// Создать декодировщик за трейт-границей.
pub fn new_decode_codec() -> Result<Box<dyn AudioCodec>, CodecError> {
    Ok(Box::new(OpusDecodeCodec::new()?))
}

/// Число сэмплов, достаточное для декодирования любого Opus-пакета
/// (максимум кадра Opus — 120 мс).
pub const DECODE_BUFFER_SAMPLES: usize = 120 * SAMPLE_RATE_HZ as usize / 1000;

/// Проверка контракта: константы согласованы.
pub const fn _assert_audio_contract() {
    const {
        assert!(CHANNELS == 1);
        assert!(FRAME_SAMPLES == 960);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip контракта: кадр тишины кодируется и декодируется
    /// обратно в кадр той же длины.
    #[test]
    fn silence_roundtrip_preserves_frame_length() {
        let mut encoder = OpusEncodeCodec::new().expect("encoder");
        let mut decoder = OpusDecodeCodec::new().expect("decoder");

        let packet = encoder.encode(&vec![0i16; FRAME_SAMPLES]).expect("encode");
        assert!(!packet.is_empty());
        assert!(packet.len() <= protocol::audio::MAX_AUDIO_FRAME_BYTES);

        let mut out = vec![0i16; DECODE_BUFFER_SAMPLES];
        let samples = decoder.decode(&packet, &mut out).expect("decode");
        assert_eq!(samples, FRAME_SAMPLES);
    }

    /// Round-trip тонального сигнала: декодер возвращает полный кадр.
    #[test]
    fn tone_roundtrip_decodes_full_frame() {
        let mut encoder = OpusEncodeCodec::new().expect("encoder");
        let mut decoder = OpusDecodeCodec::new().expect("decoder");

        let pcm: Vec<i16> = (0..FRAME_SAMPLES)
            .map(|i| {
                let t = i as f64 / SAMPLE_RATE_HZ as f64;
                (3_000.0 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as i16
            })
            .collect();

        let packet = encoder.encode(&pcm).expect("encode");
        let mut out = vec![0i16; DECODE_BUFFER_SAMPLES];
        let samples = decoder.decode(&packet, &mut out).expect("decode");
        assert_eq!(samples, FRAME_SAMPLES);
    }

    /// Битый пакет не роняет декодер: ошибка или пустой результат.
    #[test]
    fn garbage_packet_does_not_panic() {
        let mut decoder = OpusDecodeCodec::new().expect("decoder");
        let mut out = vec![0i16; DECODE_BUFFER_SAMPLES];
        let _ = decoder.decode(&[0xFF; 20], &mut out);
    }
}
