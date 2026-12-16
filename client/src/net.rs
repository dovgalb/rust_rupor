//! Сетевой поток клиента: WebSocket-сессия, комнаты, пересылка аудио.
//!
//! Один выделенный поток со своим tokio-рантаймом. UI общается с ним
//! командами ([UiCommand], unbounded-канал) и читает состояние
//! ([NetState] под мьютексом). Аудиокадры идут через rtrb-кольца
//! аудиоподсистемы: энкодер → `frames_rx` → WebSocket, и обратно
//! WebSocket → события миксера.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use protocol::{frame, ClientMessage, ErrorCode, ServerMessage, PROTOCOL_VERSION};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

use crate::audio::streams::{AudioEvent, AudioSession};
use crate::state::{Identity, MemberView, NetState, RoomView, UiCommand};

/// Тип `egui::Context` для перерисовки из сетевого потока.
type EguiContext = eframe::egui::Context;

/// Таймаут установки соединения и ожидания `ready`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Тип WebSocket-сессии клиента.
type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Handle сетевого потока для UI.
pub struct NetHandle {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<UiCommand>,
}

impl NetHandle {
    /// Отправить команду (неблокируется; при мёртвом потоке — игнор).
    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Handle без сетевого потока: приёмник сразу умирает,
    /// команды никуда не доставляются. Только для тестов UI.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        drop(cmd_rx);
        Self { cmd_tx }
    }
}

/// Запустить сетевой поток в отдельном потоке со своим рантаймом.
pub fn spawn_net(state: Arc<Mutex<NetState>>, repaint: EguiContext) -> NetHandle {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("rupor-net".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(run(cmd_rx, state, repaint));
        })
        .expect("spawn net thread");
    NetHandle { cmd_tx }
}

/// Внешний цикл: ждёт команду подключения и запускает сессию.
async fn run(
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    state: Arc<Mutex<NetState>>,
    repaint: EguiContext,
) {
    loop {
        // Пока мы офлайн, значимы только Connect/Reconnect.
        let cmd = loop {
            match cmd_rx.recv().await {
                Some(cmd @ (UiCommand::Connect { .. } | UiCommand::Reconnect { .. })) => {
                    break cmd;
                }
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
                run_session(&mut cmd_rx, &state, &repaint, server, first).await;
            }
            UiCommand::Reconnect { server, token } => {
                let first = ClientMessage::Auth {
                    token,
                    version: PROTOCOL_VERSION,
                };
                run_session(&mut cmd_rx, &state, &repaint, server, first).await;
            }
            _ => unreachable!("filtered above"),
        }
    }
}

/// Контекст одной WebSocket-сессии.
struct Session {
    ws: WsStream,
    /// Sender закодированных кадров: клонируется в аудиосессию.
    frames_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    /// Receiver закодированных кадров от аудиоподсистемы.
    frames_rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    /// Канал событий миксера (создаётся вместе с аудиосессией).
    events_tx: Option<std::sync::mpsc::Sender<AudioEvent>>,
    audio: Option<AudioSession>,
    mute_flag: Option<Arc<AtomicBool>>,
    /// Токен для переподключения (предъявленный при auth или новый).
    reconnect_token: Option<String>,
    /// Запрошен ли logout (отличие «разлогин» от «обрыв»).
    logout_requested: bool,
}

/// Одна сессия: аутентификация → цикл сообщений до обрыва.
async fn run_session(
    cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    state: &Arc<Mutex<NetState>>,
    repaint: &EguiContext,
    server: String,
    first: ClientMessage,
) {
    // Токен, предъявленный клиентом: нужен для logout и переподключения.
    let presented_token = match &first {
        ClientMessage::Auth { token, .. } => Some(token.clone()),
        _ => None,
    };

    // 1. Соединение.
    let mut ws = match tokio::time::timeout(CONNECT_TIMEOUT, connect_async(&server)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            fail(state, repaint, &format!("не удалось подключиться: {e}"));
            return;
        }
        Err(_) => {
            fail(state, repaint, "таймаут подключения к серверу");
            return;
        }
    };

    // 2. Первое сообщение — аутентификация.
    let first_json = serde_json::to_string(&first).expect("serialize");
    if ws.send(Message::text(first_json)).await.is_err() {
        fail(state, repaint, "соединение закрыто при отправке запроса");
        return;
    }

    let (frames_tx, frames_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut session = Session {
        ws,
        frames_tx,
        frames_rx,
        events_tx: None,
        audio: None,
        mute_flag: None,
        reconnect_token: presented_token,
        logout_requested: false,
    };

    // 3. Цикл сессии.
    let mut disconnected = false;
    while !disconnected {
        tokio::select! {
            incoming = session.ws.next() => {
                disconnected = handle_incoming(&mut session, incoming, state, repaint).await;
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        if handle_ui_command(&mut session, cmd, state, repaint).await {
                            disconnected = true;
                        }
                    }
                    None => return, // UI завершил работу
                }
            }
            frame = session.frames_rx.recv() => {
                if let Some(frame) = frame {
                    send_audio_frame(&mut session, frame).await;
                }
            }
        }
    }

    // 4. Итоги сессии: очистка состояния.
    session.audio = None; // потоки cpal остановятся
    let mut st = state.lock().expect("net state lock");
    st.connected = false;
    st.room = None;
    st.speaking.clear();
    if session.logout_requested {
        // Разлогин: возвращаемся на экран авторизации.
        st.identity = None;
        st.token = None;
        st.status = "Вы вышли из системы".into();
    } else {
        st.status = "Соединение потеряно".into();
    }
    drop(st);
    repaint.request_repaint();
}

/// Обработать сообщение сервера. Возвращает «соединение завершено».
async fn handle_incoming(
    session: &mut Session,
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    state: &Arc<Mutex<NetState>>,
    repaint: &EguiContext,
) -> bool {
    match incoming {
        Some(Ok(Message::Text(text))) => {
            match serde_json::from_str::<ServerMessage>(text.as_str()) {
                Ok(msg) => handle_server_message(session, msg, state, repaint).await,
                Err(_) => {
                    // Мусор вместо JSON: игнорируем, соединение живо.
                    false
                }
            }
        }
        Some(Ok(Message::Binary(data))) => {
            handle_binary_frame(session, &data, state);
            false
        }
        Some(Ok(Message::Close(_))) | None => true,
        Some(Ok(_)) => false, // ping/pong и прочее игнорируем
        Some(Err(_)) => true,
    }
}

/// Сообщения сервера внутри сессии. Возвращает «соединение завершено».
async fn handle_server_message(
    session: &mut Session,
    msg: ServerMessage,
    state: &Arc<Mutex<NetState>>,
    repaint: &EguiContext,
) -> bool {
    match msg {
        ServerMessage::Ready {
            token,
            user_id,
            username,
        } => {
            if let Some(token) = token {
                // register/login: новая сессия, запоминаем токен.
                session.reconnect_token = Some(token);
            }
            let mut st = state.lock().expect("net state lock");
            st.connected = true;
            st.identity = Some(Identity { user_id, username });
            st.room = None;
            st.muted = false;
            st.error = None;
            st.speaking.clear();
            if session.reconnect_token.is_some() {
                st.token = session.reconnect_token.clone();
            }
            st.status = "Подключено".into();
            drop(st);
            repaint.request_repaint();
            false
        }
        ServerMessage::Error { code } => {
            let text = error_text(code);
            let mut st = state.lock().expect("net state lock");
            st.error = Some(text.into());
            drop(st);
            repaint.request_repaint();
            // Невалидная сессия: сервер закрывает сокет, ждём закрытия.
            code == ErrorCode::Unauthenticated
        }
        ServerMessage::RoomState { room, members } => {
            let mut st = state.lock().expect("net state lock");
            st.room = Some(RoomView {
                code: room.code,
                name: room.name,
                members: members
                    .into_iter()
                    .map(|m| MemberView {
                        user_id: m.user_id,
                        username: m.username,
                        muted: m.muted,
                    })
                    .collect(),
            });
            st.error = None;
            drop(st);

            // Смена комнаты: сброс миксера и (ре)запуск аудиосессии.
            if let Some(events_tx) = &session.events_tx {
                let _ = events_tx.send(AudioEvent::Reset);
            }
            if session.audio.is_none() {
                start_audio(session, state);
            }
            repaint.request_repaint();
            false
        }
        ServerMessage::PeerJoined { member } => {
            let mut st = state.lock().expect("net state lock");
            if let Some(room) = &mut st.room {
                if !room.members.iter().any(|m| m.user_id == member.user_id) {
                    room.members.push(MemberView {
                        user_id: member.user_id,
                        username: member.username,
                        muted: member.muted,
                    });
                }
            }
            drop(st);
            repaint.request_repaint();
            false
        }
        ServerMessage::PeerLeft { user_id } => {
            if let Some(events_tx) = &session.events_tx {
                let _ = events_tx.send(AudioEvent::PeerLeft { user_id });
            }
            let mut st = state.lock().expect("net state lock");
            if let Some(room) = &mut st.room {
                room.members.retain(|m| m.user_id != user_id);
            }
            st.speaking.remove(&user_id);
            drop(st);
            repaint.request_repaint();
            false
        }
        ServerMessage::PeerMuted { user_id, muted } => {
            let mut st = state.lock().expect("net state lock");
            if let Some(room) = &mut st.room {
                if let Some(member) = room.members.iter_mut().find(|m| m.user_id == user_id) {
                    member.muted = muted;
                }
            }
            drop(st);
            repaint.request_repaint();
            false
        }
    }
}

/// Бинарный кадр от сервера: подсветка «говорит» + передача миксеру.
fn handle_binary_frame(session: &mut Session, data: &[u8], state: &Arc<Mutex<NetState>>) {
    let Ok((user_id, _seq, payload)) = frame::parse_header(data) else {
        return; // битый кадр: молча отбрасываем
    };
    let own_id = state
        .lock()
        .expect("net state lock")
        .identity
        .as_ref()
        .map(|id| id.user_id);
    if Some(user_id) == own_id {
        return; // собственное эхо не воспроизводим
    }
    if let Some(events_tx) = &session.events_tx {
        let _ = events_tx.send(AudioEvent::Frame {
            user_id,
            packet: payload.to_vec(),
        });
    }
    let mut st = state.lock().expect("net state lock");
    st.speaking.insert(user_id, Instant::now());
    drop(st);
}

/// Команда из UI. Возвращает «соединение завершено» (logout).
async fn handle_ui_command(
    session: &mut Session,
    cmd: UiCommand,
    state: &Arc<Mutex<NetState>>,
    repaint: &EguiContext,
) -> bool {
    match cmd {
        UiCommand::CreateRoom { name } => {
            send_to_server(session, &ClientMessage::CreateRoom { name }).await;
            false
        }
        UiCommand::JoinRoom { code } => {
            send_to_server(session, &ClientMessage::JoinRoom { code }).await;
            false
        }
        UiCommand::LeaveRoom => {
            send_to_server(session, &ClientMessage::LeaveRoom {}).await;
            // Сервер на leave не отвечает: чистим состояние оптимистично.
            session.audio = None;
            session.events_tx = None;
            session.mute_flag = None;
            let mut st = state.lock().expect("net state lock");
            st.room = None;
            st.muted = false;
            st.speaking.clear();
            drop(st);
            repaint.request_repaint();
            false
        }
        UiCommand::SetMuted(muted) => {
            send_to_server(session, &ClientMessage::Mute { muted }).await;
            if let Some(flag) = &session.mute_flag {
                flag.store(muted, Ordering::Relaxed);
            }
            let mut st = state.lock().expect("net state lock");
            st.muted = muted;
            drop(st);
            repaint.request_repaint();
            false
        }
        UiCommand::Logout => {
            session.logout_requested = true;
            send_to_server(session, &ClientMessage::Logout {}).await;
            true
        }
        // Команды подключения игнорируются внутри сессии.
        UiCommand::Connect { .. } | UiCommand::Reconnect { .. } => {
            let mut st = state.lock().expect("net state lock");
            st.status = "Уже подключено".into();
            drop(st);
            repaint.request_repaint();
            false
        }
    }
}

/// Запустить аудиосессию при входе в комнату.
fn start_audio(session: &mut Session, state: &Arc<Mutex<NetState>>) {
    let Some(user_id) = state
        .lock()
        .expect("net state lock")
        .identity
        .as_ref()
        .map(|id| id.user_id)
    else {
        return;
    };
    let (events_tx, events_rx) = std::sync::mpsc::channel();
    match AudioSession::new(user_id, session.frames_tx.clone(), events_rx) {
        Ok(audio) => {
            session.mute_flag = Some(audio.mute_flag());
            session.events_tx = Some(events_tx);
            session.audio = Some(audio);
        }
        Err(e) => {
            // Аудио недоступно (нет устройств): текстовый протокол
            // продолжает работать, пользователь увидит статус.
            eprintln!("аудиосессия не запущена: {e}");
            let mut st = state.lock().expect("net state lock");
            st.status = format!("Аудио недоступно: {e}");
            drop(st);
        }
    }
}

/// Отправить кадр в сеть (в комнате, не mute).
async fn send_audio_frame(session: &mut Session, frame: Vec<u8>) {
    // Mute обрабатывается энкодером; здесь — отбрасывание вне комнаты
    // и гонка «кадр застал переключение mute».
    if session.audio.is_none() {
        return;
    }
    if let Some(flag) = &session.mute_flag {
        if flag.load(Ordering::Relaxed) {
            return;
        }
    }
    let _ = session.ws.send(Message::binary(frame)).await;
}

/// Отправить текстовое сообщение сервера.
async fn send_to_server(session: &mut Session, msg: &ClientMessage) {
    let json = serde_json::to_string(msg).expect("serialize");
    let _ = session.ws.send(Message::text(json)).await;
}

/// Показать ошибку и перерисовать UI.
fn fail(state: &Arc<Mutex<NetState>>, repaint: &EguiContext, text: &str) {
    let mut st = state.lock().expect("net state lock");
    st.connected = false;
    st.error = Some(text.into());
    st.status = String::new();
    drop(st);
    repaint.request_repaint();
}

/// Человекочитаемый текст кода ошибки сервера.
fn error_text(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Unauthenticated => "Сессия недействительна, войдите заново",
        ErrorCode::BadPassword => "Неверный username или пароль",
        ErrorCode::UsernameTaken => "Username уже занят",
        ErrorCode::InvalidUsername => "Username: 3–32 символа без управляющих символов",
        ErrorCode::InvalidPassword => "Пароль: минимум 8 символов",
        ErrorCode::RoomNotFound => "Комната с таким кодом не найдена",
        ErrorCode::RoomFull => "Комната заполнена (максимум 8 участников)",
        ErrorCode::InvalidRoomName => "Некорректное имя комнаты",
        ErrorCode::UnsupportedVersion => "Версия протокола не поддерживается сервером",
        ErrorCode::InvalidMessage => "Сервер отклонил сообщение",
        ErrorCode::Internal => "Внутренняя ошибка сервера",
    }
}
