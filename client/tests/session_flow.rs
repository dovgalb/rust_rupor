//! Сценарные тесты сетевого цикла клиента: транспорт-заглушка и
//! управление звуком-заглушка проверяют полный путь «команда UI →
//! сообщение серверу → событие сервера → состояние → звук».
//!
//! Цикл запускается настоящей сборкой [`client::di::ClientContainer::
//! with_dependencies`], поэтому тесты ловят ошибки маршрутизации
//! и итогов сессии, а не только чистые функции.

mod support;

use protocol::{frame, ClientMessage, ErrorCode, ServerMessage, VoiceMember};
use support::{failing_factory, Harness};

use client::apps::auth::models::SavedCredentials;
use client::infrastructure::state::{Identity, Screen, UiCommand};

/// Собрать harness и провести вход: Connect → Ready с токеном.
fn harness_with_session(token: &str, user_id: u64, username: &str) -> Harness {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: username.into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some(token.into()),
        user_id,
        username: username.into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness
}

/// Состояние голосового канала сообщества (подтверждение входа).
fn voice_state(members: Vec<VoiceMember>) -> ServerMessage {
    ServerMessage::VoiceChannelState {
        channel_id: 7,
        guild_id: 3,
        name: "Гостиная".into(),
        members,
    }
}

#[test]
fn connect_command_sends_login_then_register_for_registration() {
    let harness = Harness::start();

    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.wait(|h| {
        h.sent()
            .iter()
            .any(|m| matches!(m, ClientMessage::Login { username, .. } if username == "anya"))
    });

    // Команда Connect внутри живой сессии игнорируется: сессия
    // отвечает «Уже подключено», новая сессия не создаётся. Ждём этот
    // ответ до обрыва соединения: иначе команда может быть принята
    // внешним циклом уже после завершения сессии и вместо игнора
    // создать новую сессию, сбросив статус до «Соединение потеряно».
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "boris".into(),
        password: "password123".into(),
        register: true,
        remember: false,
    });
    harness.wait(|h| h.snapshot().status == "Уже подключено");

    // Обрыв соединения завершает живую сессию.
    harness.close_connection();
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");

    // Регистрация после обрыва — отдельная сессия тем же транспортом.
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "boris".into(),
        password: "password123".into(),
        register: true,
        remember: false,
    });
    harness.wait(|h| {
        h.sent()
            .iter()
            .any(|m| matches!(m, ClientMessage::Register { username, .. } if username == "boris"))
    });
}

#[test]
fn ready_sets_identity_and_token_stays_out_of_snapshot() {
    let harness = harness_with_session("token-42", 7, "anya");

    let snapshot = harness.snapshot();
    assert_eq!(snapshot.screen, Screen::Main);
    assert_eq!(
        snapshot.identity,
        Some(Identity {
            user_id: 7,
            username: "anya".into(),
        })
    );
    assert_eq!(snapshot.status, "Подключено");

    // Токен сохранён внутри для переподключения, но в снимке его нет.
    let serialized = serde_json::to_string(&snapshot).expect("serialize");
    assert!(!serialized.contains("token-42"));
}

#[test]
fn bad_password_shows_error_and_session_stays_alive() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "bad".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::BadPassword,
        request_id: None,
    });
    harness.wait(|h| h.snapshot().error.as_deref() == Some("Неверный username или пароль"));

    // Сессия жива: успешный ready после ошибки переключает экран.
    harness.push_server(&ServerMessage::Ready {
        token: None,
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
}

#[test]
fn unauthenticated_error_ends_session_and_clears_token() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::Unauthenticated,
        request_id: None,
    });
    // Токен недействителен: экран входа, переподключение невозможно
    // (итог без цикла повторов).
    harness.wait(|h| h.snapshot().status == "Сессия завершена, войдите заново");
    assert!(harness.snapshot().error.is_some());
    assert_eq!(harness.snapshot().screen, Screen::Auth);
    assert!(!harness.snapshot().can_reconnect);
}

#[test]
fn session_expired_error_ends_session_and_clears_token() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::SessionExpired,
        request_id: None,
    });
    // Истечение сессии на активном сокете: тот же итог, что и
    // у недействительного токена.
    harness.wait(|h| h.snapshot().status == "Сессия завершена, войдите заново");
    assert_eq!(
        harness.snapshot().error.as_deref(),
        Some("Срок действия сессии истёк, войдите заново")
    );
    assert_eq!(harness.snapshot().screen, Screen::Auth);
    assert!(!harness.snapshot().can_reconnect);
}

#[test]
fn session_replaced_keeps_token_for_explicit_reconnect() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::SessionReplaced,
        request_id: None,
    });
    // Вытеснение сокета отличается от отзыва токена: токен действителен,
    // но соединение занято другим устройством. Возврат — явное
    // действие пользователя («Переподключиться»).
    harness.wait(|h| h.snapshot().status == "Выполнен вход с другого устройства");
    assert_eq!(harness.snapshot().screen, Screen::Main);
    assert!(harness.snapshot().can_reconnect);
}

#[test]
fn password_changed_requires_relogin() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&ServerMessage::PasswordChanged {});
    // Смена пароля отзывает все сессии: экран входа, токен очищен.
    harness.wait(|h| h.snapshot().status == "Пароль изменён, войдите заново");
    assert_eq!(harness.snapshot().screen, Screen::Auth);
    assert!(!harness.snapshot().can_reconnect);
}

#[test]
fn too_many_requests_shows_error_and_session_stays_alive() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::TooManyRequests,
        request_id: None,
    });
    harness.wait(|h| {
        h.snapshot()
            .error
            .as_deref()
            .is_some_and(|text| text.contains("Слишком много попыток"))
    });
    // Ошибка показана, соединение живо: успешный ready после неё
    // переключает экран.
    harness.push_server(&ServerMessage::Ready {
        token: None,
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
}

#[test]
fn address_change_does_not_send_previous_server_token() {
    let harness = Harness::start();
    // Сессия на адресе A с токеном.
    harness.commands(UiCommand::Connect {
        server: "ws://server-a/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-a".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness.close_connection();
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");

    // Попытка входа на другой адрес B: неудачная.
    harness.commands(UiCommand::Connect {
        server: "ws://server-b/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::BadPassword,
        request_id: None,
    });
    harness.close_connection();
    // Сессия B должна хотя бы начаться: dial выполняется после очистки
    // статуса, иначе проверка ниже могла бы увидеть устаревший статус
    // предыдущей сессии и послать Reconnect в живую сессию.
    harness.wait(|h| h.dialed().len() == 2);
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");

    // Переподключение идёт только к адресу, выдавшему токен: смена
    // адреса не отправляет токен прежнего сервера на новый.
    harness.commands(UiCommand::Reconnect);
    harness.wait(|h| {
        h.sent().iter().any(|m| {
            matches!(
                m,
                ClientMessage::Auth { token, .. } if token == "token-a"
            )
        })
    });
    assert_eq!(
        harness.dialed(),
        vec![
            "ws://server-a/ws".to_string(),
            "ws://server-b/ws".to_string(),
            "ws://server-a/ws".to_string()
        ],
        "переподключение должно идти к исходному адресу"
    );
}

#[test]
fn voice_channel_state_starts_audio_once_and_repeated_state_only_resets() {
    let harness = harness_with_session("token-42", 7, "anya");
    let members = vec![VoiceMember {
        user_id: 7,
        username: "anya".into(),
        muted: false,
    }];

    harness.push_server(&voice_state(members.clone()));
    // Голосовой звонок не меняет экран: основной экран сообщества
    // остаётся, звонок — его часть.
    harness.wait(|h| h.snapshot().screen == Screen::Main && h.snapshot().call.is_some());
    harness.wait(|h| h.audio.start_count() == 1);
    assert!(harness.audio.running());

    // Повторное состояние (переход в другой канал при живом звуке) не
    // перезапускает аудио, а сбрасывает микшер.
    harness.push_server(&ServerMessage::VoiceChannelState {
        channel_id: 8,
        guild_id: 3,
        name: "Кухня".into(),
        members,
    });
    harness.wait(|h| h.audio.reset_count() == 1);
    assert_eq!(harness.audio.start_count(), 1);
    assert_eq!(harness.audio.started_users(), vec![7]);
}

#[test]
fn leave_voice_channel_sends_command_stops_audio_and_clears_state() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![]));
    harness.wait(|h| h.audio.start_count() == 1);

    harness.commands(UiCommand::LeaveVoiceChannel);
    // Сервер на leave не отвечает: чистка оптимистичная. Экран не
    // меняется: голосовой звонок — часть основного экрана.
    harness.wait(|h| h.snapshot().call.is_none() && h.audio.stop_count() >= 1);
    assert_eq!(harness.snapshot().screen, Screen::Main);
    assert!(harness.sent_contains(&ClientMessage::LeaveVoiceChannel {}));
}

#[test]
fn disconnect_stops_audio_and_reports_lost_connection() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![]));
    harness.wait(|h| h.audio.start_count() == 1);

    harness.close_connection();
    harness.wait(|h| {
        let snapshot = h.snapshot();
        snapshot.status == "Соединение потеряно"
            && !snapshot.connected
            && snapshot.call.is_none()
            && snapshot.screen == Screen::Main
    });
    // Личность и токен сохранены: переподключение возможно. Микрофон
    // не включается самопроизвольно: звонок требует явного повторного
    // входа в канал.
    assert!(harness.snapshot().identity.is_some());
    assert!(harness.audio.stop_count() >= 1);
}

#[test]
fn logout_returns_to_auth_and_stops_audio() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![]));
    harness.wait(|h| h.audio.start_count() == 1);

    harness.commands(UiCommand::Logout);
    harness.wait(|h| {
        let snapshot = h.snapshot();
        snapshot.status == "Вы вышли из системы"
            && snapshot.screen == Screen::Auth
            && snapshot.identity.is_none()
    });
    assert!(harness.sent_contains(&ClientMessage::Logout {}));
    assert!(harness.audio.stop_count() >= 1);

    // Токен сброшен: переподключение после logout невозможно.
    assert!(!harness.snapshot().can_reconnect);
}

#[test]
fn reconnect_uses_token_from_internal_state() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.close_connection();
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");
    assert!(harness.snapshot().can_reconnect);

    // UI отправляет пустую команду: токен и адрес берёт сессия.
    harness.commands(UiCommand::Reconnect);
    harness.wait(|h| {
        h.sent().iter().any(|m| {
            matches!(
                m,
                ClientMessage::Auth { token, .. } if token == "token-42"
            )
        })
    });

    // Auth не несёт токен: личность восстанавливается, экран — основной.
    harness.push_server(&ServerMessage::Ready {
        token: None,
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected && h.snapshot().screen == Screen::Main);
}

#[test]
fn connect_failure_shows_error() {
    let harness = Harness::with_factory(Some(failing_factory("соединение закрыто")));
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.wait(|h| {
        h.snapshot()
            .error
            .as_deref()
            .is_some_and(|text| text.contains("соединение закрыто"))
    });
    assert!(!harness.snapshot().connected);
}

#[test]
fn mute_command_sends_and_updates_state() {
    let harness = harness_with_session("token-42", 7, "anya");

    harness.commands(UiCommand::SetMuted(true));
    harness.wait(|h| h.sent_contains(&ClientMessage::Mute { muted: true }) && h.snapshot().muted);
    assert!(harness.audio.mute_calls().contains(&true));
}

#[test]
fn encoded_frames_reach_network_only_when_unmuted() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![]));
    harness.wait(|h| h.audio.start_count() == 1);

    // Кадр «микрофона» (через канал аудио) уходит в сеть.
    harness.audio.emit_frame(vec![0xAA; 4]);
    harness.wait(|h| !h.binary_frames().is_empty());

    // На mute кадры не отправляются.
    harness.commands(UiCommand::SetMuted(true));
    harness.wait(|h| h.snapshot().muted);
    let before = harness.binary_frames().len();
    harness.audio.emit_frame(vec![0xBB; 4]);
    // Небольшая пауза: если бы кадр уходил, транспорт записал бы его.
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_eq!(harness.binary_frames().len(), before, "кадр ушёл на mute");
}

#[test]
fn peer_frames_reach_audio_and_own_echo_is_ignored() {
    let harness = harness_with_session("token-42", 7, "anya");

    let peer_frame = [frame::build_header(8, 1).as_slice(), b"opus-payload"].concat();
    harness.push_binary(peer_frame);
    harness.wait(|h| !h.audio.peer_frames().is_empty());

    // Собственное эхо не передаётся микшеру. Отправляем кадр от 7 и
    // затем чужой кадр от 9: ждём кадр 9 и проверяем состав.
    let own_echo = [frame::build_header(7, 2).as_slice(), b"echo"].concat();
    harness.push_binary(own_echo);
    let other = [frame::build_header(9, 3).as_slice(), b"data"].concat();
    harness.push_binary(other);
    harness.wait(|h| h.audio.peer_frames().iter().any(|(id, _)| *id == 9));
    let frames = harness.audio.peer_frames();
    assert!(
        !frames.iter().any(|(id, _)| *id == 7),
        "эхо 7 попало в микшер"
    );
}

#[test]
fn speaking_highlight_follows_clock() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![VoiceMember {
        user_id: 8,
        username: "boris".into(),
        muted: false,
    }]));
    harness.wait(|h| h.snapshot().call.is_some());

    harness.push_binary([frame::build_header(8, 1).as_slice(), b"x"].concat());
    harness.wait(|h| h.snapshot().speaking.contains(&8));

    // После окна подсветки метка устаревает: снимок без участника 8.
    harness.clock.advance(2_000);
    assert!(!harness.snapshot().speaking.contains(&8));
}

#[test]
fn peer_left_removes_member_and_mixer_slot() {
    let harness = harness_with_session("token-42", 7, "anya");
    harness.push_server(&voice_state(vec![
        VoiceMember {
            user_id: 7,
            username: "anya".into(),
            muted: false,
        },
        VoiceMember {
            user_id: 8,
            username: "boris".into(),
            muted: false,
        },
    ]));
    harness.wait(|h| h.audio.start_count() == 1);

    harness.push_server(&ServerMessage::VoicePeerLeft {
        channel_id: 7,
        user_id: 8,
    });
    harness.wait(|h| {
        h.snapshot()
            .call
            .as_ref()
            .is_some_and(|call| call.members.len() == 1)
    });
    assert!(harness.audio.peer_left_users().contains(&8));
}

#[test]
fn malformed_json_is_ignored_and_session_survives() {
    let harness = harness_with_session("token-42", 7, "anya");

    harness.push(client::infrastructure::transport::TransportEvent::Text(
        "{не json".into(),
    ));
    // Сессия жива: следующее сообщение обрабатывается.
    harness.push_server(&voice_state(vec![]));
    harness.wait(|h| h.snapshot().call.is_some());
}

// --- Автовход и сохранение учётных данных ---

/// Автовход: сохранённые учётные данные подключают сетевой цикл
/// при запуске — без команды UI.
#[test]
fn auto_login_uses_saved_credentials() {
    let harness = Harness::start_with_credentials(SavedCredentials::new(
        "ws://saved.local/ws",
        "anya",
        "password123",
    ));
    harness.wait(|h| {
        h.sent().iter().any(|m| {
            matches!(
                m,
                ClientMessage::Login { username, password, .. }
                    if username == "anya" && password == "password123"
            )
        })
    });
    assert_eq!(
        harness.dialed(),
        vec!["ws://saved.local/ws".to_string()],
        "автовход идёт к сохранённому адресу"
    );
}

/// «Запомнить пароль»: успешный вход сохраняет учётные данные.
#[test]
fn login_with_remember_saves_credentials() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: true,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-42".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    assert_eq!(
        harness.credentials.stored(),
        Some(SavedCredentials::new(
            "ws://test.local/ws",
            "anya",
            "password123"
        )),
        "учётные данные сохранены для автовхода"
    );
}

/// Вход в другой аккаунт без «Запомнить пароль»: сохранённые данные
/// прежнего аккаунта забываются (иначе автовход вошёл бы в старый).
#[test]
fn login_without_remember_clears_saved_credentials() {
    let harness = Harness::start();
    // Первый вход с запоминанием: данные сохранены.
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: true,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-42".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness.close_connection();
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");

    // Вход другим аккаунтом без запоминания.
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "boris".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-43".into()),
        user_id: 8,
        username: "boris".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    assert!(
        harness.credentials.stored().is_none(),
        "прежние учётные данные должны быть забыты"
    );
}

/// Выход из аккаунта забывает пароль на этом компьютере: автовход
/// становится недоступен до следующего «Запомнить пароль».
#[test]
fn logout_clears_saved_credentials() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: true,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-42".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);

    harness.commands(UiCommand::Logout);
    harness.wait(|h| h.snapshot().status == "Вы вышли из системы");
    assert!(
        harness.credentials.stored().is_none(),
        "пароль забыт при выходе"
    );
}

/// Смена пароля отзывает сессии и забывает сохранённый (старый)
/// пароль: после повторного входа сохраняется новый.
#[test]
fn password_change_clears_saved_credentials() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: true,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-42".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);

    harness.push_server(&ServerMessage::PasswordChanged {});
    harness.wait(|h| h.snapshot().status == "Пароль изменён, войдите заново");
    assert!(
        harness.credentials.stored().is_none(),
        "старый пароль забыт при смене"
    );
}

/// Обрыв соединения не забывает сохранённые данные: пароль ещё
/// действителен, автовход повторит попытку при следующем запуске.
#[test]
fn disconnect_keeps_saved_credentials() {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: true,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-42".into()),
        user_id: 7,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness.close_connection();
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");
    assert!(harness.credentials.stored().is_some());
}
