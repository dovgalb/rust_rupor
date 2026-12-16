//! WebSocket-транспорт: чтение, сериализация, маршрутизация, отправка
//! и завершение соединения.
//!
//! Одно соединение на клиента. Текстовые кадры — JSON ([protocol]),
//! бинарные — только аудио: транспорт передаёт кадры в приложение audio,
//! а обработкой команд занимаются хендлеры приложений.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use futures_util::StreamExt;
use protocol::{ClientMessage, ErrorCode, ServerMessage, PROTOCOL_VERSION};

use crate::di::ServerContainer;
use crate::infrastructure::connections::{out_channel, Connection, OutMessage, SocketContext};

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(container): State<Arc<ServerContainer>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, container))
}

async fn handle_socket(socket: WebSocket, container: Arc<ServerContainer>) {
    let mut ws = socket;

    // Фаза 1: первое сообщение — auth, register или login.
    let first = loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                match serde_json::from_str::<ClientMessage>(text.as_str()) {
                    Ok(
                        m @ (ClientMessage::Auth { .. }
                        | ClientMessage::Login { .. }
                        | ClientMessage::Register { .. }),
                    ) => break m,
                    Ok(_) => {
                        send_error(&mut ws, ErrorCode::Unauthenticated).await;
                        return;
                    }
                    Err(_) => {
                        send_error(&mut ws, ErrorCode::InvalidMessage).await;
                        return;
                    }
                }
            }
            Some(Ok(Message::Close(_))) | None => return,
            // Бинарные кадры и ping до аутентификации игнорируются.
            Some(Ok(_)) => continue,
            Some(Err(_)) => return,
        }
    };

    let version = match &first {
        ClientMessage::Auth { version, .. } => *version,
        ClientMessage::Login { version, .. } => *version,
        ClientMessage::Register { version, .. } => *version,
        _ => unreachable!("filtered above"),
    };
    if version != PROTOCOL_VERSION {
        send_error(&mut ws, ErrorCode::UnsupportedVersion).await;
        return;
    }

    // Токен, который клиент предъявил: для auth — его же (logout удалит
    // эту сессию), для login/register — новый токен из ready.
    let presented_token = match &first {
        ClientMessage::Auth { token, .. } => Some(token.clone()),
        _ => None,
    };

    // Фаза 2: аутентификация хендлером приложения auth.
    let outcome = match container.auth.authenticate(first).await {
        Ok(outcome) => outcome,
        Err(code) => {
            send_error(&mut ws, code).await;
            return;
        }
    };

    let (out_tx, mut out_rx) = out_channel();
    let connection = container
        .connections
        .register(outcome.identity.user_id, out_tx.clone());
    if connection.replaced_existing {
        // Старый сокет вытеснен: он покидает комнату с peer_left.
        container.voice.remove_user(outcome.identity.user_id);
    }

    let ready = ServerMessage::Ready {
        token: outcome.token.clone(),
        user_id: outcome.identity.user_id,
        username: outcome.identity.username.clone(),
    };
    if ws
        .send(Message::Text(
            serde_json::to_string(&ready).expect("serialize").into(),
        ))
        .await
        .is_err()
    {
        detach_connection(&container, &connection, outcome.identity.user_id);
        return;
    }

    let ctx = SocketContext {
        user_id: outcome.identity.user_id,
        username: outcome.identity.username,
        session_token: presented_token.or(outcome.token),
        out_tx: out_tx.clone(),
    };
    tracing::info!(user_id = ctx.user_id, "client connected");

    // Фаза 3: цикл сообщений. Чтение и рассылка — в одном select!;
    // исходящие кадры копятся в `outgoing` и отправляются после него,
    // чтобы не конфликтовать заимствованием с `ws.next()`.
    loop {
        let mut outgoing: Vec<Message> = Vec::new();
        let mut close = false;

        tokio::select! {
            incoming = ws.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMessage>(text.as_str()) {
                            Ok(msg) => {
                                let (responses, should_close) = route(&container, &ctx, msg).await;
                                outgoing.extend(responses.into_iter().map(text_message));
                                if should_close {
                                    close = true;
                                }
                            }
                            Err(_) => {
                                outgoing.push(error_message(ErrorCode::InvalidMessage));
                            }
                        }
                    }
                    Some(Ok(Message::Binary(frame))) => {
                        container.audio.on_frame(ctx.user_id, frame.to_vec());
                    }
                    Some(Ok(Message::Close(_))) | None => close = true,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => close = true,
                }
            }
            out = out_rx.recv() => {
                match out {
                    Some(OutMessage::Server(msg)) => {
                        outgoing.push(text_message(msg));
                    }
                    Some(OutMessage::Binary(frame)) => {
                        outgoing.push(Message::Binary(frame.into()));
                    }
                    Some(OutMessage::Kick) => {
                        outgoing.push(Message::Close(None));
                        close = true;
                    }
                    None => {}
                }
            }
        }

        for message in outgoing {
            if ws.send(message).await.is_err() {
                close = true;
                break;
            }
        }
        if close {
            break;
        }
    }

    detach_connection(&container, &connection, ctx.user_id);
    tracing::info!(user_id = ctx.user_id, "client disconnected");
}

/// Маршрутизация команды аутентифицированного соединения
/// к хендлеру соответствующего приложения.
/// Возвращает `(ответы, закрывать ли соединение)`.
async fn route(
    container: &Arc<ServerContainer>,
    ctx: &SocketContext,
    msg: ClientMessage,
) -> (Vec<ServerMessage>, bool) {
    match msg {
        ClientMessage::CreateRoom { name } => {
            (container.rooms.on_create_room(ctx, &name).await, false)
        }
        ClientMessage::JoinRoom { code } => (container.rooms.on_join_room(ctx, &code).await, false),
        ClientMessage::LeaveRoom {} => {
            container.rooms.on_leave_room(ctx);
            (vec![], false)
        }
        ClientMessage::Mute { muted } => {
            container.audio.on_mute(ctx.user_id, muted);
            (vec![], false)
        }
        // После logout сессия отозвана, соединение закрывается.
        ClientMessage::Logout {} => {
            container.auth.on_logout(ctx.session_token.as_deref()).await;
            (vec![], true)
        }
        // Повторная аутентификация внутри сессии игнорируется приложением auth.
        ClientMessage::Auth { .. }
        | ClientMessage::Login { .. }
        | ClientMessage::Register { .. } => {
            container.auth.on_repeated_auth();
            (vec![], false)
        }
    }
}

/// Отключить соединение при завершении сокета: удалить из реестра и,
/// если это текущее соединение пользователя, очистить голосовое состояние.
fn detach_connection(container: &Arc<ServerContainer>, connection: &Connection, user_id: u64) {
    if container.connections.remove(user_id, connection.generation) {
        container.voice.remove_user(user_id);
    }
}

fn text_message(msg: ServerMessage) -> Message {
    Message::Text(serde_json::to_string(&msg).expect("serialize").into())
}

fn error_message(code: ErrorCode) -> Message {
    text_message(ServerMessage::Error { code })
}

async fn send_error(ws: &mut WebSocket, code: ErrorCode) {
    let _ = ws.send(error_message(code)).await;
}
