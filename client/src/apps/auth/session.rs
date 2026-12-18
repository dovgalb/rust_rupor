//! Управление сессиями: внешний цикл ожидания подключения и жизненный
//! цикл одной WebSocket-сессии.
//!
//! Сессия: аутентификация первым сообщением → цикл событий соединения,
//! команд UI и закодированных кадров → очистка состояния. Токен живёт
//! во внутреннем состоянии как пара с адресом сервера и в UI не
//! попадает: переподключение возможно только по действующему токену
//! к исходному адресу. Обработчики голосового звонка и каналов
//! вынесены в соответствующие приложения; здесь только маршрутизация,
//! автовход по сохранённым учётным данным ([`auto_login`]) и итоги
//! сессии ([`SessionEnd`]).

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedReceiver;

use protocol::{ClientMessage, ServerMessage, PROTOCOL_VERSION};

use super::handlers as auth_handlers;
use crate::apps::audio as audio_app;
use crate::apps::audio::AudioController;
use crate::apps::auth::models::SavedCredentials;
use crate::apps::auth::repositories::CredentialsRepository;
use crate::apps::channels::{commands, events};
use crate::apps::chat::handlers::{commands as chat_commands, events as chat_events};
use crate::apps::guilds::{commands as guild_commands, events as guild_events};
use crate::infrastructure::session::NetSession;
use crate::infrastructure::state::{ActiveCall, StateStore, UiCommand};
use crate::infrastructure::transport::{TransportEvent, TransportFactory};

/// Причина завершения сессии: определяет итоговое состояние
/// (что очищается) и статусную строку.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// Обрыв соединения: личность и токен сохранены, переподключение
    /// по токену к исходному адресу возможно.
    Disconnect,
    /// Пользователь вышел: личность и токен очищены, сохранённые
    /// учётные данные забыты, экран входа.
    Logout,
    /// Токен недействителен или истёк: личность и токен очищены,
    /// экран входа без цикла повторов.
    Invalid,
    /// Пароль изменён: все сессии отозваны, сохранённые учётные
    /// данные забыты, требуется повторный вход.
    PasswordChanged,
    /// Сокет вытеснен другим входом: токен действителен (не отозван),
    /// переподключение возможно как явное действие пользователя.
    Replaced,
}

/// Зависимости сетевого цикла: состояние, транспорт, управление звуком,
/// сохранённые учётные данные.
pub struct SessionDeps {
    /// Разделяемое состояние (изменения — сетевой поток, снимок — UI).
    pub state: Arc<StateStore>,
    /// Фабрика транспорта: тесты подменяют соединение.
    pub transport: TransportFactory,
    /// Управление аудиосессией: тесты подменяют CPAL.
    pub audio: Arc<dyn AudioController>,
    /// Сохранённые учётные данные: автовход при запуске, сохранение
    /// при входе с «Запомнить пароль», очистка при выходе и смене
    /// пароля.
    pub credentials: Arc<dyn CredentialsRepository>,
}

/// Внешний цикл: автовход при запуске, затем ожидание команды
/// подключения. Завершается, когда UI закрыл канал команд.
pub async fn run(mut cmd_rx: UnboundedReceiver<UiCommand>, deps: SessionDeps) {
    // Автовход: сохранённые учётные данные подключаются сразу,
    // без команды UI (экран входа виден только пока идёт попытка).
    auto_login(&mut cmd_rx, &deps).await;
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
                remember,
            } => {
                let hint = CredHint {
                    username: username.clone(),
                    password: password.clone(),
                    remember,
                };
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
                run_session(&mut cmd_rx, &deps, server, first, Some(&hint)).await;
            }
            UiCommand::Reconnect => {
                // Токен и адрес исходной сессии — во внутреннем
                // состоянии (пара «адрес, выдавший токен»); UI их
                // не передаёт. Смена адреса в форме входа токен
                // прежнего сервера не отправляет.
                let (server, token) = deps.state.read(|st| (st.server.clone(), st.token.clone()));
                match token {
                    Some(token) => {
                        let first = ClientMessage::Auth {
                            token,
                            version: PROTOCOL_VERSION,
                        };
                        run_session(&mut cmd_rx, &deps, server, first, None).await;
                    }
                    None => {
                        deps.state.update(|st| {
                            st.error = Some("Сессия недействительна, войдите заново".into());
                        });
                    }
                }
            }
            _ => unreachable!("filtered above"),
        }
    }
}

/// Учётные данные команды подключения для итога успешной
/// авторизации: при `remember` сохраняются для автовхода, иначе
/// сохранённые данные удаляются (вход в другой аккаунт без
/// запоминания не должен автоматически входить в прежний).
struct CredHint {
    username: String,
    password: String,
    remember: bool,
}

/// Автовход при запуске: сохранённые учётные данные подключаются
/// без команды UI. Ошибка файла учётных данных (повреждение, чужая
/// версия) не фатальна: показана в статусе, вход — вручную.
async fn auto_login(cmd_rx: &mut UnboundedReceiver<UiCommand>, deps: &SessionDeps) {
    match deps.credentials.load() {
        Ok(Some(creds)) => {
            let hint = CredHint {
                username: creds.username.clone(),
                password: creds.password.clone(),
                remember: true,
            };
            let first = ClientMessage::Login {
                username: creds.username,
                password: creds.password,
                version: PROTOCOL_VERSION,
            };
            run_session(cmd_rx, deps, creds.server, first, Some(&hint)).await;
        }
        Ok(None) => {}
        Err(e) => {
            deps.state.update(|st| {
                st.error = Some(format!("Сохранённые учётные данные не загружены: {e}"));
            });
        }
    }
}

/// Одна сессия: аутентификация → цикл сообщений до завершения → итоги.
/// `cred_hint` — учётные данные команды подключения (для сохранения
/// при успешной авторизации); `None` — переподключение по токену.
async fn run_session(
    cmd_rx: &mut UnboundedReceiver<UiCommand>,
    deps: &SessionDeps,
    server: String,
    first: ClientMessage,
    cred_hint: Option<&CredHint>,
) {
    // 1. Соединение. Форма входа заблокирована, пока идёт попытка.
    deps.state.update(|st| {
        st.connecting = true;
        st.error = None;
        st.status = String::new();
    });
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

    // 3. Цикл сессии. Завершение — с причиной ([`SessionEnd`]).
    let mut end = None;
    while end.is_none() {
        // Борроу по непересекающимся полям: событие соединения и кадр
        // из аудиокольца должны сосуществовать в одном select.
        tokio::select! {
            event = session.transport.next_event() => {
                end = on_transport_event(&mut session, event, &server, cred_hint, deps).await;
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        end = handle_ui_command(&mut session, cmd, deps).await;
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
    let end = end.unwrap_or(SessionEnd::Disconnect);
    eprintln!("[ws] сессия завершена: {end:?}");

    // 4. Итоги сессии: звук выключен, состояние — по причине
    // завершения (кто очищается, какой статус показать).
    deps.audio.stop();
    deps.state.update(|st| {
        st.connected = false;
        st.connecting = false;
        st.call = None;
        st.speaking.clear();
        // Состояние сообществ привязано к сессии: после завершения
        // список актуализируется новым запросом при переподключении.
        st.guilds.clear();
        st.selected_guild = None;
        st.guild_members.clear();
        st.guild_invites.clear();
        st.last_invite_code = None;
        st.channels.clear();
        st.selected_channel = None;
        match end {
            SessionEnd::Logout => {
                // Разлогин: возвращаемся на экран авторизации.
                st.identity = None;
                st.token = None;
                st.status = "Вы вышли из системы".into();
                // Чат привязан к аккаунту: история и черновики
                // очищаются полностью.
                st.chat.reset();
            }
            SessionEnd::Invalid => {
                // Токен недействителен: очистка и экран входа,
                // переподключение невозможно (без цикла повторов).
                // Сохранённые учётные данные остаются: пароль ещё
                // действителен, автовход повторит попытку.
                st.identity = None;
                st.token = None;
                st.status = "Сессия завершена, войдите заново".into();
                st.chat.reset();
            }
            SessionEnd::PasswordChanged => {
                // Все сессии отозваны сменой пароля: экран входа.
                // Прежний пароль не действителен: сохранённые данные
                // удаляются (после повторного входа с «Запомнить
                // пароль» сохраняется новый).
                st.identity = None;
                st.token = None;
                st.status = "Пароль изменён, войдите заново".into();
                st.chat.reset();
            }
            SessionEnd::Replaced => {
                // Вытеснение сокета: токен действителен, но соединение
                // занято другим устройством. Возврат — явное
                // действие («Переподключиться» на основном экране).
                st.status = "Выполнен вход с другого устройства".into();
                // Чат сохраняется для восстановления: незавершённые
                // отправки доступны для повторения.
                st.chat
                    .on_session_interrupted("Соединение прервано, повторите отправку");
            }
            SessionEnd::Disconnect => {
                // Обрыв: личность и токен сохранены, переподключение
                // по токену к исходному адресу возможно.
                st.status = "Соединение потеряно".into();
                // Чат сохраняется для восстановления: повторный выбор
                // комнаты догружает пропуски по курсору ID.
                st.chat
                    .on_session_interrupted("Соединение потеряно, повторите отправку");
            }
        }
    });

    // Учётные данные по итогу сессии: выход и смена пароля забывают
    // пароль на этом компьютере; обрыв, вытеснение и недействительный
    // токен его сохраняют (пароль ещё действителен — автовход
    // повторит попытку при следующем запуске).
    match end {
        SessionEnd::Logout | SessionEnd::PasswordChanged => clear_credentials(deps),
        SessionEnd::Disconnect | SessionEnd::Replaced | SessionEnd::Invalid => {}
    }
}

/// Сохранить учётные данные при успешной авторизации: при `remember`
/// — для автовхода, иначе удалить сохранённые (вход в другой аккаунт
/// без запоминания не должен автоматически входить в прежний).
/// Ошибка хранения не фатальна: показана в статусе.
fn apply_credentials(deps: &SessionDeps, server: &str, hint: &CredHint) {
    let result = if hint.remember {
        deps.credentials.save(&SavedCredentials::new(
            server,
            &hint.username,
            &hint.password,
        ))
    } else {
        deps.credentials.clear()
    };
    if let Err(e) = result {
        deps.state.update(|st| {
            st.status = format!("Не удалось сохранить учётные данные: {e}");
        });
    }
}

/// Забыть сохранённые учётные данные на этом компьютере (выход из
/// аккаунта, смена пароля). Ошибка не фатальна: показана в статусе.
fn clear_credentials(deps: &SessionDeps) {
    if let Err(e) = deps.credentials.clear() {
        deps.state.update(|st| {
            st.status = format!("Не удалось удалить сохранённые учётные данные: {e}");
        });
    }
}

/// Обработать событие соединения. `Some(reason)` — сессия завершена.
async fn on_transport_event(
    session: &mut NetSession,
    event: TransportEvent,
    server: &str,
    cred_hint: Option<&CredHint>,
    deps: &SessionDeps,
) -> Option<SessionEnd> {
    match event {
        TransportEvent::Text(text) => {
            match serde_json::from_str::<ServerMessage>(text.as_str()) {
                Ok(msg) => on_server_message(session, msg, server, cred_hint, deps).await,
                // Мусор вместо JSON: игнорируем, соединение живо.
                Err(_) => None,
            }
        }
        TransportEvent::Binary(data) => {
            audio_app::handlers::on_binary_frame(&data, deps);
            None
        }
        TransportEvent::Closed => Some(SessionEnd::Disconnect),
    }
}

/// Сообщения сервера внутри сессии: авторизация — приложение auth,
/// комнаты — приложение channels. `Some(reason)` — сессия завершена.
async fn on_server_message(
    session: &mut NetSession,
    msg: ServerMessage,
    server: &str,
    cred_hint: Option<&CredHint>,
    deps: &SessionDeps,
) -> Option<SessionEnd> {
    match msg {
        ServerMessage::Ready {
            token,
            user_id,
            username,
        } => {
            auth_handlers::on_ready(server, token, user_id, username, deps);
            // Учётные данные команды подключения: сохранить для
            // автовхода или забыть (итог «Запомнить пароль»).
            if let Some(hint) = cred_hint {
                apply_credentials(deps, server, hint);
            }
            // Список своих серверов запрашивается после каждой успешной
            // авторизации (первый вход и переподключение по токену).
            guild_commands::list_guilds(session).await;
            None
        }
        ServerMessage::Error { code, request_id } => match request_id {
            // Ошибка привязана к запросу отправки чата: сообщение
            // помечается неудачей (повтор доступен). Глобальная
            // ошибка не выставляется: она видна в переписке.
            Some(request_id) => {
                chat_events::on_chat_error(deps, code, &request_id);
                None
            }
            None => auth_handlers::on_error(code, deps),
        },
        ServerMessage::VoiceChannelState {
            channel_id,
            guild_id,
            name,
            members,
        } => {
            events::on_voice_channel_state(
                session,
                ActiveCall {
                    channel_id,
                    guild_id,
                    name,
                    members,
                },
                deps,
            );
            None
        }
        ServerMessage::VoicePeerJoined { channel_id, member } => {
            events::on_voice_peer_joined(deps, channel_id, member);
            None
        }
        ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        } => {
            events::on_voice_peer_left(deps, channel_id, user_id);
            None
        }
        ServerMessage::VoicePeerMuted {
            channel_id,
            user_id,
            muted,
        } => {
            events::on_voice_peer_muted(deps, channel_id, user_id, muted);
            None
        }
        ServerMessage::PasswordChanged {} => {
            // Смена пароля выполнена: сервер отозвал все сессии и
            // закрывает соединение. Требуется повторный вход.
            Some(SessionEnd::PasswordChanged)
        }
        ServerMessage::GuildList { guilds } => {
            guild_events::on_guild_list(deps, guilds);
            None
        }
        ServerMessage::GuildCreated { guild } => {
            guild_events::on_guild_created(deps, guild);
            None
        }
        ServerMessage::GuildJoined { guild } => {
            guild_events::on_guild_joined(deps, guild);
            None
        }
        ServerMessage::GuildLeft { guild_id } => {
            guild_events::on_guild_left(deps, guild_id);
            None
        }
        ServerMessage::GuildRenamed { guild_id, name } => {
            guild_events::on_guild_renamed(deps, guild_id, name);
            None
        }
        ServerMessage::GuildMemberJoined { guild_id, member } => {
            guild_events::on_guild_member_joined(deps, guild_id, member);
            None
        }
        ServerMessage::GuildMemberLeft { guild_id, user_id } => {
            guild_events::on_guild_member_left(deps, guild_id, user_id);
            None
        }
        ServerMessage::GuildMembers { guild_id, members } => {
            guild_events::on_guild_members(deps, guild_id, members);
            None
        }
        ServerMessage::InviteCreated {
            guild_id,
            invite_id,
            code,
            expires_at,
        } => {
            guild_events::on_invite_created(deps, guild_id, invite_id, code, expires_at);
            None
        }
        ServerMessage::InviteList { guild_id, invites } => {
            guild_events::on_invite_list(deps, guild_id, invites);
            None
        }
        ServerMessage::InviteRevoked { invite_id } => {
            guild_events::on_invite_revoked(deps, invite_id);
            None
        }
        ServerMessage::ChannelList { guild_id, channels } => {
            events::on_channel_list(session, deps, guild_id, channels).await;
            None
        }
        ServerMessage::ChannelCreated { channel } => {
            events::on_channel_created(deps, channel);
            None
        }
        ServerMessage::ChannelRenamed {
            guild_id,
            channel_id,
            name,
        } => {
            events::on_channel_renamed(deps, guild_id, channel_id, name);
            None
        }
        ServerMessage::ChannelDeleted {
            guild_id,
            channel_id,
        } => {
            events::on_channel_deleted(session, deps, guild_id, channel_id).await;
            None
        }
        // События текстового чата: обработчики приложения чата.
        // Подписка запускает загрузку истории, страница истории
        // сливается в состояние, подтверждение и рассылка согласуют
        // pending. Сессия не прерывается ни одним из них.
        ServerMessage::ChannelSubscribed { channel_id, .. } => {
            chat_events::on_channel_subscribed(session, deps, channel_id).await;
            None
        }
        ServerMessage::ChannelHistory {
            channel_id,
            messages,
        } => {
            chat_events::on_channel_history(session, deps, channel_id, messages).await;
            None
        }
        ServerMessage::ChatMessageSent {
            request_id,
            message,
        } => {
            chat_events::on_chat_message_sent(deps, &request_id, message);
            None
        }
        ServerMessage::ChatMessagePosted { message } => {
            chat_events::on_chat_message_posted(deps, message);
            None
        }
    }
}

/// Команда из UI. `Some(reason)` — сессия завершена (logout).
async fn handle_ui_command(
    session: &mut NetSession,
    cmd: UiCommand,
    deps: &SessionDeps,
) -> Option<SessionEnd> {
    match cmd {
        UiCommand::JoinVoiceChannel { channel_id } => {
            commands::join_voice_channel(session, channel_id).await;
            None
        }
        UiCommand::LeaveVoiceChannel => {
            commands::leave_voice_channel(session, deps).await;
            None
        }
        UiCommand::SetMuted(muted) => {
            audio_app::handlers::set_muted(session, muted, deps).await;
            None
        }
        UiCommand::ListGuilds => {
            guild_commands::list_guilds(session).await;
            None
        }
        UiCommand::CreateGuild { name } => {
            guild_commands::create_guild(session, name).await;
            None
        }
        UiCommand::JoinGuild { code } => {
            guild_commands::join_guild(session, code).await;
            None
        }
        UiCommand::SelectGuild { guild_id } => {
            guild_commands::select_guild(session, deps, guild_id).await;
            None
        }
        UiCommand::RenameGuild { guild_id, name } => {
            guild_commands::rename_guild(session, guild_id, name).await;
            None
        }
        UiCommand::LeaveGuild { guild_id } => {
            guild_commands::leave_guild(session, guild_id).await;
            None
        }
        UiCommand::CreateInvite { guild_id } => {
            guild_commands::create_invite(session, guild_id).await;
            None
        }
        UiCommand::RevokeInvite { invite_id } => {
            guild_commands::revoke_invite(session, invite_id).await;
            None
        }
        UiCommand::SelectChannel { channel_id } => {
            commands::select_channel(session, deps, channel_id).await;
            None
        }
        UiCommand::CreateChannel {
            guild_id,
            name,
            channel_type,
        } => {
            commands::create_channel(session, guild_id, name, channel_type).await;
            None
        }
        UiCommand::RenameChannel { channel_id, name } => {
            commands::rename_channel(session, channel_id, name).await;
            None
        }
        UiCommand::DeleteChannel { channel_id } => {
            commands::delete_channel(session, channel_id).await;
            None
        }
        UiCommand::SendChatMessage {
            channel_id,
            request_id,
            text,
        } => {
            chat_commands::send_chat_message(session, deps, channel_id, &request_id, &text).await;
            None
        }
        UiCommand::UpdateDraft { channel_id, text } => {
            chat_commands::update_draft(deps, channel_id, text);
            None
        }
        UiCommand::LoadOlderMessages => {
            chat_commands::load_older_messages(session, deps).await;
            None
        }
        UiCommand::ChangePassword {
            current_password,
            new_password,
        } => {
            auth_handlers::change_password(session, &current_password, &new_password).await;
            None
        }
        UiCommand::Logout => {
            let _ = session.send_message(&ClientMessage::Logout {}).await;
            Some(SessionEnd::Logout)
        }
        // Команды подключения игнорируются внутри сессии.
        UiCommand::Connect { .. } | UiCommand::Reconnect => {
            deps.state.update(|st| st.status = "Уже подключено".into());
            None
        }
    }
}

/// Показать ошибку подключения и вернуть UI в состояние «офлайн».
fn fail(deps: &SessionDeps, text: &str) {
    deps.state.update(|st| {
        st.connected = false;
        st.connecting = false;
        st.error = Some(text.into());
        st.status = String::new();
    });
}
