//! Этап 08: ретрансляция бинарных аудиокадров участникам голосового
//! канала. Заголовок кадра обязан соответствовать сессии отправителя;
//! кадры без голоса и устаревшие отбрасываются, соединение живёт.
//! Сценарии старого `audio_relay` перенесены на вход по `channel_id`.

mod support;

use std::time::Duration;

use protocol::{frame, ChannelType, ClientMessage, ServerMessage};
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

/// Сообщество с одним голосовым каналом: `(guild_id, voice_channel_id)`.
async fn guild_with_voice(owner: &mut WsClient) -> (u64, u64) {
    owner
        .send(&ClientMessage::CreateGuild {
            name: "relay".into(),
        })
        .await;
    let guild_id = match owner.recv_server().await {
        ServerMessage::GuildCreated { guild } => guild.id,
        other => panic!("expected guild_created, got {other:?}"),
    };
    owner.send(&ClientMessage::ListChannels { guild_id }).await;
    let voice_id = match owner.recv_server().await {
        ServerMessage::ChannelList { channels, .. } => {
            channels
                .into_iter()
                .find(|c| c.channel_type == ChannelType::Voice)
                .expect("голосовой канал стартовой пары")
                .id
        }
        other => panic!("expected channel_list, got {other:?}"),
    };
    (guild_id, voice_id)
}

/// Впустить участника в сообщество владельца по новому приглашению:
/// членство обязательно для входа в голосовой канал. `guild_member_joined`
/// остаётся у других участников — вычитывает вызывающая сторона.
async fn admit_member(owner: &mut WsClient, guild_id: u64, member: &mut WsClient) {
    owner.send(&ClientMessage::CreateInvite { guild_id }).await;
    let code = match owner.recv_server().await {
        ServerMessage::InviteCreated { code, .. } => code,
        other => panic!("expected invite_created, got {other:?}"),
    };
    member.send(&ClientMessage::JoinGuild { code }).await;
    match member.recv_server().await {
        ServerMessage::GuildJoined { .. } => {}
        other => panic!("expected guild_joined, got {other:?}"),
    }
}

/// Вход в голосовой канал с проверкой ответа: вошедший получает
/// состояние канала. Ошибка входа — дефект сценария, а не тихий пропуск.
async fn join_voice_checked(client: &mut WsClient, channel_id: u64) {
    client
        .send(&ClientMessage::JoinVoiceChannel { channel_id })
        .await;
    match client.recv_server().await {
        ServerMessage::VoiceChannelState {
            channel_id: got, ..
        } if got == channel_id => {}
        other => panic!("expected voice_channel_state, got {other:?}"),
    }
}

/// Вычитать `guild_member_joined` участника сообщества.
async fn expect_guild_member_joined(client: &mut WsClient) {
    match client.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
}

/// Вычитать `voice_peer_joined` конкретного канала.
async fn expect_voice_peer_joined(client: &mut WsClient, channel_id: u64) {
    match client.recv_server().await {
        ServerMessage::VoicePeerJoined {
            channel_id: got, ..
        } if got == channel_id => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_frame_to_everyone_except_sender() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, second_id) = WsClient::register(&server.url, "second", "secret123").await;
    let (mut third, third_id) = WsClient::register(&server.url, "third", "secret123").await;

    let (guild_id, voice_id) = guild_with_voice(&mut first).await;

    // Гостей в сообществе нет: членство требуется для входа в голос.
    admit_member(&mut first, guild_id, &mut second).await;
    expect_guild_member_joined(&mut first).await;
    admit_member(&mut first, guild_id, &mut third).await;
    expect_guild_member_joined(&mut first).await;
    expect_guild_member_joined(&mut second).await;

    // Кадр ретранслируется только участникам канала: все трое в нём.
    join_voice_checked(&mut first, voice_id).await;
    join_voice_checked(&mut second, voice_id).await;
    expect_voice_peer_joined(&mut first, voice_id).await;
    join_voice_checked(&mut third, voice_id).await;
    expect_voice_peer_joined(&mut first, voice_id).await;
    // Второй был в канале, когда входил третий: вычитываем peer_joined.
    expect_voice_peer_joined(&mut second, voice_id).await;

    let frame = test_frame(first_id, 1);
    first.send_binary(frame.clone()).await;

    // Второй и третий получили кадр дословно.
    assert_eq!(second.recv_binary().await, frame);
    assert_eq!(third.recv_binary().await, frame);
    // Первый не получил эхо.
    expect_no_binary(&mut first).await;

    // Второй кадр от второго доходит до первого и третьего, но не до него же.
    let frame2 = test_frame(second_id, 2);
    second.send_binary(frame2.clone()).await;
    assert_eq!(first.recv_binary().await, frame2);
    assert_eq!(third.recv_binary().await, frame2);
    expect_no_binary(&mut second).await;

    // Третий кадр от третьего — симметрично.
    let frame3 = test_frame(third_id, 3);
    third.send_binary(frame3.clone()).await;
    assert_eq!(first.recv_binary().await, frame3);
    assert_eq!(second.recv_binary().await, frame3);
    expect_no_binary(&mut third).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn spoofed_header_is_dropped_and_connection_survives() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, second_id) = WsClient::register(&server.url, "second", "secret123").await;

    let (guild_id, voice_id) = guild_with_voice(&mut first).await;
    admit_member(&mut first, guild_id, &mut second).await;
    expect_guild_member_joined(&mut first).await;
    // Отправитель кадра обязан быть в канале: оба участника в нём.
    join_voice_checked(&mut first, voice_id).await;
    join_voice_checked(&mut second, voice_id).await;
    expect_voice_peer_joined(&mut first, voice_id).await;

    // Кадр с чужим user_id в заголовке (подмена ID) отбрасывается.
    let spoofed = test_frame(second_id, 1);
    first.send_binary(spoofed).await;
    expect_no_binary(&mut second).await;

    // Соединение живо: команды по-прежнему обрабатываются.
    first.send(&ClientMessage::ListGuilds {}).await;
    match first.recv_server().await {
        ServerMessage::GuildList { .. } => {}
        other => panic!("expected guild_list, got {other:?}"),
    }

    // Свой кадр (user_id заголовка = сессия) доходит до получателя.
    let own = test_frame(first_id, 2);
    first.send_binary(own.clone()).await;
    assert_eq!(second.recv_binary().await, own);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_frame_is_dropped_and_connection_survives() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;

    let (guild_id, voice_id) = guild_with_voice(&mut first).await;
    admit_member(&mut first, guild_id, &mut second).await;
    expect_guild_member_joined(&mut first).await;
    // Отправитель кадра обязан быть в канале: оба участника в нём.
    join_voice_checked(&mut first, voice_id).await;
    join_voice_checked(&mut second, voice_id).await;
    expect_voice_peer_joined(&mut first, voice_id).await;

    // Слишком большой кадр отбрасывается сервером: заголовок валиден
    // (иначе сработала бы проверка отправителя, а не лимита размера).
    let mut huge = frame::build_header(first_id, 1).to_vec();
    huge.extend(vec![0u8; protocol::audio::MAX_AUDIO_FRAME_BYTES]);
    assert!(huge.len() > protocol::audio::MAX_AUDIO_FRAME_BYTES);
    first.send_binary(huge).await;
    expect_no_binary(&mut second).await;

    // Соединение живо: обычный кадр доходит.
    let frame = test_frame(first_id, 7);
    first.send_binary(frame.clone()).await;
    assert_eq!(second.recv_binary().await, frame);
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_without_channel_are_dropped() {
    let server = TestServer::start().await;
    let (mut first, _) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;

    // Оба не в голосовых каналах: кадры не доставляются, соединения не рвутся.
    first.send_binary(test_frame(0, 1)).await;
    expect_no_binary(&mut second).await;

    // Соединения живы: текстовые сообщения по-прежнему обрабатываются.
    first.send(&ClientMessage::ListGuilds {}).await;
    match first.recv_server().await {
        ServerMessage::GuildList { .. } => {}
        other => panic!("expected guild_list, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_stop_after_channel_deleted() {
    let server = TestServer::start().await;
    let (mut first, first_id) = WsClient::register(&server.url, "first", "secret123").await;
    let (mut second, _) = WsClient::register(&server.url, "second", "secret123").await;

    let (guild_id, voice_id) = guild_with_voice(&mut first).await;
    admit_member(&mut first, guild_id, &mut second).await;
    expect_guild_member_joined(&mut first).await;
    // Отправитель кадра обязан быть в канале: оба участника в нём.
    join_voice_checked(&mut first, voice_id).await;
    join_voice_checked(&mut second, voice_id).await;
    expect_voice_peer_joined(&mut first, voice_id).await;

    // Кадр до удаления канала доставляется.
    let frame = test_frame(first_id, 1);
    first.send_binary(frame.clone()).await;
    assert_eq!(second.recv_binary().await, frame);

    // Владелец удаляет активный голосовой канал.
    first
        .send(&ClientMessage::DeleteChannel {
            channel_id: voice_id,
        })
        .await;
    for client in [&mut first, &mut second] {
        match client.recv_server().await {
            ServerMessage::ChannelDeleted { channel_id, .. } => {
                assert_eq!(channel_id, voice_id);
            }
            other => panic!("expected channel_deleted, got {other:?}"),
        }
    }

    // Удалённый канал: кадры больше не ретранслируются (присутствие зачищено).
    let frame2 = test_frame(first_id, 2);
    first.send_binary(frame2).await;
    expect_no_binary(&mut second).await;
}
