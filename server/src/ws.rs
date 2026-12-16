//! WebSocket-хендлер: аутентификация, комнаты, пересылка аудиокадров.
//!
//! Одно соединение на клиента. Текстовые кадры — JSON ([protocol]),
//! бинарные — только аудио (сервер ретранслирует как есть).

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use futures_util::StreamExt;
use protocol::{ClientMessage, ErrorCode, PROTOCOL_VERSION, ServerMessage};

use crate::auth;
use crate::rooms::{self, OutMessage, OutSender};
use crate::AppState;

pub async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

/// Состояние одного соединения в цикле обработки сообщений.
struct ConnCtx {
    user_id: u64,
    username: String,
    /// Токен сессии этого соединения; нужен для `logout`.
    token: Option<String>,
    /// Канал hub'а для рассылок (peer_joined, kick и т.д.).
    out_tx: OutSender,
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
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

    // Фаза 2: аутентификация.
    let (user_id, username, token) = match authenticate(&state, first).await {
        Ok(identity) => identity,
        Err(code) => {
            send_error(&mut ws, code).await;
            return;
        }
    };

    let (out_tx, mut out_rx) = rooms::out_channel();
    let generation = state.hub.register_connection(user_id, out_tx.clone());

    let ready = ServerMessage::Ready {
        token,
        user_id,
        username: username.clone(),
    };
    if ws
        .send(Message::Text(serde_json::to_string(&ready).expect("serialize").into()))
        .await
        .is_err()
    {
        state.hub.remove_connection(user_id, generation);
        return;
    }

    let mut ctx = ConnCtx {
        user_id,
        username,
        token: presented_token.or_else(|| ready_token_from(&ready)),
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
                                let (responses, should_close) =
                                    dispatch(&state, &mut ctx, msg).await;
                                outgoing.extend(responses);
                                close = should_close;
                            }
                            Err(_) => {
                                outgoing.push(error_message(ErrorCode::InvalidMessage));
                            }
                        }
                    }
                    Some(Ok(Message::Binary(frame))) => {
                        state.hub.relay_audio(ctx.user_id, frame.to_vec());
                    }
                    Some(Ok(Message::Close(_))) | None => close = true,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => close = true,
                }
            }
            out = out_rx.recv() => {
                match out {
                    Some(OutMessage::Server(msg)) => {
                        outgoing.push(Message::Text(
                            serde_json::to_string(&msg).expect("serialize").into(),
                        ));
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

    state.hub.remove_connection(ctx.user_id, generation);
    tracing::info!(user_id = ctx.user_id, "client disconnected");
}

/// Аутентификация первого сообщения. Возвращает `(user_id, username, token)`;
/// `token` — новый токен сессии для register/login, `None` для auth.
async fn authenticate(
    state: &Arc<AppState>,
    first: ClientMessage,
) -> Result<(u64, String, Option<String>), ErrorCode> {
    match first {
        ClientMessage::Auth { token, .. } => {
            let user = state
                .db
                .user_by_token(&token)
                .await
                .map_err(|e| internal("token lookup", &e))?;
            match user {
                Some(user) => Ok((user.id as u64, user.username, None)),
                None => Err(ErrorCode::Unauthenticated),
            }
        }
        ClientMessage::Register { username, password, .. } => {
            protocol::validate_username(&username)?;
            protocol::validate_password(&password)?;
            let hash = match auth::hash_password(&password) {
                Ok(hash) => hash,
                Err(e) => {
                    tracing::error!("password hash failed: {e}");
                    return Err(ErrorCode::Internal);
                }
            };
            let normalized = protocol::normalize_username(&username);
            let user = state
                .db
                .create_user(username.trim(), &normalized, &hash)
                .await
                .map_err(|e| internal("create user", &e))?;
            let user = match user {
                Some(user) => user,
                None => return Err(ErrorCode::UsernameTaken),
            };
            let token = state
                .db
                .create_session(user.id as u64)
                .await
                .map_err(|e| internal("create session", &e))?;
            Ok((user.id as u64, user.username, Some(token)))
        }
        ClientMessage::Login { username, password, .. } => {
            // Короткий пароль не может принадлежать аккаунту (при регистрации
            // он отклоняется), поэтому не идём в БД: та же ошибка, что и
            // при неверном пароле.
            if protocol::validate_password(&password).is_err() {
                return Err(ErrorCode::BadPassword);
            }
            let normalized = protocol::normalize_username(&username);
            let user = state
                .db
                .find_user_by_norm(&normalized)
                .await
                .map_err(|e| internal("find user", &e))?;
            // Несуществующий пользователь и неверный пароль — одна ошибка,
            // чтобы не раскрывать наличие учётной записи.
            let Some(user) = user else {
                return Err(ErrorCode::BadPassword);
            };
            if !auth::verify_password(&password, &user.password_hash) {
                return Err(ErrorCode::BadPassword);
            }
            let token = state
                .db
                .create_session(user.id as u64)
                .await
                .map_err(|e| internal("create session", &e))?;
            Ok((user.id as u64, user.username, Some(token)))
        }
        _ => unreachable!("filtered above"),
    }
}

/// Обработать сообщение аутентифицированного соединения.
/// Возвращает `(ответы, закрывать ли соединение)`.
async fn dispatch(
    state: &Arc<AppState>,
    ctx: &mut ConnCtx,
    msg: ClientMessage,
) -> (Vec<Message>, bool) {
    match msg {
        ClientMessage::CreateRoom { name } => {
            if let Err(code) = protocol::validate_room_name(&name) {
                return (vec![error_message(code)], false);
            }
            let room = match state.db.create_room(name.trim(), ctx.user_id).await {
                Ok(room) => room,
                Err(e) => return (vec![error_message(internal("create room", &e))], false),
            };
            join_and_respond(state, ctx, room.id as u64, &room.code, &room.name).await
        }
        ClientMessage::JoinRoom { code } => {
            // Код регистронезависим: нормализуем до поиска.
            let code = code.trim().to_ascii_uppercase();
            let room = match state.db.find_room_by_code(&code).await {
                Ok(room) => room,
                Err(e) => return (vec![error_message(internal("find room", &e))], false),
            };
            let Some(room) = room else {
                return (vec![error_message(ErrorCode::RoomNotFound)], false);
            };
            join_and_respond(state, ctx, room.id as u64, &room.code, &room.name).await
        }
        ClientMessage::LeaveRoom {} => {
            state.hub.leave_room(ctx.user_id);
            (vec![], false)
        }
        ClientMessage::Mute { muted } => {
            state.hub.set_muted(ctx.user_id, muted);
            (vec![], false)
        }
        ClientMessage::Logout {} => {
            if let Some(token) = &ctx.token {
                if let Err(e) = state.db.delete_session(token).await {
                    tracing::error!("logout: delete session failed: {e}");
                }
            }
            (vec![], true)
        }
        // Повторная аутентификация внутри сессии игнорируется.
        ClientMessage::Auth { .. } | ClientMessage::Login { .. } | ClientMessage::Register { .. } => {
            tracing::debug!("ignoring repeated auth message");
            (vec![], false)
        }
    }
}

/// Войти в комнату и сформировать ответ для вошедшего.
async fn join_and_respond(
    state: &Arc<AppState>,
    ctx: &mut ConnCtx,
    room_id: u64,
    code: &str,
    name: &str,
) -> (Vec<Message>, bool) {
    match state.hub.join_room(
        ctx.user_id,
        &ctx.username,
        room_id,
        code,
        name,
        ctx.out_tx.clone(),
    ) {
        Ok(room_state) => (
            vec![Message::Text(
                serde_json::to_string(&room_state).expect("serialize").into(),
            )],
            false,
        ),
        Err(code) => (vec![error_message(code)], false),
    }
}

fn error_message(code: ErrorCode) -> Message {
    Message::Text(
        serde_json::to_string(&ServerMessage::Error { code })
            .expect("serialize")
            .into(),
    )
}

async fn send_error(ws: &mut WebSocket, code: ErrorCode) {
    let _ = ws.send(error_message(code)).await;
}

fn ready_token_from(ready: &ServerMessage) -> Option<String> {
    match ready {
        ServerMessage::Ready { token, .. } => token.clone(),
        _ => None,
    }
}

/// Залогировать внутреннюю ошибку и вернуть код `Internal`.
fn internal(context: &str, error: &crate::db::DbError) -> ErrorCode {
    tracing::error!("{context}: {error}");
    ErrorCode::Internal
}