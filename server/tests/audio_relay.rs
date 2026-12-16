//! Этап 4 ТЗ: пропуск бинарных аудиокадров остальным участникам.
//!
//! Тест из ТЗ: три сокета в комнате, кадр от первого получают второй
//! и третий, первый не получает эхо.

mod support;

use std::time::Duration;

use protocol::{frame, ServerMessage};
use support::{TestServer, WsClient};

/// Собрать валидный бинарный кадр: заголовок + псевдо-payload.
fn test_frame(user_id: u64, seq: u32) -> Vec<u8> {
    let mut payload = vec![0xAA; 20];
    payload.extend_from_slice(&seq.to_le_bytes());
    let mut frame = frame::build_header(user_id, seq).to_vec();
    frame.append(&mut payload);
    frame
}

/// Убедиться, что в течение короткого окна кадры не приходят.
async fn expect_no_binary(client: &mut WsClient) {
    let result = tokio::time::timeout(Duration::from_millis(300), client.recv_binary()).await;
    assert!(result.is_err(), "ожидалось отсутствие кадров, получен кадр");
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_frame_to_everyone_except_sender() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;
    let (mut third, _) = WsClient::register(&server.url, "third", "secret123").await;

    first
        .send(&protocol::ClientMessage::CreateRoom {
            name: "relay".into(),
        })
        .await;
    let code = match first.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };

    for client in [&mut second, &mut third] {
        client
            .send(&protocol::ClientMessage::JoinRoom { code: code.clone() })
            .await;
        let _ = client.recv_server().await; // room_state
    }
    let _ = first.recv_server().await; // peer_joined(second)
    let _ = first.recv_server().await; // peer_joined(third)
                                       // Второй уже был в комнате, когда входил третий: вычитываем peer_joined.
    let _ = second.recv_server().await; // peer_joined(third)

    let frame = test_frame(first_id, 1);
    first.send_binary(frame.clone()).await;

    // Второй и третий получили кадр дословно.
    assert_eq!(second.recv_binary().await, frame);
    assert_eq!(third.recv_binary().await, frame);
    // Первый не получил эхо.
    expect_no_binary(&mut first).await;

    // Второй кадр от второго доходит до первого и третьего, но не до него же.
    let frame2 = test_frame(0, 2); // user_id в заголовке серверу безразличен
    second.send_binary(frame2.clone()).await;
    assert_eq!(first.recv_binary().await, frame2);
    assert_eq!(third.recv_binary().await, frame2);
    expect_no_binary(&mut second).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_frame_is_dropped_and_connection_survives() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;

    first
        .send(&protocol::ClientMessage::CreateRoom {
            name: "size".into(),
        })
        .await;
    let code = match first.recv_server().await {
        ServerMessage::RoomState { room, .. } => room.code,
        other => panic!("expected room_state, got {other:?}"),
    };
    second
        .send(&protocol::ClientMessage::JoinRoom { code })
        .await;
    let _ = second.recv_server().await;
    let _ = first.recv_server().await;

    // Слишком большой кадр отбрасывается сервером.
    let huge = vec![0u8; protocol::audio::MAX_AUDIO_FRAME_BYTES + 1];
    first.send_binary(huge).await;
    expect_no_binary(&mut second).await;

    // Соединение живо: обычный кадр доходит.
    let frame = test_frame(first_id, 7);
    first.send_binary(frame.clone()).await;
    assert_eq!(second.recv_binary().await, frame);
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_without_room_are_dropped() {
    let server = TestServer::start().await;
    let (mut first, _) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;

    // Оба не в комнатах: кадры не доставляются и соединения не рвутся.
    first.send_binary(test_frame(0, 1)).await;
    expect_no_binary(&mut second).await;

    // Соединения живы: текстовые сообщения по-прежнему обрабатываются.
    first
        .send(&protocol::ClientMessage::CreateRoom {
            name: "alone".into(),
        })
        .await;
    match first.recv_server().await {
        ServerMessage::RoomState { .. } => {}
        other => panic!("expected room_state, got {other:?}"),
    }
}
