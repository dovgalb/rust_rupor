//! Тестовая инфраструктура: живой сервер на случайном порту и
//! WebSocket-клиент для протокольных проверок.
//!
//! Сервер собирается через ту же точку входа, что и бинарник
//! ([server::di::ServerContainer]), с временной базой SQLite.
//! Прямой доступ к БД даёт [TestServer::pool] — для проверок состояния
//! хранилища и внедрения сбоев на уровне БД.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use protocol::{ClientMessage, ErrorCode, ServerMessage, PROTOCOL_VERSION};
use sqlx::sqlite::SqlitePool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use server::di::{ServerContainer, SessionSettings};
use server::infrastructure::clock::Clock;

static DB_COUNTER: AtomicI64 = AtomicI64::new(0);

/// Часы с управляемым unix-временем: проверка истечения сессии
/// без ожидания реального времени.
// Не все тестовые бинари используют часы.
#[allow(dead_code)]
pub struct ManualClock {
    now: AtomicI64,
}

#[allow(dead_code)]
impl ManualClock {
    pub fn new(start_secs: i64) -> Self {
        Self {
            now: AtomicI64::new(start_secs),
        }
    }

    /// Сдвинуть время вперёд (секунды).
    pub fn advance_secs(&self, secs: i64) {
        self.now.fetch_add(secs, Ordering::Relaxed);
    }
}

#[allow(dead_code)]
impl Clock for ManualClock {
    fn now_secs(&self) -> i64 {
        self.now.load(Ordering::Relaxed)
    }
}

/// Сервер на `127.0.0.1:0` с временной базой SQLite.
pub struct TestServer {
    pub url: String,
    pool: SqlitePool,
    db_path: PathBuf,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with(SessionSettings::default()).await
    }

    /// Сервер с настраиваемыми сроками сессий и часами: тесты
    /// истечения и отзыва.
    pub async fn start_with(settings: SessionSettings) -> Self {
        let db_path = std::env::temp_dir().join(format!(
            "rast_rupor_test_{}_{}.db",
            std::process::id(),
            DB_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        // Файл от предыдущего запуска ломал бы предпосылки тестов.
        let _ = std::fs::remove_file(&db_path);
        Self::start_at(db_path, settings).await
    }

    /// Сервер поверх уже существующего файла БД: проверка миграций
    /// на базе старого формата. Файл удаляется при завершении теста.
    pub async fn start_at(db_path: PathBuf, settings: SessionSettings) -> Self {
        // Та же точка сборки, что и у бинарника сервера:
        // подключение к БД, миграции и wiring слоёв.
        let db = server::infrastructure::db::Db::connect(&db_path)
            .await
            .expect("db connect");
        let container = ServerContainer::from_db_with(db, settings);
        let pool = container.db.pool().clone();
        let app = server::router(Arc::new(container));

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("local addr");
        let handle = tokio::spawn(async move {
            // ConnectInfo с адресом соединения: требуется обработчику
            // (антибрутфорс по IP), как и в боевом `server::serve`.
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve");
        });

        TestServer {
            url: format!("ws://{addr}/ws"),
            pool,
            db_path,
            handle: Some(handle),
        }
    }

    // В отдельных тестовых бинарях pool не используется.
    #[allow(dead_code)]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Путь файла БД: снимок для «перезапуска» (копия файла после
    /// checkpoint WAL). В отдельных бинарях не используется.
    #[allow(dead_code)]
    pub fn db_file(&self) -> &std::path::Path {
        &self.db_path
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        let _ = std::fs::remove_file(&self.db_path);
        let _ = std::fs::remove_file(format!("{}-wal", self.db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.db_path.display()));
    }
}

/// WebSocket-клиент с удобными обёртками над протоколом.
pub struct WsClient {
    pub ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
}

// В отдельных тестовых бинарях часть хелперов не используется.
#[allow(dead_code)]
impl WsClient {
    pub async fn connect(url: &str) -> Self {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("ws connect");
        WsClient { ws }
    }

    /// Зарегистрировать нового пользователя и вернуть клиента с `ready`.
    pub async fn register(url: &str, username: &str, password: &str) -> (Self, u64) {
        let mut client = Self::connect(url).await;
        client
            .send(&ClientMessage::Register {
                username: username.into(),
                password: password.into(),
                version: PROTOCOL_VERSION,
            })
            .await;
        let (user_id, _, _) = client.recv_ready().await;
        (client, user_id)
    }

    /// Войти существующим пользователем и вернуть клиента с `ready`.
    pub async fn login(url: &str, username: &str, password: &str) -> (Self, u64) {
        let mut client = Self::connect(url).await;
        client
            .send(&ClientMessage::Login {
                username: username.into(),
                password: password.into(),
                version: PROTOCOL_VERSION,
            })
            .await;
        let (user_id, _, _) = client.recv_ready().await;
        (client, user_id)
    }

    pub async fn send(&mut self, msg: &ClientMessage) {
        let json = serde_json::to_string(msg).expect("serialize");
        self.ws.send(Message::text(json)).await.expect("ws send");
    }

    /// Отправить сырой текст в обход протокола (проверка лимита
    /// размера кадра): ошибка отправки не паникует — сервер мог
    /// закрыть соединение на предыдущем кадре.
    pub async fn send_raw_text(&mut self, text: String) {
        let _ = self.ws.send(Message::text(text)).await;
    }

    pub async fn send_binary(&mut self, frame: Vec<u8>) {
        self.ws.send(Message::binary(frame)).await.expect("ws send");
    }

    /// Следующее текстовое сообщение сервера (служебные кадры пропускаются).
    pub async fn recv_server(&mut self) -> ServerMessage {
        loop {
            match self.ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(text.as_str()).expect("server message json");
                }
                Some(Ok(Message::Close(frame))) => panic!("server closed: {frame:?}"),
                None => panic!("server closed unexpectedly"),
                Some(Ok(_)) => continue,
                Some(Err(e)) => panic!("ws error: {e}"),
            }
        }
    }

    /// Дождаться `ready`: `(user_id, username, token)`.
    pub async fn recv_ready(&mut self) -> (u64, String, Option<String>) {
        match self.recv_server().await {
            ServerMessage::Ready {
                token,
                user_id,
                username,
            } => (user_id, username, token),
            other => panic!("expected ready, got {other:?}"),
        }
    }

    /// Дождаться ошибки с конкретным кодом (прочие сообщения — паника).
    /// Привязка ошибки к запросу чата (`request_id`) проверяется
    /// через `recv_server` напрямую.
    pub async fn recv_error(&mut self, code: ErrorCode) {
        match self.recv_server().await {
            ServerMessage::Error { code: got, .. } if got == code => {}
            other => panic!("expected error {code:?}, got {other:?}"),
        }
    }

    /// Следующий бинарный кадр (текстовые сообщения пропускаются).
    pub async fn recv_binary(&mut self) -> Vec<u8> {
        loop {
            match self.ws.next().await {
                Some(Ok(Message::Binary(data))) => return data.to_vec(),
                Some(Ok(Message::Text(text))) => {
                    panic!("expected binary, got text: {}", text.as_str());
                }
                Some(Ok(Message::Close(frame))) => panic!("server closed: {frame:?}"),
                None => panic!("server closed unexpectedly"),
                Some(Ok(_)) => continue,
                Some(Err(e)) => panic!("ws error: {e}"),
            }
        }
    }

    /// Ожидать закрытия сокета сервером (или разрыва).
    pub async fn expect_closed(&mut self) {
        loop {
            match self.ws.next().await {
                None => return,
                Some(Ok(Message::Close(_))) => return,
                Some(Err(_)) => return,
                Some(Ok(_)) => continue,
            }
        }
    }
}
