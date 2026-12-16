//! Этап 3 ТЗ: комнаты и рассылка состояния по WebSocket без аудио.
//!
//! Покрывает: create/join/leave, лимит 8, второй сокет того же
//! пользователя, обрыв соединения, атомарный переход между комнатами.

mod support;

use protocol::{ClientMessage, ErrorCode, RoomMember, ServerMessage};
use support::{TestServer, WsClient};

fn room_member(user_id: u64, username: &str) -> RoomMember {
    RoomMember {
        user_id,
        username: username.into(),
        muted: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn create_join_leave_flow() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    // Создание комнаты: создатель сразу входит.
    ivan
        .send(&ClientMessage::CreateRoom { name: "lobby".into() })
        .await;
    let code = match ivan.recv_server().await {
        ServerMessage::RoomState { room, members } => {
            assert_eq!(room.name, "lobby");
            assert_eq!(members, &[room_member(ivan_id, "ivan")]);
            room.code
        }
        other => panic!("expected room_state, got {other:?}"),
    };
    assert_eq!(code.len(), 6);

    // Вход по коду: вошедший получает состояние, создатель — peer_joined.
    anna
        .send(&ClientMessage::JoinRoom {
            code: code.clone(),
        })
        .await;
    match anna.recv_server().await {
        ServerMessage::RoomState { room, members } => {
            assert_eq!(room.code, code);
            assert_eq!(members.len(), 2);
        }
        other => panic!("expected room_state, got {other:?}"),
    }
    match ivan.recv_server().await {
        ServerMessage::PeerJoined { member } => {
            assert_eq!(member, room_member(anna_id, "anna"));
        }
        other => panic!("expected peer_joined, got {other:?}"),
    }

    // Выход: остальным уходит peer_left.
    anna.send(&ClientMessage::LeaveRoom {}).await;
    match ivan.recv_server().await {
        ServerMessage::PeerLeft { user_id } => assert_eq!(user_id, anna_id),
        other => panic!("expected peer_left, got {other:?}"),
    }

    // Комната живёт: можно войти снова по тому же коду.
    anna
        .send(&ClientMessage::JoinRoom { code })
        .await;
    match anna.recv_server().await {
        ServerMessage::RoomState { members, .. } => assert_eq!(members.len(), 2),
        other => panic!("expected room_state, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn join_unknown_room_is_rejected() {
    let server = TestServer::start().await;
    let (mut client, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    client
        .send(&ClientMessage::JoinRoom {
            code: "ZZZZZZ".into(),
        })
        .await;
    client.recv_error(ErrorCode::RoomNotFound).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn room_limit_is_eight() {
    let server = TestServer::start().await;
    let (mut owner, _) = WsClient::register(&server.url, "owner", "secret123").await;

    owner
        .send(&ClientMessage::CreateRoom { name: "small".into() })
        .await;
    let code = match owner.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };

    // Семь гостей: комната растёт с 2 до 8 участников (лимит не превышен).
    // Гости держим живыми: после дропа сокета гость покидает комнату.
    let mut guests = Vec::new();
    for i in 0..7 {
        let (mut guest, _) =
            WsClient::register(&server.url, &format!("guest{i}"), "secret123").await;
        guest
            .send(&ClientMessage::JoinRoom { code: code.clone() })
            .await;
        match guest.recv_server().await {
            ServerMessage::RoomState { members, .. } => {
                // создатель + гости до текущего включительно
                assert_eq!(members.len(), i as usize + 2);
            }
            other => panic!("expected room_state, got {other:?}"),
        }
        guests.push(guest);
    }

    // Восьмой гость — комната полна.
    let (mut extra, _) = WsClient::register(&server.url, "extra", "secret123").await;
    extra
        .send(&ClientMessage::JoinRoom { code })
        .await;
    extra.recv_error(ErrorCode::RoomFull).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn second_socket_kicks_first_and_leaves_room() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    ivan
        .send(&ClientMessage::CreateRoom { name: "kick".into() })
        .await;
    let code = match ivan.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };
    anna
        .send(&ClientMessage::JoinRoom { code })
        .await;
    let _ = anna.recv_server().await; // room_state
    let _ = ivan.recv_server().await; // peer_joined

    // Второй сокет того же пользователя: login вручную, чтобы ready
    // прочитал сам тест (хелпер login() его вычитывает).
    let mut ivan_new = WsClient::connect(&server.url).await;
    ivan_new
        .send(&ClientMessage::Login {
            username: "ivan".into(),
            password: "secret123".into(),
            version: protocol::PROTOCOL_VERSION,
        })
        .await;

    // Старый сокет закрыт.
    ivan.expect_closed().await;
    // Анна увидела, что Иван вышел из комнаты.
    match anna.recv_server().await {
        ServerMessage::PeerLeft { user_id } => {
            let _ = anna_id;
            assert!(user_id > 0);
        }
        other => panic!("expected peer_left, got {other:?}"),
    }
    // Новый сокет Иванa аутентифицирован, но в комнате его нет.
    let (_, username, _) = ivan_new.recv_ready().await;
    assert_eq!(username, "ivan");
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_removes_peer_from_room() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    ivan
        .send(&ClientMessage::CreateRoom { name: "drop".into() })
        .await;
    let code = match ivan.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };

    let mut anna = anna;
    anna
        .send(&ClientMessage::JoinRoom { code })
        .await;
    let _ = anna.recv_server().await; // room_state
    let _ = ivan.recv_server().await; // peer_joined

    // Обрыв сокета Анны (деструктор клиента закрывает соединение).
    drop(anna);

    match ivan.recv_server().await {
        ServerMessage::PeerLeft { user_id } => assert!(user_id > 0),
        other => panic!("expected peer_left, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn join_other_room_atomically_leaves_current() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;
    let (mut petr, _) = WsClient::register(&server.url, "petr", "secret123").await;

    ivan
        .send(&ClientMessage::CreateRoom { name: "first".into() })
        .await;
    let code1 = match ivan.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };
    petr
        .send(&ClientMessage::CreateRoom { name: "second".into() })
        .await;
    let code2 = match petr.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };

    anna
        .send(&ClientMessage::JoinRoom { code: code1 })
        .await;
    let _ = anna.recv_server().await; // room_state
    let _ = ivan.recv_server().await; // peer_joined(anna)

    // Иван переходит во вторую комнату.
    ivan
        .send(&ClientMessage::JoinRoom { code: code2.clone() })
        .await;
    match ivan.recv_server().await {
        ServerMessage::RoomState { room, .. } => assert_eq!(room.code, code2),
        other => panic!("expected room_state, got {other:?}"),
    }
    // Анна (в первой комнате) увидела peer_left.
    match anna.recv_server().await {
        ServerMessage::PeerLeft { .. } => {}
        other => panic!("expected peer_left, got {other:?}"),
    }
    // Пётр (во второй комнате) увидел peer_joined.
    match petr.recv_server().await {
        ServerMessage::PeerJoined { .. } => {}
        other => panic!("expected peer_joined, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mute_is_broadcast_to_room() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    ivan
        .send(&ClientMessage::CreateRoom { name: "mute".into() })
        .await;
    let code = match ivan.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };
    anna
        .send(&ClientMessage::JoinRoom { code })
        .await;
    let _ = anna.recv_server().await;
    let _ = ivan.recv_server().await;

    ivan.send(&ClientMessage::Mute { muted: true }).await;
    match anna.recv_server().await {
        ServerMessage::PeerMuted { muted, .. } => assert!(muted),
        other => panic!("expected peer_muted, got {other:?}"),
    }
}