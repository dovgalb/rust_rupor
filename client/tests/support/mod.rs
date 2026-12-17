//! Тестовая инфраструктура клиента: подменяемые транспорт, управление
//! звуком и часы, а также оболочка-хелп для сценарных тестов.
//!
//! Сетевой цикл запускается через [`ClientContainer::with_dependencies`] —
//! ту же сборку, что и боевой, но без живого WebSocket и физических
//! устройств.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use protocol::{ClientMessage, ServerMessage};

use client::apps::audio::{AudioController, AudioError, AudioService, NullAudioService};
use client::apps::auth::models::SavedCredentials;
use client::apps::auth::repositories::MemoryCredentialsRepository;
use client::apps::settings::repositories::MemorySettingsRepository;
use client::apps::settings::services::SettingsService;
use client::di::ClientContainer;
use client::infrastructure::clock::Clock;
use client::infrastructure::state::{ClientSnapshot, RepaintHook, UiCommand};
use client::infrastructure::transport::{
    Transport, TransportError, TransportEvent, TransportFactory, TransportFuture,
};

/// Часы с управляемым временем: проверка окна «говорит» без ожидания.
pub struct TestClock(AtomicU64);

impl TestClock {
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::Relaxed);
    }
}

impl Default for TestClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Подменяемый транспорт: записи отправленных кадров и очередь событий
/// «сервера». Несколько соединений (переподключение) читают из одной
/// очереди.
pub struct TestTransport {
    queue: Arc<Mutex<VecDeque<TransportEvent>>>,
    sent_text: Arc<Mutex<Vec<String>>>,
    sent_binary: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl TestTransport {
    fn new(
        queue: Arc<Mutex<VecDeque<TransportEvent>>>,
        sent_text: Arc<Mutex<Vec<String>>>,
        sent_binary: Arc<Mutex<Vec<Vec<u8>>>>,
    ) -> Self {
        Self {
            queue,
            sent_text,
            sent_binary,
        }
    }
}

impl Transport for TestTransport {
    fn next_event(&mut self) -> TransportFuture<'_, TransportEvent> {
        Box::pin(async move {
            // Очередь событий короткая, соединение живёт миллисекунды:
            // опрос с крошечной паузой вместо отдельного пробуждения.
            loop {
                {
                    let mut queue = self.queue.lock().expect("queue lock");
                    if let Some(event) = queue.pop_front() {
                        return event;
                    }
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
    }

    fn send_text(&mut self, text: String) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.sent_text.lock().expect("sent lock").push(text);
            Ok(())
        })
    }

    fn send_binary(&mut self, frame: Vec<u8>) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.sent_binary.lock().expect("sent lock").push(frame);
            Ok(())
        })
    }
}

/// Handle тестового транспорта для тестового тела: push событий «сервера»
/// и чтение записанных кадров.
#[derive(Clone)]
pub struct TestTransportHandle {
    queue: Arc<Mutex<VecDeque<TransportEvent>>>,
    sent_text: Arc<Mutex<Vec<String>>>,
    sent_binary: Arc<Mutex<Vec<Vec<u8>>>>,
    /// Адреса, к которым клиент подключался: проверка привязки
    /// токена к исходному адресу сервера.
    dialed: Arc<Mutex<Vec<String>>>,
}

impl TestTransportHandle {
    pub fn new() -> Self {
        Self {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            sent_text: Arc::new(Mutex::new(Vec::new())),
            sent_binary: Arc::new(Mutex::new(Vec::new())),
            dialed: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Фабрика транспорта для контейнера: каждое соединение читает
    /// из общей очереди событий; адрес dial'а записывается.
    pub fn factory(&self) -> TransportFactory {
        let queue = self.queue.clone();
        let sent_text = self.sent_text.clone();
        let sent_binary = self.sent_binary.clone();
        let dialed = self.dialed.clone();
        Arc::new(move |url: &str| {
            let queue = queue.clone();
            let sent_text = sent_text.clone();
            let sent_binary = sent_binary.clone();
            let dialed = dialed.clone();
            Box::pin(async move {
                dialed.lock().expect("dialed lock").push(url.to_string());
                let transport = TestTransport::new(queue, sent_text, sent_binary);
                Ok(Box::new(transport) as Box<dyn Transport>)
            })
        })
    }

    pub fn push(&self, event: TransportEvent) {
        self.queue.lock().expect("queue lock").push_back(event);
    }

    /// Событие «сервер прислал сообщение протокола».
    pub fn push_message(&self, msg: &ServerMessage) {
        let json = serde_json::to_string(msg).expect("serialize");
        self.push(TransportEvent::Text(json));
    }

    /// Событие «соединение закрыто».
    pub fn close(&self) {
        self.push(TransportEvent::Closed);
    }

    /// Сообщение протокола, которое клиент отправил серверу.
    pub fn sent_messages(&self) -> Vec<ClientMessage> {
        self.sent_text
            .lock()
            .expect("sent lock")
            .iter()
            .filter_map(|text| serde_json::from_str(text).ok())
            .collect()
    }

    pub fn binary_frames(&self) -> Vec<Vec<u8>> {
        self.sent_binary.lock().expect("sent lock").clone()
    }

    /// Адреса серверов, к которым клиент подключался (по порядку).
    pub fn dialed(&self) -> Vec<String> {
        self.dialed.lock().expect("dialed lock").clone()
    }
}

impl Default for TestTransportHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Фабрика всегда падающего соединения: проверка обработки ошибок.
pub fn failing_factory(message: &'static str) -> TransportFactory {
    Arc::new(move |_url: &str| {
        Box::pin(async move {
            Err::<Box<dyn Transport>, TransportError>(TransportError::Connect(message.into()))
        })
    })
}

/// Подменяемое управление звуком: считает вызовы вместо CPAL.
pub struct TestAudioController {
    running: AtomicBool,
    starts: Mutex<Vec<u64>>,
    stops: AtomicU64,
    resets: AtomicU64,
    mutes: Mutex<Vec<bool>>,
    peer_lefts: Mutex<Vec<u64>>,
    peer_frames: Mutex<Vec<(u64, Vec<u8>)>>,
    /// Канал закодированных кадров, переданный при `start`: тест
    /// шлёт через него кадры «микрофона» в сетевой цикл.
    sender: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>,
}

impl TestAudioController {
    pub fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            starts: Mutex::new(Vec::new()),
            stops: AtomicU64::new(0),
            resets: AtomicU64::new(0),
            mutes: Mutex::new(Vec::new()),
            peer_lefts: Mutex::new(Vec::new()),
            peer_frames: Mutex::new(Vec::new()),
            sender: Mutex::new(None),
        }
    }

    pub fn start_count(&self) -> usize {
        self.starts.lock().expect("lock").len()
    }

    pub fn started_users(&self) -> Vec<u64> {
        self.starts.lock().expect("lock").clone()
    }

    pub fn stop_count(&self) -> u64 {
        self.stops.load(Ordering::Relaxed)
    }

    pub fn reset_count(&self) -> u64 {
        self.resets.load(Ordering::Relaxed)
    }

    pub fn mute_calls(&self) -> Vec<bool> {
        self.mutes.lock().expect("lock").clone()
    }

    pub fn peer_left_users(&self) -> Vec<u64> {
        self.peer_lefts.lock().expect("lock").clone()
    }

    pub fn peer_frames(&self) -> Vec<(u64, Vec<u8>)> {
        self.peer_frames.lock().expect("lock").clone()
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Кадр «микрофона» в сетевой цикл (как сделал бы CPAL-энкодер).
    pub fn emit_frame(&self, frame: Vec<u8>) {
        if let Some(tx) = self.sender.lock().expect("lock").as_ref() {
            let _ = tx.send(frame);
        }
    }
}

impl Default for TestAudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioController for TestAudioController {
    fn start(
        &self,
        user_id: u64,
        frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<(), AudioError> {
        self.starts.lock().expect("lock").push(user_id);
        *self.sender.lock().expect("lock") = Some(frames_tx);
        self.running.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn reset(&self) {
        self.resets.fetch_add(1, Ordering::Relaxed);
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        *self.sender.lock().expect("lock") = None;
        self.running.store(false, Ordering::Relaxed);
    }

    fn is_running(&self) -> bool {
        self.running()
    }

    fn set_muted(&self, muted: bool) {
        self.mutes.lock().expect("lock").push(muted);
    }

    fn is_muted(&self) -> bool {
        self.mutes
            .lock()
            .expect("lock")
            .last()
            .copied()
            .unwrap_or(false)
    }

    fn peer_frame(&self, user_id: u64, packet: Vec<u8>) {
        self.peer_frames
            .lock()
            .expect("lock")
            .push((user_id, packet));
    }

    fn peer_left(&self, user_id: u64) {
        self.peer_lefts.lock().expect("lock").push(user_id);
    }
}

/// Оболочка сценарного теста: контейнер с подменными зависимостями
/// и хелперы ожидания асинхронной обработки.
pub struct Harness {
    pub container: ClientContainer,
    transport: TestTransportHandle,
    pub audio: Arc<TestAudioController>,
    pub clock: Arc<TestClock>,
    /// Репозиторий учётных данных в памяти: предзаполнение (автовход)
    /// и проверки сохранения/очистки.
    pub credentials: Arc<MemoryCredentialsRepository>,
}

/// Срок ожидания состояния: сетевой цикл асинхронный, тесты ждут
/// observable-результата с запасом.
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_STEP: Duration = Duration::from_millis(5);

impl Harness {
    /// Сборка с подменяемым транспортом из [`TestTransportHandle`].
    pub fn start() -> Self {
        Self::with_factory(None)
    }

    /// Сборка с произвольной фабрикой транспорта (например, падающей).
    pub fn with_factory(factory: Option<TransportFactory>) -> Self {
        let transport = TestTransportHandle::new();
        let factory = factory.unwrap_or_else(|| transport.factory());
        Self::build(
            factory,
            transport,
            Arc::new(MemoryCredentialsRepository::new()),
        )
    }

    /// Сборка с предзаполненными учётными данными: репозиторий
    /// сеется до запуска сетевого цикла (тест автовхода).
    pub fn start_with_credentials(credentials: SavedCredentials) -> Self {
        let transport = TestTransportHandle::new();
        let repo = Arc::new(MemoryCredentialsRepository::new());
        repo.seed(credentials);
        Self::build(transport.factory(), transport, repo)
    }

    fn build(
        factory: TransportFactory,
        transport: TestTransportHandle,
        credentials: Arc<MemoryCredentialsRepository>,
    ) -> Self {
        let audio = Arc::new(TestAudioController::new());
        let clock = Arc::new(TestClock::new());
        let repaint: RepaintHook = Arc::new(|| {});
        // Приведение к интерфейсам: контейнер хранит зависимости за
        // трейтами, тест — за конкретными типами.
        let clock_boxed: Arc<dyn Clock> = clock.clone();
        let audio_boxed: Arc<dyn AudioController> = audio.clone();
        // Сервис звука сценарным тестам не нужен: нулевой объект.
        // Настройки звука — поверх него, репозиторий в памяти.
        let service: Arc<dyn AudioService> = Arc::new(NullAudioService);
        let settings = Arc::new(SettingsService::new(
            service.clone(),
            Arc::new(MemorySettingsRepository::new()),
        ));
        // Учётные данные: репозиторий в памяти (тесты автовхода
        // предзаполняют его через `start_with_credentials`).
        let container = ClientContainer::with_dependencies(
            repaint,
            clock_boxed,
            factory,
            audio_boxed,
            service,
            settings,
            credentials.clone(),
        );
        Self {
            container,
            transport,
            audio,
            clock,
            credentials,
        }
    }

    pub fn commands(&self, cmd: UiCommand) {
        self.container.commands.send(cmd);
    }

    pub fn snapshot(&self) -> ClientSnapshot {
        self.container.state.snapshot()
    }

    pub fn push_server(&self, msg: &ServerMessage) {
        self.transport.push_message(msg);
    }

    /// Сырое событие транспорта (например, мусор вместо JSON).
    pub fn push(&self, event: TransportEvent) {
        self.transport.push(event);
    }

    pub fn close_connection(&self) {
        self.transport.close();
    }

    pub fn push_binary(&self, data: Vec<u8>) {
        self.transport.push(TransportEvent::Binary(data));
    }

    pub fn sent(&self) -> Vec<ClientMessage> {
        self.transport.sent_messages()
    }

    /// Бинарные кадры, которые клиент отправил серверу.
    pub fn binary_frames(&self) -> Vec<Vec<u8>> {
        self.transport.binary_frames()
    }

    /// Адреса серверов, к которым клиент подключался (по порядку).
    pub fn dialed(&self) -> Vec<String> {
        self.transport.dialed()
    }

    pub fn sent_contains(&self, msg: &ClientMessage) -> bool {
        self.sent().contains(msg)
    }

    /// Ждать выполнения условия (опрос с таймаутом).
    pub fn wait(&self, mut cond: impl FnMut(&Harness) -> bool) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        while Instant::now() < deadline {
            if cond(self) {
                return;
            }
            std::thread::sleep(WAIT_STEP);
        }
        panic!("условие не выполнено за {WAIT_TIMEOUT:?}");
    }
}
