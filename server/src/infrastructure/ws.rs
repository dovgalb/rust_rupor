//! WebSocket-транспорт: чтение, сериализация, маршрутизация, отправка
//! и завершение соединения.
//!
//! Одно соединение на клиента. Текстовые кадры — JSON ([protocol]),
//! бинарные — только аудио: транспорт передаёт кадры в приложение audio,
//! а обработкой команд занимаются хендлеры приложений.
//!
//! Защита соединения (этап 03): ограничение размера кадров,
//! антибрутфорс по IP, периодическая и покомандная проверка действия
//! сессии, различение вытеснения сокета и отзыва токена.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::connect_info::ConnectInfo;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use futures_util::StreamExt;
use protocol::{ClientMessage, ErrorCode, ServerMessage, PROTOCOL_VERSION};

use crate::constants::MAX_WS_MESSAGE_BYTES;
use crate::di::ServerContainer;
use crate::infrastructure::connections::{out_channel, Connection, OutMessage, SocketContext};

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    connect_info: ConnectInfo<SocketAddr>,
    State(container): State<Arc<ServerContainer>>,
) -> Response {
    // Ограничение входных данных: одиночный кадр и собранное из
    // фрагментов сообщение. Команды протокола — короткий JSON.
    ws.max_frame_size(MAX_WS_MESSAGE_BYTES)
        .max_message_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, container, connect_info.0.ip()))
}

async fn handle_socket(socket: WebSocket, container: Arc<ServerContainer>, ip: IpAddr) {
    let mut ws = socket;

    // Антибрутфорс: при исчерпании окна лимита соединение закрывается
    // до чтения первого сообщения.
    if !container.rate_limit.allow(ip) {
        send_error(&mut ws, ErrorCode::TooManyRequests).await;
        return;
    }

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
            // Неудачные попытки идут в счётчик по IP: брутфорс
            // ограничен, успешные входы легитимных пользователей
            // за общим NAT не блокируют.
            if counts_as_auth_failure(&code) {
                container.rate_limit.record_failure(ip);
            }
            send_error(&mut ws, code).await;
            return;
        }
    };

    let (out_tx, mut out_rx) = out_channel();
    let connection = container
        .connections
        .register(outcome.identity.user_id, out_tx.clone());
    if connection.replaced_existing {
        // Старый сокет вытеснен: он покидает голосовой канал с
        // peer_left (его кадры больше не ретранслируются).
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
        generation: connection.generation,
        session_token: presented_token.or(outcome.token),
        out_tx: out_tx.clone(),
    };
    tracing::info!(
        user_id = ctx.user_id,
        generation = ctx.generation,
        replaced = connection.replaced_existing,
        "client connected"
    );

    // Периодическая проверка сессии: «молчащий» сокет (в том числе
    // голосовой) закрывается при истечении или отзыве сессии.
    let mut recheck = tokio::time::interval_at(
        tokio::time::Instant::now() + container.session_recheck,
        container.session_recheck,
    );

    // Фаза 3: цикл сообщений. Чтение, рассылка и повторная проверка
    // сессии — в одном select!; исходящие кадры копятся в `outgoing`
    // и отправляются после него, чтобы не конфликтовать заимствованием
    // с `ws.next()`.
    let reason = loop {
        let mut outgoing: Vec<Message> = Vec::new();
        let mut close = None;

        tokio::select! {
            incoming = ws.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMessage>(text.as_str()) {
                            Ok(msg) => {
                                // Покомандная проверка сессии: отозванная
                                // или истёкшая сессия не выполняет команды,
                                // в том числе от имени другого входа.
                                if session_is_active(&container, &ctx).await {
                                    let (responses, should_close) =
                                        route(&container, &ctx, msg).await;
                                    outgoing.extend(responses.into_iter().map(text_message));
                                    if should_close {
                                        close = Some("command");
                                    }
                                } else {
                                    outgoing.push(error_message(ErrorCode::SessionExpired));
                                    close = Some("session_expired");
                                }
                            }
                            Err(_) => {
                                outgoing.push(error_message(ErrorCode::InvalidMessage));
                            }
                        }
                    }
                    Some(Ok(Message::Binary(frame))) => {
                        container.audio.on_frame(&ctx, frame.to_vec());
                    }
                    Some(Ok(Message::Close(_))) => close = Some("peer_close"),
                    None => close = Some("end_of_stream"),
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        tracing::warn!(generation = ctx.generation, %error, "websocket read failed");
                        close = Some("read_error");
                    }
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
                        // Вытеснение: токен не отозван, но сокет
                        // закрывается — клиент показывает причину.
                        outgoing.push(error_message(ErrorCode::SessionReplaced));
                        outgoing.push(Message::Close(None));
                        close = Some("session_replaced");
                    }
                    None => {}
                }
            }
            _ = recheck.tick() => {
                if !session_is_active(&container, &ctx).await {
                    outgoing.push(error_message(ErrorCode::SessionExpired));
                    close = Some("session_expired");
                }
            }
        }

        for message in outgoing {
            if let Err(error) = ws.send(message).await {
                tracing::warn!(generation = ctx.generation, %error, "websocket send failed");
                close = Some("send_error");
                break;
            }
        }
        if let Some(reason) = close {
            break reason;
        }
    };

    detach_connection(&container, &connection, ctx.user_id);
    tracing::info!(
        user_id = ctx.user_id,
        generation = ctx.generation,
        reason,
        "client disconnected"
    );
}

/// Считается ли ошибка аутентификации неудачной попыткой для рейт-лимита.
/// Ошибки сервера (`Internal`) и несовместимой версии клиента в счётчик
/// не идут: виноват не клиент, блокировать его IP бессмысленно.
fn counts_as_auth_failure(code: &ErrorCode) -> bool {
    !matches!(code, ErrorCode::Internal | ErrorCode::UnsupportedVersion)
}

/// Действительна ли сессия соединения. Ошибка БД трактуется как
/// «недействительна»: соединение закрывается отказоустойчиво.
async fn session_is_active(container: &Arc<ServerContainer>, ctx: &SocketContext) -> bool {
    let Some(token) = ctx.session_token.as_deref() else {
        return false;
    };
    match container.auth.is_session_active(token).await {
        Ok(active) => active,
        Err(error) => {
            tracing::error!(user_id = ctx.user_id, "session recheck failed: {error:?}");
            false
        }
    }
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
        ClientMessage::JoinVoiceChannel { channel_id } => (
            container.audio.on_join_voice_channel(ctx, channel_id).await,
            false,
        ),
        ClientMessage::LeaveVoiceChannel {} => {
            container.audio.on_leave_voice_channel(ctx);
            (vec![], false)
        }
        ClientMessage::ListGuilds {} => (container.guilds.on_list_guilds(ctx).await, false),
        ClientMessage::CreateGuild { name } => {
            (container.guilds.on_create_guild(ctx, &name).await, false)
        }
        ClientMessage::JoinGuild { code } => {
            (container.guilds.on_join_guild(ctx, &code).await, false)
        }
        ClientMessage::ListGuildMembers { guild_id } => {
            (container.guilds.on_list_members(ctx, guild_id).await, false)
        }
        ClientMessage::RenameGuild { guild_id, name } => (
            container.guilds.on_rename_guild(ctx, guild_id, &name).await,
            false,
        ),
        ClientMessage::LeaveGuild { guild_id } => {
            (container.guilds.on_leave_guild(ctx, guild_id).await, false)
        }
        ClientMessage::CreateInvite { guild_id } => (
            container.guilds.on_create_invite(ctx, guild_id).await,
            false,
        ),
        ClientMessage::ListInvites { guild_id } => {
            (container.guilds.on_list_invites(ctx, guild_id).await, false)
        }
        ClientMessage::RevokeInvite { invite_id } => (
            container.guilds.on_revoke_invite(ctx, invite_id).await,
            false,
        ),
        ClientMessage::ListChannels { guild_id } => (
            container.channels.on_list_channels(ctx, guild_id).await,
            false,
        ),
        ClientMessage::CreateChannel {
            guild_id,
            name,
            channel_type,
        } => (
            container
                .channels
                .on_create_channel(ctx, guild_id, &name, channel_type)
                .await,
            false,
        ),
        ClientMessage::RenameChannel { channel_id, name } => (
            container
                .channels
                .on_rename_channel(ctx, channel_id, &name)
                .await,
            false,
        ),
        ClientMessage::DeleteChannel { channel_id } => (
            container.channels.on_delete_channel(ctx, channel_id).await,
            false,
        ),
        ClientMessage::SubscribeChannel { channel_id } => {
            (container.chat.on_subscribe(ctx, channel_id).await, false)
        }
        ClientMessage::UnsubscribeChannel { channel_id } => {
            (container.chat.on_unsubscribe(ctx, channel_id).await, false)
        }
        ClientMessage::SendChatMessage {
            channel_id,
            request_id,
            text,
        } => (
            container
                .chat
                .on_send(ctx, channel_id, &request_id, &text)
                .await,
            false,
        ),
        ClientMessage::LoadChannelHistory {
            channel_id,
            before_id,
            after_id,
            limit,
        } => (
            container
                .chat
                .on_history(ctx, channel_id, before_id, after_id, limit)
                .await,
            false,
        ),
        ClientMessage::Mute { muted } => {
            container.audio.on_mute(ctx.user_id, muted);
            (vec![], false)
        }
        // После logout сессия отозвана, соединение закрывается.
        ClientMessage::Logout {} => {
            container.auth.on_logout(ctx.session_token.as_deref()).await;
            (vec![], true)
        }
        // Смена пароля: отзыв всех сессий выполняется сервисом;
        // сокет закрывается с подтверждением, требуется повторный вход.
        ClientMessage::ChangePassword {
            current_password,
            new_password,
        } => match ctx.session_token.as_deref() {
            Some(token) => {
                match container
                    .auth
                    .on_change_password(token, &current_password, &new_password)
                    .await
                {
                    Ok(()) => (vec![ServerMessage::PasswordChanged {}], true),
                    Err(code) => (
                        vec![ServerMessage::Error {
                            code,
                            request_id: None,
                        }],
                        false,
                    ),
                }
            }
            // Сессия аутентифицированного соединения всегда имеет токен;
            // ветка защитная.
            None => (
                vec![ServerMessage::Error {
                    code: ErrorCode::Unauthenticated,
                    request_id: None,
                }],
                true,
            ),
        },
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
/// если это текущее соединение пользователя, очистить голосовое
/// состояние и подписки чата (рассылка пользователю прекращается).
fn detach_connection(container: &Arc<ServerContainer>, connection: &Connection, user_id: u64) {
    if container.connections.remove(user_id, connection.generation) {
        container.voice.remove_user(user_id);
        container.chat_subscriptions.remove_user(user_id);
    }
}

fn text_message(msg: ServerMessage) -> Message {
    Message::Text(serde_json::to_string(&msg).expect("serialize").into())
}

fn error_message(code: ErrorCode) -> Message {
    text_message(ServerMessage::Error {
        code,
        request_id: None,
    })
}

async fn send_error(ws: &mut WebSocket, code: ErrorCode) {
    let _ = ws.send(error_message(code)).await;
}
