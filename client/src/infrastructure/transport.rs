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
use tokio_tungstenite::{
    connect_async_with_config, tungstenite::Message, MaybeTlsStream, WebSocketStream,
};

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

async fn next_ws_event<S>(ws: &mut WebSocketStream<S>) -> TransportEvent
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => return TransportEvent::Text(text.to_string()),
            Some(Ok(Message::Binary(data))) => return TransportEvent::Binary(data.to_vec()),
            Some(Ok(Message::Ping(_))) => {
                // Tungstenite уже поставил Pong в очередь. Отправляем его и
                // при выключенном микрофоне, когда исходящих кадров нет.
                if let Err(error) = ws.flush().await {
                    eprintln!("[ws] ошибка отправки Pong: {error}");
                    return TransportEvent::Closed;
                }
            }
            Some(Ok(Message::Pong(_) | Message::Frame(_))) => continue,
            Some(Ok(Message::Close(frame))) => {
                let code = frame.map(|frame| u16::from(frame.code));
                eprintln!("[ws] сервер закрыл соединение, код={code:?}");
                let _ = ws.flush().await;
                return TransportEvent::Closed;
            }
            Some(Err(error)) => {
                eprintln!("[ws] ошибка чтения: {error}");
                return TransportEvent::Closed;
            }
            None => {
                eprintln!("[ws] конец потока");
                return TransportEvent::Closed;
            }
        }
    }
}

impl Transport for WsTransport {
    fn next_event(&mut self) -> TransportFuture<'_, TransportEvent> {
        Box::pin(next_ws_event(&mut self.ws))
    }

    fn send_text(&mut self, text: String) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.ws.send(Message::text(text)).await.map_err(|error| {
                eprintln!("[ws] ошибка отправки: {error}");
                TransportError::Send
            })
        })
    }

    fn send_binary(&mut self, frame: Vec<u8>) -> TransportFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.ws.send(Message::binary(frame)).await.map_err(|error| {
                eprintln!("[ws] ошибка отправки: {error}");
                TransportError::Send
            })
        })
    }
}

/// Фабрика реального WebSocket-соединения с таймаутом.
pub fn ws_transport_factory() -> TransportFactory {
    Arc::new(|url| {
        Box::pin(async move {
            // Отправляем короткие голосовые кадры без ожидания следующего пакета.
            let connect = connect_async_with_config(url, None, true);
            let ws = match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                Ok(Ok((ws, _))) => ws,
                Ok(Err(e)) => return Err(TransportError::Connect(e.to_string())),
                Err(_) => return Err(TransportError::Timeout),
            };
            Ok(Box::new(WsTransport { ws }) as Box<dyn Transport>)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    #[tokio::test]
    async fn ping_and_pong_do_not_interrupt_voice_or_chat() {
        let (client, server) = tokio::io::duplex(4096);
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            server.send(Message::Ping(vec![7].into())).await.unwrap();
            let peer = async {
                assert_eq!(server.next().await.unwrap().unwrap(), Message::Pong(vec![7].into()));
                server.send(Message::Pong(vec![8].into())).await.unwrap();
                server.send(Message::binary(vec![1, 2])).await.unwrap();
                server.send(Message::text("ok")).await.unwrap();
                server.close(None).await.unwrap();
            };
            let receive = async {
                assert!(matches!(next_ws_event(&mut client).await, TransportEvent::Binary(data) if data == [1,2]));
                assert!(matches!(next_ws_event(&mut client).await, TransportEvent::Text(text) if text == "ok"));
                assert!(matches!(next_ws_event(&mut client).await, TransportEvent::Closed));
            };
            tokio::join!(peer, receive);
        }).await.expect("ответ на Ping без исходящего звука");
    }
}
