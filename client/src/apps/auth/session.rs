//! Управление сессиями: внешний цикл ожидания подключения и жизненный
//! цикл одной WebSocket-сессии.
//!
//! Сессия: аутентификация первым сообщением → цикл событий соединения,
//! команд UI и закодированных кадров → очистка состояния. Токен живёт
//! во внутреннем состоянии и в UI не попадает; переподключение выполняется
//! по нему же. Обработчики комнат и голоса вынесены в соответствующие
//! приложения; здесь только маршрутизация и итоги сессии.

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedReceiver;

use protocol::{ClientMessage, ServerMessage, PROTOCOL_VERSION};

use super::handlers as auth_handlers;
use crate::apps::audio as audio_app;
use crate::apps::audio::AudioController;
use crate::apps::channels::{commands, events};
use crate::infrastructure::session::NetSession;
use crate::infrastructure::state::{StateStore, UiCommand};
use crate::infrastructure::transport::{TransportEvent, TransportFactory};

/// Зависимости сетевого цикла: состояние, транспорт, управление звуком.
pub struct SessionDeps {
    /// Разделяемое состояние (изменения — сетевой поток, снимок — UI).
    pub state: Arc<StateStore>,
    /// Фабрика транспорта: тесты подменяют соединение.
    pub transport: TransportFactory,
    /// Управление аудиосессией: тесты подменяют CPAL.
    pub audio: Arc<dyn AudioController>,
}

/// Внешний цикл: ждёт команду подключения и запускает сессию.
/// Завершается, когда UI закрыл канал команд.
pub async fn run(mut cmd_rx: UnboundedReceiver<UiCommand>, deps: SessionDeps) {
    loop {
        // Пока мы офлайн, значимы только Connect/Reconnect.
        let cmd = loop {
            match cmd_rx.recv().await {
                Some(cmd @ (UiCommand::Connect { .. } | UiCommand::Reconnect)) => break cmd,
                Some(_) => continue,
                None => return, // UI завершил работу
            }
        };
        match cmd {
            UiCommand::Connect {
                server,
                username,
                password,
                register,
            } => {
                let first = if register {
                    ClientMessage::Register {
                        username,
                        password,
                        version: PROTOCOL_VERSION,
                    }
                } else {
                    ClientMessage::Login {
                        username,
                        password,
                        version: PROTOCOL_VERSION,
                    }
                };
                run_session(&mut cmd_rx, &deps, server, first).await;
            }
            UiCommand::Reconnect => {
                // Токен и адрес последней сессии — во внутреннем
                // состоянии; UI их не передаёт.
                let (server, token) = deps.state.read(|st| (st.server.clone(), st.token.clone()));
                match token {
                    Some(token) => {
                        let first = ClientMessage::Auth {
                            token,
                            version: PROTOCOL_VERSION,
                        };
                        run_session(&mut cmd_rx, &deps, server, first).await;
                    }
                    None => {
                        deps.state.update(|st| {
                            st.error = Some("Сессия истекла, войдите заново".into());
                        });
                    }
                }
            }
            _ => unreachable!("filtered above"),
        }
    }
}

/// Одна сессия: аутентификация → цикл сообщений до обрыва → итоги.
async fn run_session(
    cmd_rx: &mut UnboundedReceiver<UiCommand>,
    deps: &SessionDeps,
    server: String,
    first: ClientMessage,
) {
    // Адрес запоминается: используется переподключением.
    deps.state.update(|st| st.server = server.clone());

    // 1. Соединение.
    let transport = match (deps.transport)(&server).await {
        Ok(transport) => transport,
        Err(e) => {
            fail(deps, &e.to_string());
            return;
        }
    };

    // 2. Первое сообщение — аутентификация.
    let mut session = NetSession::new(transport);
    if session.send_message(&first).await.is_err() {
        fail(deps, "соединение закрыто при отправке запроса");
        return;
    }

    // 3. Цикл сессии.
    let mut disconnected = false;
    while !disconnected {
        // Борроу по непересекающимся полям: событие соединения и кадр
        // из аудиокольца должны сосуществовать в одном select.
        tokio::select! {
            event = session.transport.next_event() => {
                disconnected = on_transport_event(&mut session, event, deps).await;
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        if handle_ui_command(&mut session, cmd, deps).await {
                            disconnected = true;
                        }
                    }
                    None => return, // UI завершил работу
                }
            }
            frame = session.frames_rx.recv() => {
                if let Some(frame) = frame {
                    audio_app::handlers::send_encoded_frame(&mut session, frame, deps).await;
                }
            }
        }
    }

    // 4. Итоги сессии: звук выключен, состояние очищено.
    deps.audio.stop();
    let logout = session.logout_requested();
    deps.state.update(|st| {
        st.connected = false;
        st.room = None;
        st.speaking.clear();
        if logout {
            // Разлогин: возвращаемся на экран авторизации.
            st.identity = None;
            st.token = None;
            st.status = "Вы вышли из системы".into();
        } else {
            st.status = "Соединение потеряно".into();
        }
    });
}

/// Обработать событие соединения. Возвращает «соединение завершено».
async fn on_transport_event(
    session: &mut NetSession,
    event: TransportEvent,
    deps: &SessionDeps,
) -> bool {
    match event {
        TransportEvent::Text(text) => {
            match serde_json::from_str::<ServerMessage>(text.as_str()) {
                Ok(msg) => on_server_message(session, msg, deps).await,
                // Мусор вместо JSON: игнорируем, соединение живо.
                Err(_) => false,
            }
        }
        TransportEvent::Binary(data) => {
            audio_app::handlers::on_binary_frame(&data, deps);
            false
        }
        TransportEvent::Closed => true,
    }
}

/// Сообщения сервера внутри сессии: авторизация — приложение auth,
/// комнаты — приложение channels. Возвращает «соединение завершено».
async fn on_server_message(
    session: &mut NetSession,
    msg: ServerMessage,
    deps: &SessionDeps,
) -> bool {
    match msg {
        ServerMessage::Ready {
            token,
            user_id,
            username,
        } => {
            auth_handlers::on_ready(token, user_id, username, deps);
            false
        }
        ServerMessage::Error { code } => auth_handlers::on_error(code, deps),
        ServerMessage::RoomState { room, members } => {
            events::on_room_state(session, room, members, deps);
            false
        }
        ServerMessage::PeerJoined { member } => {
            events::on_peer_joined(deps, member);
            false
        }
        ServerMessage::PeerLeft { user_id } => {
            events::on_peer_left(deps, user_id);
            false
        }
        ServerMessage::PeerMuted { user_id, muted } => {
            events::on_peer_muted(deps, user_id, muted);
            false
        }
    }
}

/// Команда из UI. Возвращает «соединение завершено» (logout).
async fn handle_ui_command(session: &mut NetSession, cmd: UiCommand, deps: &SessionDeps) -> bool {
    match cmd {
        UiCommand::CreateRoom { name } => {
            commands::create_room(session, name).await;
            false
        }
        UiCommand::JoinRoom { code } => {
            commands::join_room(session, code).await;
            false
        }
        UiCommand::LeaveRoom => {
            commands::leave_room(session, deps).await;
            false
        }
        UiCommand::SetMuted(muted) => {
            audio_app::handlers::set_muted(session, muted, deps).await;
            false
        }
        UiCommand::Logout => {
            session.request_logout();
            let _ = session.send_message(&ClientMessage::Logout {}).await;
            true
        }
        // Команды подключения игнорируются внутри сессии.
        UiCommand::Connect { .. } | UiCommand::Reconnect => {
            deps.state.update(|st| st.status = "Уже подключено".into());
            false
        }
    }
}

/// Показать ошибку подключения и вернуть UI в состояние «офлайн».
fn fail(deps: &SessionDeps, text: &str) {
    deps.state.update(|st| {
        st.connected = false;
        st.error = Some(text.into());
        st.status = String::new();
    });
}
