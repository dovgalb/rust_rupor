//! Интеграционные тесты аудиоподсистемы через публичный API:
//! кодек за трейт-границей, микшер с джиттер-буфером и ресемплер.
//!
//! Тесты не требуют физических устройств: CPAL не involved, только
//! чистые функции и Opus-кодек в памяти.

use protocol::audio::FRAME_SAMPLES;

use client::apps::audio::codec::{new_decode_codec, new_encode_codec, DECODE_BUFFER_SAMPLES};
use client::apps::audio::mixer::{mix, silence, JitterBuffer, JITTER_BUFFER_FRAMES};
use client::apps::audio::resample::LinearResampler;

/// Round-trip через публичные фабрики за трейт-границей: кадр
/// кодируется декодировщиком в полный кадр той же длительности.
#[test]
fn codec_roundtrip_through_public_api() {
    let mut encoder = new_encode_codec().expect("encoder");
    let mut decoder = new_decode_codec().expect("decoder");

    // Тональный сигнал 440 Hz: полный кадр 20 мс.
    let pcm: Vec<i16> = (0..FRAME_SAMPLES)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            (3_000.0 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as i16
        })
        .collect();

    let packet = encoder.encode(&pcm).expect("encode");
    assert!(
        packet.len() <= protocol::audio::MAX_AUDIO_FRAME_BYTES - protocol::frame::HEADER_LEN,
        "пакет больше контракта payload: {}",
        packet.len()
    );

    let mut out = vec![0i16; DECODE_BUFFER_SAMPLES];
    let samples = decoder.decode(&packet, &mut out).expect("decode");
    assert_eq!(samples, FRAME_SAMPLES);
}

/// Микшер и джиттер-буфер: потоки участников смешиваются после
/// накопления задержки; тишина не искажает сумму.
#[test]
fn mixer_combines_peer_streams_with_jitter_delay() {
    let mut buffer_a = JitterBuffer::new();
    let mut buffer_b = JitterBuffer::new();

    // До накопления JITTER_BUFFER_FRAMES кадров воспроизведения нет.
    buffer_a.push(vec![100i16; FRAME_SAMPLES]);
    buffer_b.push(vec![50i16; FRAME_SAMPLES]);
    assert!(buffer_a.pop_playout().is_none());
    assert!(buffer_b.pop_playout().is_none());

    for _ in 0..JITTER_BUFFER_FRAMES - 1 {
        buffer_a.push(vec![100i16; FRAME_SAMPLES]);
        buffer_b.push(vec![50i16; FRAME_SAMPLES]);
    }
    let frame_a = buffer_a.pop_playout().expect("поток A");
    let frame_b = buffer_b.pop_playout().expect("поток B");
    let mixed = mix(&[&frame_a, &frame_b]);
    assert!(mixed.iter().all(|&s| s == 150));

    // Тишина поверх сигнала не меняет сумму.
    let mixed_with_silence = mix(&[&frame_a, &silence()]);
    assert_eq!(mixed_with_silence, frame_a);
}

/// Ресемплер через публичный API: понижение в два раза выбирает
/// каждый второй сэмпл рампы (детерминированный контракт).
#[test]
fn resampler_downsamples_by_two() {
    let mut resampler = LinearResampler::new(48_000, 24_000);
    let input: Vec<i16> = (0..480i16).collect();
    let mut output = Vec::new();
    resampler.process(&input, &mut output);
    assert_eq!(output, (0..480i16).step_by(2).collect::<Vec<_>>());
}
