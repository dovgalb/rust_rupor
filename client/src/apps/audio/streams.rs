//! Аудиопотоки одной сессии комнаты: захват микрофона, кодирование,
//! пересылка закодированных кадров и воспроизведение микса.
//!
//! Правила из ТЗ:
//! * в колбэках cpal нельзя блокироваться, логировать и аллоцировать —
//!   колбэки только копируют сэмплы в кольцевые буферы rtrb;
//! * захват: буфер железа → rtrb-кольцо i16 → поток-энкодер (кадры 20 мс);
//! * приём: кадры → поток-миксер (декодирование на пире, джиттер-буфер
//!   60 мс, суммирование с насыщением) → rtrb-кольцо → колбэк playback.
//!
//! Частота железа согласуется с аудиоконтрактом: если устройство держит
//! контрактные 48 kHz — берём их, иначе берём дефолтный формат устройства
//! (например, BT-гарнитура в режиме Hands-Free живёт на 16/24 kHz) и
//! ресемплим между железом и контрактом. Каналы всегда mono, формат
//! сэмплов мостят хосты Windows/macOS.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use protocol::audio::FRAME_SAMPLES;
use protocol::frame;

use super::codec::{self, AudioCodec, CodecError};
use super::mixer::{mix, JitterBuffer};
use super::resample::LinearResampler;

/// Ёмкость кольцевых буферов в сэмплах (1 секунда при 48 kHz). Кольца
/// хранят сэмплы частоты железа: при более низкой частоте буфер
/// пропорционально длиннее, при более высокой — короче.
const RING_SAMPLES: usize = 48_000;

/// Максимум сэмплов, обрабатываемых за один проход колбэка cpal.
/// Стек: 4800 * 2 байта на буфер — безопасно для аудио-потока.
const MAX_CALLBACK_SAMPLES: usize = 4_800;

/// Интервал опроса пустого кольца энкодером (кольцо rtrb не блокирующее).
const ENCODER_POLL: Duration = Duration::from_millis(1);

/// Тик миксера: один кадр (20 мс) за итерацию.
const MIXER_TICK: Duration = Duration::from_millis(20);

/// Интервал «говорит» для подсветки в UI.
pub const SPEAKING_WINDOW_MS: u128 = 1_000;

/// Ошибка инициализации аудио.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("нет устройства ввода (микрофона)")]
    NoInputDevice,
    #[error("нет устройства вывода (динамиков)")]
    NoOutputDevice,
    #[error("аудиопоток: {0}")]
    Cpal(#[from] cpal::Error),
    #[error("кодек: {0}")]
    Codec(#[from] CodecError),
}

/// Событие из сетевого потока в миксер.
pub enum AudioEvent {
    /// Закодированный кадр пиров (Opus payload без заголовка).
    Frame { user_id: u64, packet: Vec<u8> },
    /// Участник покинул комнату: выбросить его декодер и джиттер-буфер.
    PeerLeft { user_id: u64 },
    /// Смена комнаты: сбросить все слоты участников.
    Reset,
}

/// Аудиосессия комнаты. Создаётся при входе в комнату, уничтожается
/// при выходе/обрыве. Держит потоки cpal живыми, пока существует.
pub struct AudioSession {
    // Потоки cpal хранятся только чтобы жить вместе с сессией:
    // их деструктор останавливает захват/воспроизведение.
    #[allow(dead_code)]
    input_stream: cpal::Stream,
    #[allow(dead_code)]
    output_stream: cpal::Stream,
    encoder_handle: Option<JoinHandle<()>>,
    mixer_handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    mute: Arc<AtomicBool>,
}

impl AudioSession {
    /// Запустить аудио: `user_id` — для заголовка исходящих кадров,
    /// `frames_tx` — закодированные кадры в сетевой поток,
    /// `events_rx` — события пиров от сетевого потока.
    pub fn new(
        user_id: u64,
        frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        events_rx: std::sync::mpsc::Receiver<AudioEvent>,
    ) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let input_device = host
            .default_input_device()
            .ok_or(AudioError::NoInputDevice)?;
        let output_device = host
            .default_output_device()
            .ok_or(AudioError::NoOutputDevice)?;

        // Частота железа согласуется с контрактом: 48 kHz, если устройство
        // их держит, иначе дефолтный формат устройства. Отличие от
        // контракта сглаживает ресемплер на путях захвата и
        // воспроизведения.
        let input_rate = input_hardware_rate(&input_device)?;
        let output_rate = output_hardware_rate(&output_device)?;

        let stop = Arc::new(AtomicBool::new(false));
        let mute = Arc::new(AtomicBool::new(false));
        // Ошибки потоков cpal: колбэк только ставит флаг через try_lock
        // (без блокировок и логов в колбэке), печатает рабочий поток.
        let stream_error = Arc::new(Mutex::new(None::<String>));

        // --- захват: колбэк → rtrb → энкодер ---
        let (mut capture_prod, capture_cons) = rtrb::RingBuffer::<i16>::new(RING_SAMPLES);
        let input_stream = input_device.build_input_stream(
            stream_config(input_rate),
            {
                move |data: &[i16], _| {
                    // Колбэк: без аллокаций/логов/блокировок. Кольцо
                    // переполнено — кадр отбрасывается (детерминированно).
                    for chunk in data.chunks(MAX_CALLBACK_SAMPLES) {
                        let _ = capture_prod.push_entire_slice(chunk);
                    }
                }
            },
            {
                let stream_error = stream_error.clone();
                move |e: cpal::Error| {
                    if let Ok(mut slot) = stream_error.try_lock() {
                        if slot.is_none() {
                            *slot = Some(format!("микрофон: {e}"));
                        }
                    }
                }
            },
            None,
        )?;

        let encoder_handle = {
            let stop = stop.clone();
            let mute = mute.clone();
            let stream_error = stream_error.clone();
            thread::Builder::new()
                .name("rupor-encode".into())
                .spawn(move || {
                    encoder_loop(
                        stop,
                        mute,
                        stream_error,
                        user_id,
                        capture_cons,
                        input_rate,
                        frames_tx,
                    );
                })
                .expect("spawn encode thread")
        };

        // --- воспроизведение: миксер → rtrb → колбэк ---
        let (playback_prod, mut playback_cons) = rtrb::RingBuffer::<i16>::new(RING_SAMPLES);
        let output_stream = output_device.build_output_stream(
            stream_config(output_rate),
            {
                move |data: &mut [f32], _| {
                    // Колбэк: без аллокаций/логов/блокировок. Недозапол-
                    // нение кольца — тишина (естественный андерабан).
                    for chunk in data.chunks_mut(MAX_CALLBACK_SAMPLES) {
                        let mut buf = [0i16; MAX_CALLBACK_SAMPLES];
                        let (filled, _) = playback_cons.pop_partial_slice(&mut buf[..chunk.len()]);
                        for (slot, sample) in chunk.iter_mut().zip(filled.iter()) {
                            *slot = f32::from(*sample) / 32_768.0;
                        }
                        for slot in &mut chunk[filled.len()..] {
                            *slot = 0.0;
                        }
                    }
                }
            },
            {
                let stream_error = stream_error.clone();
                move |e: cpal::Error| {
                    if let Ok(mut slot) = stream_error.try_lock() {
                        if slot.is_none() {
                            *slot = Some(format!("воспроизведение: {e}"));
                        }
                    }
                }
            },
            None,
        )?;

        let mixer_handle = {
            let stop = stop.clone();
            let stream_error = stream_error.clone();
            thread::Builder::new()
                .name("rupor-mix".into())
                .spawn(move || {
                    mixer_loop(stop, stream_error, events_rx, output_rate, playback_prod)
                })
                .expect("spawn mixer thread")
        };

        input_stream.play()?;
        output_stream.play()?;

        Ok(Self {
            input_stream,
            output_stream,
            encoder_handle: Some(encoder_handle),
            mixer_handle: Some(mixer_handle),
            stop,
            mute,
        })
    }

    /// Флаг mute: сетевой поток выставляет, энкодер читает.
    pub fn mute_flag(&self) -> Arc<AtomicBool> {
        self.mute.clone()
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.encoder_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.mixer_handle.take() {
            let _ = handle.join();
        }
        // Потоки cpal останавливаются деструктором стрима.
    }
}

/// Печать ошибки потока cpal (если была). Вызывается из рабочих
/// потоков, не из колбэка: колбэк только ставит флаг.
fn report_stream_error(stream_error: &Mutex<Option<String>>) {
    if let Ok(mut slot) = stream_error.try_lock() {
        if let Some(text) = slot.take() {
            eprintln!("ошибка аудиопотока: {text}");
        }
    }
}

/// Частота железа для потока захвата: контрактные 48 kHz, если устройство
/// их поддерживает, иначе дефолтный формат устройства.
fn input_hardware_rate(device: &cpal::Device) -> Result<u32, AudioError> {
    let default_rate = device.default_input_config()?.sample_rate();
    let ranges: Vec<(u32, u32)> = device
        .supported_input_configs()?
        .map(|config| (config.min_sample_rate(), config.max_sample_rate()))
        .collect();
    Ok(pick_rate(
        &ranges,
        default_rate,
        protocol::audio::SAMPLE_RATE_HZ,
    ))
}

/// Частота железа для потока воспроизведения (см. `input_hardware_rate`).
fn output_hardware_rate(device: &cpal::Device) -> Result<u32, AudioError> {
    let default_rate = device.default_output_config()?.sample_rate();
    let ranges: Vec<(u32, u32)> = device
        .supported_output_configs()?
        .map(|config| (config.min_sample_rate(), config.max_sample_rate()))
        .collect();
    Ok(pick_rate(
        &ranges,
        default_rate,
        protocol::audio::SAMPLE_RATE_HZ,
    ))
}

/// Выбор частоты: контрактная, если попадает в поддерживаемые диапазоны
/// устройства, иначе дефолтный формат (заведомо рабочий на устройстве).
fn pick_rate(ranges: &[(u32, u32)], default_rate: u32, contract_rate: u32) -> u32 {
    if ranges
        .iter()
        .any(|(min, max)| *min <= contract_rate && contract_rate <= *max)
    {
        contract_rate
    } else {
        default_rate
    }
}

/// Конфиг потока железа: mono, заданная частота, буфер по умолчанию.
fn stream_config(sample_rate: u32) -> cpal::StreamConfig {
    cpal::StreamConfig {
        channels: 1,
        sample_rate,
        buffer_size: cpal::BufferSize::Default,
    }
}

/// Поток-энкодер: кадры 20 мс из кольца → Opus → заголовок → сеть.
///
/// Кольцо хранит сэмплы частоты железа; если она отличается от контрактной
/// (48 kHz), сэмплы ресемплируются перед кодированием.
fn encoder_loop(
    stop: Arc<AtomicBool>,
    mute: Arc<AtomicBool>,
    stream_error: Arc<Mutex<Option<String>>>,
    user_id: u64,
    mut capture_cons: rtrb::Consumer<i16>,
    input_rate: u32,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    let mut codec = match codec::new_encode_codec() {
        Ok(codec) => codec,
        Err(e) => {
            eprintln!("кодировщик не запущен: {e}");
            return;
        }
    };
    let contract_rate = protocol::audio::SAMPLE_RATE_HZ;
    let resample = input_rate != contract_rate;
    let mut resampler = LinearResampler::new(input_rate, contract_rate);
    let mut hardware = [0i16; FRAME_SAMPLES];
    // Накопитель контрактной частоты: кадр кодируется только целиком.
    let mut pcm: Vec<i16> = Vec::with_capacity(FRAME_SAMPLES * 2);
    let mut seq: u32 = 0;

    'outer: while !stop.load(Ordering::Relaxed) {
        report_stream_error(&stream_error);
        let (filled, _) = capture_cons.pop_partial_slice(&mut hardware);
        if filled.is_empty() {
            thread::sleep(ENCODER_POLL);
            continue;
        }
        if resample {
            resampler.process(filled, &mut pcm);
        } else {
            pcm.extend_from_slice(filled);
        }
        while pcm.len() >= FRAME_SAMPLES {
            if mute.load(Ordering::Relaxed) {
                // Mute: кадр вычитан из накопителя, но не кодируется.
                pcm.drain(..FRAME_SAMPLES);
                continue;
            }
            match codec.encode(&pcm[..FRAME_SAMPLES]) {
                Ok(payload) => {
                    let mut frame = frame::build_header(user_id, seq).to_vec();
                    frame.extend_from_slice(&payload);
                    if frames_tx.send(frame).is_err() {
                        break 'outer; // сетевой поток завершён
                    }
                }
                Err(e) => eprintln!("opus encode: {e}"),
            }
            seq = seq.wrapping_add(1);
            pcm.drain(..FRAME_SAMPLES);
        }
    }
}

/// Слот участника: свой декодер и джиттер-буфер.
struct PeerSlot {
    decoder: Box<dyn AudioCodec>,
    jitter: JitterBuffer,
}

/// Поток-миксер: тик 20 мс — вычит события пиров, декодирует кадры,
/// смешивает и кладёт микс в кольцо воспроизведения. Микс всегда в
/// контрактной частоте (48 kHz); если железо играет на другой частоте,
/// микс ресемплится перед записью в кольцо.
fn mixer_loop(
    stop: Arc<AtomicBool>,
    stream_error: Arc<Mutex<Option<String>>>,
    events_rx: std::sync::mpsc::Receiver<AudioEvent>,
    output_rate: u32,
    mut playback_prod: rtrb::Producer<i16>,
) {
    let contract_rate = protocol::audio::SAMPLE_RATE_HZ;
    let resample = output_rate != contract_rate;
    let mut resampler = LinearResampler::new(contract_rate, output_rate);
    let mut resampled: Vec<i16> = Vec::with_capacity(FRAME_SAMPLES);
    let mut slots: HashMap<u64, PeerSlot> = HashMap::new();
    let mut decode_buf = vec![0i16; codec::DECODE_BUFFER_SAMPLES];

    while !stop.load(Ordering::Relaxed) {
        report_stream_error(&stream_error);
        // 1. События сети (неблокирующий вычит).
        while let Ok(event) = events_rx.try_recv() {
            match event {
                AudioEvent::Frame { user_id, packet } => {
                    // Слот участника создаётся по первому кадру; если
                    // декодировщик не запустился, поток завершается.
                    let slot = match slots.entry(user_id) {
                        std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                        std::collections::hash_map::Entry::Vacant(vacant) => {
                            match codec::new_decode_codec() {
                                Ok(decoder) => vacant.insert(PeerSlot {
                                    decoder,
                                    jitter: JitterBuffer::new(),
                                }),
                                Err(e) => {
                                    eprintln!("декодировщик не запущен: {e}");
                                    return;
                                }
                            }
                        }
                    };
                    match slot.decoder.decode(&packet, &mut decode_buf) {
                        Ok(samples) if samples == FRAME_SAMPLES => {
                            slot.jitter.push(decode_buf[..samples].to_vec());
                        }
                        // Пакет другого размера или битый — пропускаем
                        // (payload не логируется по ТЗ).
                        Ok(_) | Err(_) => {}
                    }
                }
                AudioEvent::PeerLeft { user_id } => {
                    slots.remove(&user_id);
                }
                AudioEvent::Reset => {
                    slots.clear();
                }
            }
        }

        // 2. Тик: по одному кадру на участника, суммирование с насыщением.
        let mut frames: Vec<Vec<i16>> = Vec::new();
        for slot in slots.values_mut() {
            if let Some(frame) = slot.jitter.pop_playout() {
                frames.push(frame);
            }
        }
        if !frames.is_empty() {
            let refs: Vec<&[i16]> = frames.iter().map(|f| f.as_slice()).collect();
            let mixed = mix(&refs);
            let sample: &[i16] = if resample {
                resampled.clear();
                resampler.process(&mixed, &mut resampled);
                &resampled
            } else {
                &mixed
            };
            // Кольцо переполнено (отставание воспроизведения) — кадр
            // отбрасывается целиком.
            if !sample.is_empty() {
                let _ = playback_prod.push_entire_slice(sample);
            }
        }

        thread::sleep(MIXER_TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::pick_rate;

    /// Контрактная частота предпочитается, если устройство её держит.
    #[test]
    fn contract_rate_wins_when_supported() {
        let ranges = [(8_000u32, 8_000), (44_100, 48_000)];
        assert_eq!(pick_rate(&ranges, 44_100, 48_000), 48_000);
    }

    /// Без контрактной частоты берётся дефолтный формат устройства
    /// (сценарий BT-гарнитуры в режиме Hands-Free).
    #[test]
    fn default_rate_when_contract_unsupported() {
        let ranges = [(8_000u32, 8_000), (16_000, 16_000), (24_000, 24_000)];
        assert_eq!(pick_rate(&ranges, 24_000, 48_000), 24_000);
    }

    /// Пустой список диапазонов — остаётся только дефолтный формат.
    #[test]
    fn default_rate_when_no_ranges() {
        assert_eq!(pick_rate(&[], 16_000, 48_000), 16_000);
    }
}
