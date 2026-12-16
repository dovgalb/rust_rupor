//! Интерфейс управления аудиосессией комнаты.
//!
//! Сетевой поток не зависит от CPAL: он запускает, останавливает и
//! нацеливает события через этот интерфейс. Тесты подменяют реализацию
//! и проверяют сценарии «вход в комнату — аудио запущено один раз,
//! выход/обрыв/logout — аудио остановлено» без аудиозахватов.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::streams::{AudioError, AudioEvent, AudioSession};

/// Управление аудиосессией комнаты.
pub trait AudioController: Send + Sync {
    /// Запустить аудиосессию при входе в комнату. Вызывается один раз
    /// на вход: вызывающий сторона сначала проверяет [`is_running`](Self::is_running).
    fn start(
        &self,
        user_id: u64,
        frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<(), AudioError>;

    /// Смена комнаты при живом звуке: сбросить слоты участников миксера.
    fn reset(&self);

    /// Остановить аудиосессию: выход из комнаты, обрыв, logout.
    fn stop(&self);

    /// Жива ли аудиосессия.
    fn is_running(&self) -> bool;

    /// Выставить mute: сессия не передаёт кадры с микрофона.
    fn set_muted(&self, muted: bool);

    /// Текущее значение mute (защита гонки «кадр застал переключение»).
    fn is_muted(&self) -> bool;

    /// Кадр пира в миксер: декодировать и смешать.
    fn peer_frame(&self, user_id: u64, packet: Vec<u8>);

    /// Участник покинул комнату: выбросить его декодер и джиттер-буфер.
    fn peer_left(&self, user_id: u64);
}

/// Живая аудиосессия: потоки CPAL, канал событий миксера и флаг mute.
struct RunningAudio {
    /// Деструктор останавливает потоки CPAL и ожидает завершения
    /// рабочих потоков. Поле только хранит сессию живой: не читается.
    #[allow(dead_code)]
    session: AudioSession,
    events_tx: std::sync::mpsc::Sender<AudioEvent>,
    mute: Arc<AtomicBool>,
}

/// Реальная реализация поверх CPAL. Держит сессию пока она жива;
/// блокировки короткие, через `.await` не удерживаются.
pub struct CpalAudioController {
    running: Mutex<Option<RunningAudio>>,
}

impl CpalAudioController {
    pub fn new() -> Self {
        Self {
            running: Mutex::new(None),
        }
    }

    /// Отправить событие миксеру, если сессия жива.
    fn send_event(&self, event: AudioEvent) {
        if let Ok(guard) = self.running.lock() {
            if let Some(audio) = guard.as_ref() {
                let _ = audio.events_tx.send(event);
            }
        }
    }
}

impl Default for CpalAudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioController for CpalAudioController {
    fn start(
        &self,
        user_id: u64,
        frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<(), AudioError> {
        let mut guard = self.running.lock().expect("audio lock");
        // Повторный запуск поверх живого звука не требуется:
        // вызывающая сторона проверяет is_running.
        if guard.is_some() {
            return Ok(());
        }
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        let session = AudioSession::new(user_id, frames_tx, events_rx)?;
        let mute = session.mute_flag();
        *guard = Some(RunningAudio {
            session,
            events_tx,
            mute,
        });
        Ok(())
    }

    fn reset(&self) {
        self.send_event(AudioEvent::Reset);
    }

    fn stop(&self) {
        // Деструктор сессии останавливает потоки CPAL и рабочие потоки.
        let taken = self.running.lock().expect("audio lock").take();
        drop(taken);
    }

    fn is_running(&self) -> bool {
        self.running.lock().expect("audio lock").is_some()
    }

    fn set_muted(&self, muted: bool) {
        if let Ok(guard) = self.running.lock() {
            if let Some(audio) = guard.as_ref() {
                audio.mute.store(muted, Ordering::Relaxed);
            }
        }
    }

    fn is_muted(&self) -> bool {
        self.running
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|audio| audio.mute.load(Ordering::Relaxed))
            })
            .unwrap_or(false)
    }

    fn peer_frame(&self, user_id: u64, packet: Vec<u8>) {
        self.send_event(AudioEvent::Frame { user_id, packet });
    }

    fn peer_left(&self, user_id: u64) {
        self.send_event(AudioEvent::PeerLeft { user_id });
    }
}
