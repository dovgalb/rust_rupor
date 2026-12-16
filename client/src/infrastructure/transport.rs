//! WebSocket-транспорт клиента: установка соединения, отправка кадров
//! и чтение событий соединения.
//!
//! Транспорт не знает о протоколе: он передаёт текстовые и бинарные
//! кадры как есть. Схема адреса определяет защиту: `ws://` — локальная
//! разработка, `wss://` — внешние адреса с проверкой сертификата
//! (rustls, корни Mozilla). Соединение не понижается автоматически:
//! ошибка `wss://` показывается пользователю, повтор по `ws://` не
//! выполняется. Сериализация сообщений и маршрутизация событий —
//! задача сессии ([`crate::apps::auth::session`]). Тесты подменяют
//! транспорт фабрикой [`TransportFactory`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

/// Таймаут установки соединения.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Тип WebSocket-сессии клиента.
type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Будущее транспорт-операции: boxing нужен для динамической подмены
/// транспорта в тестах (без отдельной зависимости).
pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Событие соединения.
pub enum TransportEvent {
    /// Текстовый кадр: сообщение протокола в JSON.
    Text(String),
    /// Бинарный кадр: закодированный аудиокадр.
    Binary(Vec<u8>),
    /// Соединение завершено: закрытие сервером, обрыв или ошибка.
    Closed,
}

/// Ошибка транспорта.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("не удалось подключиться: {0}")]
    Connect(String),
    #[error("таймаут подключения к серверу")]
    Timeout,
    #[error("соединение закрыто при отправке")]
    Send,
}

/// Транспорт соединения. Реализации: реальный WebSocket ([`WsTransport`])
/// и подмена в тестах.
pub trait Transport: Send {
    /// Следующее событие соединения. При завершении соединения
    /// возвращает [`TransportEvent::Closed`].
    fn next_event(&mut self) -> TransportFuture<'_, TransportEvent>;
    /// Отправить текстовый кадр (сообщение протокола в JSON).
    fn send_text(&mut self, text: String) -> TransportFuture<'_, Result<(), TransportError>>;
    /// Отправить бинарный кадр (закодированный аудиокадр).
    fn send_binary(&mut self, frame: Vec<u8>) -> TransportFuture<'_, Result<(), TransportError>>;
}

/// Фабрика транспорта: адрес → готовое соединение.
pub type TransportFactory = Arc<
    dyn for<'a> Fn(&'a str) -> TransportFuture<'a, Result<Box<dyn Transport>, TransportError>>
        + Send
        + Sync,
>;

/// Реальный WebSocket-транспорт.
pub struct WsTransport {
    ws: WsStream,
}

impl Transport for WsTransport {
    fn next_event(&mut self) -> TransportFuture<'_, TransportEvent> {
        Box::pin(async move {
            match self.ws.next().await {
                Some(Ok(Message::Text(text))) => TransportEvent::Text(text.to_string()),
                Some(Ok(Message::Binary(data))) => TransportEvent::Binary(data.to_vec()),
                // Закрытие, конец потока, ошибка и служебные кадры
                // завершают соединение.
                _ => TransportEvent::Closed,
            }
        })
    }

    fn send_text(&mut self, text: String) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.ws
                .send(Message::text(text))
                .await
                .map_err(|_| TransportError::Send)
        })
    }

    fn send_binary(&mut self, frame: Vec<u8>) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.ws
                .send(Message::binary(frame))
                .await
                .map_err(|_| TransportError::Send)
        })
    }
}

/// Фабрика реального WebSocket-соединения с таймаутом.
pub fn ws_transport_factory() -> TransportFactory {
    Arc::new(|url| {
        Box::pin(async move {
            let ws = match tokio::time::timeout(CONNECT_TIMEOUT, connect_async(url)).await {
                Ok(Ok((ws, _))) => ws,
                Ok(Err(e)) => return Err(TransportError::Connect(e.to_string())),
                Err(_) => return Err(TransportError::Timeout),
            };
            Ok(Box::new(WsTransport { ws }) as Box<dyn Transport>)
        })
    })
}
