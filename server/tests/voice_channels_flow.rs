//! Этап 08: голос комнат сообществ — вход и выход по `channel_id`,
//! членство, тип канала, лимит 8, вытеснение сокета, атомарный переход
//! между каналами, mute, удаление канала, выход с сервера.
//! Сценарии старых комнат (`rooms_flow`) перенесены на новые команды.

mod support;

use protocol::{ChannelType, ClientMessage, ErrorCode, GuildInfo, ServerMessage, VoiceMember};
use support::{TestServer, WsClient};

fn voice_member(user_id: u64, username: &str) -> VoiceMember {
    VoiceMember {
        user_id,
        username: username.into(),
        muted: false,
    }
}

/// Создать сообщество: вместе с ним создаётся стартовая пара комнат.
async fn create_guild(client: &mut WsClient, name: &str) -> GuildInfo {
    client
        .send(&ClientMessage::CreateGuild { name: name.into() })
        .await;
    match client.recv_server().await {
        ServerMessage::GuildCreated { guild } => guild,
        other => panic!("expected guild_created, got {other:?}"),
    }
}

/// Создать голосовую комнату владельцем: вернуть её идентификатор.
async fn create_voice_channel(client: &mut WsClient, guild_id: u64, name: &str) -> u64 {
    client
        .send(&ClientMessage::CreateChannel {
            guild_id,
            name: name.into(),
            channel_type: ChannelType::Voice,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelCreated { channel } => channel.id,
        other => panic!("expected channel_created, got {other:?}"),
    }
}

/// Пригласить гостя и вступить им в сообщество: вернуть клиента и ID.
async fn invite_join(
    server: &TestServer,
    owner: &mut WsClient,
    guild_id: u64,
    username: &str,
) -> (WsClient, u64) {
    owner.send(&ClientMessage::CreateInvite { guild_id }).await;
    let code = match owner.recv_server().await {
        ServerMessage::InviteCreated { code, .. } => code,
        other => panic!("expected invite_created, got {other:?}"),
    };
    // Вступление — событие остальным участникам: владельцу оно уходит.
    let (mut guest, guest_id) = WsClient::register(&server.url, username, "secret123").await;
    guest.send(&ClientMessage::JoinGuild { code }).await;
    match guest.recv_server().await {
        ServerMessage::GuildJoined { .. } => {}
        other => panic!("expected guild_joined, got {other:?}"),
    }
    (guest, guest_id)
}

/// Войти в голосовой канал: вернуть `(channel_id, guild_id, members)`.
async fn join_voice(client: &mut WsClient, channel_id: u64) -> (u64, u64, Vec<VoiceMember>) {
    client
        .send(&ClientMessage::JoinVoiceChannel { channel_id })
        .await;
    match client.recv_server().await {
        ServerMessage::VoiceChannelState {
            channel_id,
            guild_id,
            members,
            ..
        } => (channel_id, guild_id, members),
        other => panic!("expected voice_channel_state, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn join_leave_rejoin_flow() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    // Стартовая пара: «Гостиная» — голосовой канал сообщества.
    let voice_id = {
        let channels = list_voice_channel(&mut ivan, guild.id).await;
        channels
    };
    let (mut anna, anna_id) = invite_join(&server, &mut ivan, guild.id, "anna").await;
    // Вступление Анны — событие владельцу.
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }

    // Вход: вошедший получает состояние канала.
    let (channel_id, guild_id, members) = join_voice(&mut anna, voice_id).await;
    assert_eq!(channel_id, voice_id);
    assert_eq!(guild_id, guild.id);
    assert_eq!(members, &[voice_member(anna_id, "anna")]);

    // Второй входит: состояние на двоих, первому — voice_peer_joined.
    let (_, _, members2) = join_voice(&mut ivan, voice_id).await;
    assert_eq!(members2.len(), 2);
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined {
            channel_id: cid,
            member,
        } => {
            assert_eq!(cid, voice_id);
            assert_eq!(member.user_id, ivan_id);
        }
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Выход: остальным уходит voice_peer_left с идентификатором канала.
    anna.send(&ClientMessage::LeaveVoiceChannel {}).await;
    match ivan.recv_server().await {
        ServerMessage::VoicePeerLeft {
            channel_id: cid,
            user_id,
        } => {
            assert_eq!(cid, voice_id);
            assert_eq!(user_id, anna_id);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }

    // Канал жив: можно войти снова.
    let (_, _, members3) = join_voice(&mut anna, voice_id).await;
    assert_eq!(members3.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn join_unknown_foreign_or_text_channel_is_rejected() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let text_id = list_text_channel(&mut ivan, guild.id).await;

    // Канала нет: единый код (наличие чужой комнаты не раскрывается).
    ivan.send(&ClientMessage::JoinVoiceChannel { channel_id: 999 })
        .await;
    ivan.recv_error(ErrorCode::ChannelNotFound).await;

    // Чужой канал без членства в сообществе: тот же единый код.
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;
    anna.send(&ClientMessage::JoinVoiceChannel {
        channel_id: voice_id,
    })
    .await;
    anna.recv_error(ErrorCode::ChannelNotFound).await;

    // Текстовый канал: голос в нём невозможен.
    ivan.send(&ClientMessage::JoinVoiceChannel {
        channel_id: text_id,
    })
    .await;
    ivan.recv_error(ErrorCode::NotVoiceChannel).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_channel_limit_is_eight() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;

    // Восемь участников: владелец + семь гостей (лимит не превышен).
    // Гостей держим живыми: после дропа сокета гость покидает канал.
    join_voice(&mut ivan, voice_id).await;
    let mut guests = Vec::new();
    for i in 0..7 {
        let (mut guest, _) = invite_join(&server, &mut ivan, guild.id, &format!("guest{i}")).await;
        match ivan.recv_server().await {
            ServerMessage::GuildMemberJoined { .. } => {}
            other => panic!("expected guild_member_joined, got {other:?}"),
        }
        let (_, _, members) = join_voice(&mut guest, voice_id).await;
        // владелец + гости до текущего включительно.
        assert_eq!(members.len(), i as usize + 2);
        // Владельцу уходит voice_peer_joined гостя: вычитываем, иначе
        // событие мешается следующему invite_created.
        match ivan.recv_server().await {
            ServerMessage::VoicePeerJoined { .. } => {}
            other => panic!("expected voice_peer_joined, got {other:?}"),
        }
        guests.push(guest);
    }

    // Восьмой гость — канал полон.
    let (mut extra, _) = invite_join(&server, &mut ivan, guild.id, "extra").await;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    extra
        .send(&ClientMessage::JoinVoiceChannel {
            channel_id: voice_id,
        })
        .await;
    extra.recv_error(ErrorCode::VoiceChannelFull).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ninth_member_rejected_keeps_current_channel() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let first_id = list_voice_channel(&mut ivan, guild.id).await;
    let second_id = create_voice_channel(&mut ivan, guild.id, "Вторая").await;

    // Канал «Вторая» заполнен восемью гостями; Иван и Пётр — в первом.
    let mut guests = Vec::new();
    for i in 0..8 {
        let (mut guest, _) = invite_join(&server, &mut ivan, guild.id, &format!("guest{i}")).await;
        match ivan.recv_server().await {
            ServerMessage::GuildMemberJoined { .. } => {}
            other => panic!("expected guild_member_joined, got {other:?}"),
        }
        join_voice(&mut guest, second_id).await;
        guests.push(guest);
    }
    let (mut petr, _) = invite_join(&server, &mut ivan, guild.id, "petr").await;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut petr, first_id).await;
    join_voice(&mut ivan, first_id).await;
    // Пётр (в первом канале) получил voice_peer_joined Ивана.
    match petr.recv_server().await {
        ServerMessage::VoicePeerJoined { channel_id, .. } => {
            assert_eq!(channel_id, first_id);
        }
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Девятый в полный канал: отказ.
    ivan.send(&ClientMessage::JoinVoiceChannel {
        channel_id: second_id,
    })
    .await;
    ivan.recv_error(ErrorCode::VoiceChannelFull).await;

    // Прежнее подключение сохранено: mute Ивана доходит до Петра.
    ivan.send(&ClientMessage::Mute { muted: true }).await;
    match petr.recv_server().await {
        ServerMessage::VoicePeerMuted {
            channel_id, muted, ..
        } => {
            assert_eq!(channel_id, first_id);
            assert!(muted);
        }
        other => panic!("expected voice_peer_muted, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn second_socket_kicks_first_and_leaves_channel() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut anna, voice_id).await;
    join_voice(&mut ivan, voice_id).await;
    // Анна получила voice_peer_joined Ивана — вычитываем.
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { .. } => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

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
    // Анна увидела, что Иван вышел из канала (с идентификатором канала).
    match anna.recv_server().await {
        ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        } => {
            assert_eq!(channel_id, voice_id);
            assert_eq!(user_id, ivan_id);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }
    // Новый сокет Иванa аутентифицирован, но в канале его нет.
    let (_, username, _) = ivan_new.recv_ready().await;
    assert_eq!(username, "ivan");
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_removes_peer_from_channel() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut anna, voice_id).await;
    join_voice(&mut ivan, voice_id).await;
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { .. } => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Обрыв сокета Анны (деструктор клиента закрывает соединение).
    drop(anna);

    match ivan.recv_server().await {
        ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        } => {
            assert_eq!(channel_id, voice_id);
            assert!(user_id > 0);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn join_other_channel_atomically_leaves_current() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let first_id = list_voice_channel(&mut ivan, guild.id).await;
    let second_id = create_voice_channel(&mut ivan, guild.id, "Вторая").await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    // Событие вступления Анны владельцу — до приглашения Петра: иначе
    // оно мешается ответу invite_created.
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    let (mut petr, _) = invite_join(&server, &mut ivan, guild.id, "petr").await;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    // Вступление Петра видят все члены сообщества, включая Анну.
    match anna.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }

    join_voice(&mut anna, first_id).await;
    join_voice(&mut petr, second_id).await;
    join_voice(&mut ivan, first_id).await;
    // Анна и Пётр получили voice_peer_joined Ивана (в своих каналах):
    // Анна — в первом (Иван вошёл после неё), Пётр — во втором (Ивана нет).
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { channel_id, .. } => {
            assert_eq!(channel_id, first_id);
        }
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Иван переходит во вторую комнату.
    join_voice(&mut ivan, second_id).await;
    // Анна (в первой комнате) увидела voice_peer_left.
    match anna.recv_server().await {
        ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        } => {
            assert_eq!(channel_id, first_id);
            assert!(user_id > 0);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }
    // Пётр (во второй комнате) увидел voice_peer_joined.
    match petr.recv_server().await {
        ServerMessage::VoicePeerJoined { channel_id, .. } => {
            assert_eq!(channel_id, second_id);
        }
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mute_is_broadcast_to_channel() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut anna, voice_id).await;
    join_voice(&mut ivan, voice_id).await;
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { .. } => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    ivan.send(&ClientMessage::Mute { muted: true }).await;
    match anna.recv_server().await {
        ServerMessage::VoicePeerMuted {
            channel_id, muted, ..
        } => {
            assert_eq!(channel_id, voice_id);
            assert!(muted);
        }
        other => panic!("expected voice_peer_muted, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_guild_kicks_from_voice() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut anna, voice_id).await;
    join_voice(&mut ivan, voice_id).await;
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { .. } => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Анна выходит с сервера: голос в каналах сообщества зачищается.
    anna.send(&ClientMessage::LeaveGuild { guild_id: guild.id })
        .await;
    match anna.recv_server().await {
        ServerMessage::GuildLeft { guild_id } => assert_eq!(guild_id, guild.id),
        other => panic!("expected guild_left, got {other:?}"),
    }
    // Иван: сначала voice_peer_left (выход из голоса), затем
    // guild_member_left (выход из сообщества).
    match ivan.recv_server().await {
        ServerMessage::VoicePeerLeft { channel_id, .. } => {
            assert_eq!(channel_id, voice_id);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }
    match ivan.recv_server().await {
        ServerMessage::GuildMemberLeft { guild_id, .. } => {
            assert_eq!(guild_id, guild.id);
        }
        other => panic!("expected guild_member_left, got {other:?}"),
    }

    // Членства нет: войти в канал бывшего участника нельзя.
    anna.send(&ClientMessage::JoinVoiceChannel {
        channel_id: voice_id,
    })
    .await;
    anna.recv_error(ErrorCode::ChannelNotFound).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_active_voice_channel_clears_presence() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice_id = list_voice_channel(&mut ivan, guild.id).await;
    let mut anna = invite_join(&server, &mut ivan, guild.id, "anna").await.0;
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { .. } => {}
        other => panic!("expected guild_member_joined, got {other:?}"),
    }
    join_voice(&mut anna, voice_id).await;
    join_voice(&mut ivan, voice_id).await;
    match anna.recv_server().await {
        ServerMessage::VoicePeerJoined { .. } => {}
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Владелец удаляет активный голосовой канал.
    ivan.send(&ClientMessage::DeleteChannel {
        channel_id: voice_id,
    })
    .await;
    // Событие удаления получают оба участника (включая владельца).
    for client in [&mut ivan, &mut anna] {
        match client.recv_server().await {
            ServerMessage::ChannelDeleted {
                guild_id,
                channel_id,
            } => {
                assert_eq!(guild_id, guild.id);
                assert_eq!(channel_id, voice_id);
            }
            other => panic!("expected channel_deleted, got {other:?}"),
        }
    }

    // Канала нет: повторный вход отклонён.
    anna.send(&ClientMessage::JoinVoiceChannel {
        channel_id: voice_id,
    })
    .await;
    anna.recv_error(ErrorCode::ChannelNotFound).await;
}

/// Идентификатор голосового канала «Гостиная» (стартовая пара).
async fn list_voice_channel(client: &mut WsClient, guild_id: u64) -> u64 {
    list_channels(client, guild_id)
        .await
        .into_iter()
        .find(|c| c.channel_type == ChannelType::Voice)
        .expect("голосовой канал стартовой пары")
        .id
}

/// Идентификатор текстового канала «общий» (стартовая пара).
async fn list_text_channel(client: &mut WsClient, guild_id: u64) -> u64 {
    list_channels(client, guild_id)
        .await
        .into_iter()
        .find(|c| c.channel_type == ChannelType::Text)
        .expect("текстовый канал стартовой пары")
        .id
}

async fn list_channels(client: &mut WsClient, guild_id: u64) -> Vec<protocol::ChannelInfo> {
    client.send(&ClientMessage::ListChannels { guild_id }).await;
    match client.recv_server().await {
        ServerMessage::ChannelList { channels, .. } => channels,
        other => panic!("expected channel_list, got {other:?}"),
    }
}
