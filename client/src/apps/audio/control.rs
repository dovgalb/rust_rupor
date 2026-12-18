//! Управление аудиосессией и сервис аудиоустройств.
//!
//! Сетевой поток не зависит от CPAL: он запускает, останавливает и
//! нацеливает события через [`AudioController`]. Тесты подменяют
//! реализацию и проверяют сценарии «вход в комнату — аудио запущено
//! один раз, выход/обрыв/logout — аудио остановлено» без аудиозахватов.
//!
//! Этап 09: выбор и смена аудиоустройств. [`CpalAudioController`]
//! реализует оба интерфейса: [`AudioController`] — для сетевого потока,
//! [`AudioService`] — для UI (экран настроек, этап 10). Смена устройств
//! во время звонка перестраивает потоки без выхода из комнаты и без
//! переподключения WebSocket: старые потоки останавливаются до открытия
//! новых, mute и звонок сохраняются; при сбое восстанавливаются
//! прежние рабочие устройства.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::backend::AudioBackend;
use super::devices::{resolve_choice, ActiveDevices, DeviceEntry, DeviceInfo, DeviceSelection};
use super::levels::AudioRuntime;
use super::streams::{
    open_mic_preview, open_speaker_preview, AudioError, AudioEvent, AudioSession, MicPreview,
    SessionParams, SpeakerPreview,
};

/// Управление аудиосессией комнаты (интерфейс сетевого потока).
pub trait AudioController: Send + Sync {
    /// Запустить аудиосессию при входе в комнату. Вызывается один раз
    /// на вход: вызывающая сторона сначала проверяет [`is_running`](Self::is_running).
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

/// Сервис аудио для UI (экран настроек, этап 10): списки устройств,
/// выбор, уровни, локальные проверки. Сетевой поток работает только
/// с [`AudioController`] и о устройствах не знает.
pub trait AudioService: Send + Sync {
    /// Список устройств ввода (микрофоны).
    fn input_devices(&self) -> Result<Vec<DeviceInfo>, AudioError>;

    /// Список устройств вывода (динамики).
    fn output_devices(&self) -> Result<Vec<DeviceInfo>, AudioError>;

    /// Запрошенный выбор устройств (для следующего запуска).
    fn selection(&self) -> DeviceSelection;

    /// Фактически активные устройства сессии (`None` — сессии нет
    /// либо направление отсутствует).
    fn active_devices(&self) -> ActiveDevices;

    /// Применить выбор. Во время звонка — перестроить потоки без выхода
    /// из комнаты (mute и звонок сохраняются); вне звонка — сохранить
    /// для следующего запуска. При ошибке сохраняются прежние выбор и
    /// устройства; если ни новый, ни прежний выбор не открылся — сессия
    /// полностью остановлена.
    fn apply_selection(&self, selection: DeviceSelection) -> Result<(), AudioError>;

    /// Пиковый уровень микрофона (0..32768): индикатор UI.
    fn input_level(&self) -> u32;

    /// Усиление входа, процентов (100 — без изменения).
    fn input_gain(&self) -> u32;

    fn set_input_gain(&self, percent: u32);

    /// Усиление выхода, процентов.
    fn output_gain(&self) -> u32;

    fn set_output_gain(&self, percent: u32);

    /// Идёт ли локальная проверка динамиков (тестовый сигнал).
    fn speaker_test(&self) -> bool;

    /// Локальная проверка динамиков: тон идёт только в вывод, в сеть
    /// не кодируется и mute не снимает.
    fn set_speaker_test(&self, on: bool) -> Result<(), AudioError>;

    /// Идёт ли проверка микрофона вне звонка.
    fn mic_preview_active(&self) -> bool;

    /// Запустить проверку микрофона. Второй захват поверх активного
    /// потока запрещён: во время звонка уровень уже приходит из сессии.
    fn start_mic_preview(&self) -> Result<(), AudioError>;

    fn stop_mic_preview(&self);

    /// Выбранный микрофон потерян: передача остановлена, нужен явный
    /// выбор устройства перед возобновлением.
    fn is_capture_lost(&self) -> bool;

    /// Устройство вывода потеряно: воспроизведение остановлено.
    fn is_output_lost(&self) -> bool;
}

/// Живая аудиосессия: потоки, канал событий миксера и флаг mute.
struct RunningAudio {
    /// Деструктор останавливает потоки и ожидает завершения рабочих
    /// нитей. При перестройке сессия извлекается и освобождается до
    /// открытия новых потоков.
    #[allow(dead_code)]
    session: AudioSession,
    user_id: u64,
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    events_tx: std::sync::mpsc::Sender<AudioEvent>,
    mute: Arc<AtomicBool>,
}

/// Реальная реализация поверх CPAL (аппаратный слой — за [`AudioBackend`],
/// тесты подменяют его). Блокировки короткие, через `.await` не
/// удерживаются.
///
/// Порядок блокировок (без циклов): `running` → `requested` → `active`;
/// `preview` берётся под `running` (проверка «звонок не идёт») и до
/// `requested`.
pub struct CpalAudioController {
    /// Аппаратный слой: тесты подменяют фейковым адаптером.
    backend: Arc<dyn AudioBackend>,
    /// Разделяемое состояние звуковой подсистемы (уровни, усиление, флаги).
    runtime: Arc<AudioRuntime>,
    /// Запрошенный выбор устройств.
    requested: Mutex<DeviceSelection>,
    /// Фактически активные устройства.
    active: Mutex<ActiveDevices>,
    running: Mutex<Option<RunningAudio>>,
    /// Проверка микрофона вне звонка.
    preview: Mutex<Option<MicPreview>>,
    speaker_preview: Mutex<Option<SpeakerPreview>>,
}

impl CpalAudioController {
    pub fn new(backend: Arc<dyn AudioBackend>) -> Self {
        Self {
            backend,
            runtime: Arc::new(AudioRuntime::new()),
            requested: Mutex::new(DeviceSelection::default()),
            active: Mutex::new(ActiveDevices::none()),
            running: Mutex::new(None),
            preview: Mutex::new(None),
            speaker_preview: Mutex::new(None),
        }
    }

    /// Вызывается под блокировкой running до смены устройств или начала звонка.
    fn stop_previews(&self) {
        self.stop_mic_preview();
        self.speaker_preview.lock().expect("audio lock").take();
        self.runtime.set_test_tone(false);
    }

    /// Отправить событие миксеру, если сессия жива.
    fn send_event(&self, event: AudioEvent) {
        if let Ok(guard) = self.running.lock() {
            if let Some(audio) = guard.as_ref() {
                let _ = audio.events_tx.send(event);
            }
        }
    }

    /// Открыть сессию на заданном выборе: новый канал событий (прежний
    /// вычитан остановленной сессией) и сама сессия.
    fn build_session(
        &self,
        user_id: u64,
        frames_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        selection: &DeviceSelection,
    ) -> Result<(AudioSession, std::sync::mpsc::Sender<AudioEvent>), AudioError> {
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        let session = AudioSession::new(SessionParams {
            user_id,
            frames_tx: frames_tx.clone(),
            events_rx,
            selection,
            backend: self.backend.as_ref(),
            runtime: self.runtime.clone(),
        })?;
        Ok((session, events_tx))
    }

    /// Проверить выбор по текущим спискам устройств (без блокировок):
    /// исчезнувшее конкретное устройство — ошибка; отсутствие входа
    /// допустимо (слушаем без микрофона); выход обязателен.
    fn validate_selection(&self, selection: &DeviceSelection) -> Result<(), AudioError> {
        let inputs = self.backend.input_devices()?;
        let outputs = self.backend.output_devices()?;
        resolve_choice(&inputs, &selection.input)?;
        resolve_choice(&outputs, &selection.output)?.ok_or(AudioError::NoOutputDevice)?;
        Ok(())
    }

    /// Установить собранную сессию как живую с сохранённым mute.
    fn install(
        &self,
        guard: &mut Option<RunningAudio>,
        session: AudioSession,
        events_tx: std::sync::mpsc::Sender<AudioEvent>,
        user_id: u64,
        frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        mute_value: bool,
    ) {
        let mute = session.mute_flag();
        mute.store(mute_value, Ordering::Relaxed);
        let active = session.active_devices();
        *guard = Some(RunningAudio {
            session,
            user_id,
            frames_tx,
            events_tx,
            mute,
        });
        *self.active.lock().expect("audio lock") = active;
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
        // Освободить микрофон проверки до согласования устройств звонка.
        self.stop_previews();
        // Сессия начинается с чистых флагов: потеря устройств и локальная
        // проверка прошлого жизненного цикла не переносятся.
        self.runtime.reset_call_state();
        let selection = self.requested.lock().expect("audio lock").clone();
        let (session, events_tx) = self.build_session(user_id, &frames_tx, &selection)?;
        self.install(&mut guard, session, events_tx, user_id, frames_tx, false);
        Ok(())
    }

    fn reset(&self) {
        self.send_event(AudioEvent::Reset);
    }

    fn stop(&self) {
        // Деструктор сессии останавливает потоки и рабочие нити.
        let mut running = self.running.lock().expect("audio lock");
        drop(running.take());
        self.stop_previews();
        self.runtime.reset_call_state();
        *self.active.lock().expect("audio lock") = ActiveDevices::none();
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

impl AudioService for CpalAudioController {
    fn input_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
        Ok(self
            .backend
            .input_devices()?
            .iter()
            .map(DeviceEntry::info)
            .collect())
    }

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
        Ok(self
            .backend
            .output_devices()?
            .iter()
            .map(DeviceEntry::info)
            .collect())
    }

    fn selection(&self) -> DeviceSelection {
        self.requested.lock().expect("audio lock").clone()
    }

    fn active_devices(&self) -> ActiveDevices {
        self.active.lock().expect("audio lock").clone()
    }

    fn apply_selection(&self, selection: DeviceSelection) -> Result<(), AudioError> {
        // Выбор проверяется по спискам устройств: исчезнувшее устройство —
        // понятная ошибка, прежний выбор не меняется.
        self.validate_selection(&selection)?;
        let mut guard = self.running.lock().expect("audio lock");
        if guard.is_none() {
            // Проверки привязаны к прежним устройствам.
            self.stop_previews();
            // Звонок не идёт: выбор сохраняется для следующего запуска.
            *self.requested.lock().expect("audio lock") = selection;
            return Ok(());
        }

        // Перестройка во время звонка. Старые потоки останавливаются
        // первыми: второго захвата поверх активного потока нет.
        let old = guard.take().expect("проверено выше");
        let mute_value = old.mute.load(Ordering::Relaxed);
        let old_selection = self.requested.lock().expect("audio lock").clone();
        let RunningAudio {
            session: old_session,
            user_id,
            frames_tx,
            events_tx: _,
            mute: _,
        } = old;
        // Деструктор освобождает потоки и нити старой сессии.
        drop(old_session);
        // Флаги потерянных устройств сбрасываются: новая сессия
        // начинается с чистых. Усиления и тон — настройки пользователя.
        self.runtime.reset_lost();

        match self.build_session(user_id, &frames_tx, &selection) {
            Ok((session, events_tx)) => {
                // Mute сохраняется при перестройке.
                self.install(
                    &mut guard, session, events_tx, user_id, frames_tx, mute_value,
                );
                *self.requested.lock().expect("audio lock") = selection;
                Ok(())
            }
            Err(e) => {
                // Новый выбор не открылся: восстанавливаем прежние
                // рабочие устройства, если они доступны.
                eprintln!("[audio] ошибка смены устройств: {e}, восстанавливаем предыдущий выбор");
                match self.build_session(user_id, &frames_tx, &old_selection) {
                    Ok((session, events_tx)) => {
                        self.install(
                            &mut guard, session, events_tx, user_id, frames_tx, mute_value,
                        );
                        // Запрошенный выбор остаётся прежним.
                        Err(e)
                    }
                    Err(restore_error) => {
                        // Ни новый, ни прежний выбор не открылся: сессия
                        // полностью остановлена, ресурсы освобождены.
                        eprintln!("восстановить прежние устройства не удалось: {restore_error}");
                        *self.active.lock().expect("audio lock") = ActiveDevices::none();
                        Err(e)
                    }
                }
            }
        }
    }

    fn input_level(&self) -> u32 {
        self.runtime.input_level()
    }

    fn input_gain(&self) -> u32 {
        self.runtime.input_gain()
    }

    fn set_input_gain(&self, percent: u32) {
        self.runtime.set_input_gain(percent);
    }

    fn output_gain(&self) -> u32 {
        self.runtime.output_gain()
    }

    fn set_output_gain(&self, percent: u32) {
        self.runtime.set_output_gain(percent);
    }

    fn speaker_test(&self) -> bool {
        let mut preview = self.speaker_preview.lock().expect("audio lock");
        if preview.as_mut().is_some_and(SpeakerPreview::failed) {
            preview.take();
            self.runtime.set_test_tone(false);
        }
        self.runtime.test_tone()
    }

    fn set_speaker_test(&self, on: bool) -> Result<(), AudioError> {
        let running = self.running.lock().expect("audio lock");
        let mut preview = self.speaker_preview.lock().expect("audio lock");
        if !on {
            preview.take();
        } else if running.is_none() && preview.is_none() {
            let selection = self.requested.lock().expect("audio lock").clone();
            *preview = Some(open_speaker_preview(
                self.backend.as_ref(),
                &selection,
                self.runtime.clone(),
            )?);
        }
        self.runtime.set_test_tone(on);
        Ok(())
    }

    fn mic_preview_active(&self) -> bool {
        let mut preview = self.preview.lock().expect("audio lock");
        if preview.as_ref().is_some_and(MicPreview::finished) {
            preview.take();
        }
        preview.is_some()
    }

    fn start_mic_preview(&self) -> Result<(), AudioError> {
        // Захват держим под блокировкой `running`: звонок не может
        // стартовать посреди открытия проверки.
        let running = self.running.lock().expect("audio lock");
        if running.is_some() {
            // Второй захват поверх активного потока запрещён: во время
            // звонка уровень уже приходит из энкодера сессии.
            return Err(AudioError::CaptureBusy);
        }
        let mut preview = self.preview.lock().expect("audio lock");
        if preview.as_ref().is_some_and(|stream| !stream.finished()) {
            return Ok(()); // проверка уже идёт: идемпотентно
        }
        preview.take();
        let selection = self.requested.lock().expect("audio lock").clone();
        self.runtime.set_input_level(0);
        *preview = Some(open_mic_preview(
            self.backend.as_ref(),
            &selection,
            self.runtime.clone(),
        )?);
        Ok(())
    }

    fn stop_mic_preview(&self) {
        let taken = self.preview.lock().expect("audio lock").take();
        drop(taken);
        self.runtime.set_input_level(0);
    }

    fn is_capture_lost(&self) -> bool {
        self.runtime.capture_lost()
    }

    fn is_output_lost(&self) -> bool {
        self.runtime.output_lost()
    }
}

/// Нулевой сервис для контекстов без аудиоподсистемы: тесты интерфейса
/// (сборка UI без устройств), отладка. Списки пусты, выбор не меняется,
/// уровни нулевые. Боевая сборка использует [`CpalAudioController`].
pub struct NullAudioService;

impl AudioService for NullAudioService {
    fn input_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
        Ok(Vec::new())
    }

    fn output_devices(&self) -> Result<Vec<DeviceInfo>, AudioError> {
        Ok(Vec::new())
    }

    fn selection(&self) -> DeviceSelection {
        DeviceSelection::default()
    }

    fn active_devices(&self) -> ActiveDevices {
        ActiveDevices::none()
    }

    fn apply_selection(&self, _selection: DeviceSelection) -> Result<(), AudioError> {
        Ok(())
    }

    fn input_level(&self) -> u32 {
        0
    }

    fn input_gain(&self) -> u32 {
        super::levels::GAIN_DEFAULT_PERCENT
    }

    fn set_input_gain(&self, _percent: u32) {}

    fn output_gain(&self) -> u32 {
        super::levels::GAIN_DEFAULT_PERCENT
    }

    fn set_output_gain(&self, _percent: u32) {}

    fn speaker_test(&self) -> bool {
        false
    }

    fn set_speaker_test(&self, _on: bool) -> Result<(), AudioError> {
        Ok(())
    }

    fn mic_preview_active(&self) -> bool {
        false
    }

    fn start_mic_preview(&self) -> Result<(), AudioError> {
        Ok(())
    }

    fn stop_mic_preview(&self) {}

    fn is_capture_lost(&self) -> bool {
        false
    }

    fn is_output_lost(&self) -> bool {
        false
    }
}
