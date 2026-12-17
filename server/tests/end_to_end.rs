//! Этап 11: сквозная проверка сценария «от регистрации до разговора».
//!
//! Одна временная SQLite, живой роутер Axum (та же точка сборки, что
//! и бинарник сервера) и три WebSocket-клиента:
//! - Аня — владелец сообщества «Клуб»;
//! - Борис — участник по приглашению;
//! - Вера — посторонняя, знающая идентификаторы чужих комнат.
//!
//! Сценарий покрывает строки матрицы этапа 11: создание и приглашение,
//! разделение чатов и голосовых каналов, изоляция звука между каналами,
//! отказ постороннему, обрыв связи во время отправки (идемпотентный
//! повтор), удаление активной комнаты, выход участника и повторное
//! вступление, перезапуск сервера (данные целы, права сохранены).
//!
//! Клиентские сценарии без физической гарнитуры (выбор устройств,
//! mute, локальные проверки) проверены в `client/tests` с подменой
//! аудиоадаптера (`support/fake_backend.rs`); здесь — серверная часть.

mod support;

use std::time::Duration;

use protocol::{
    frame, ChannelInfo, ChannelType, ChatMessage, ClientMessage, ErrorCode, GuildInfo,
    ServerMessage, PROTOCOL_VERSION,
};
use support::{TestServer, WsClient};

/// Пароль тестовых пользователей (правила: от 8 символов).
const PASSWORD: &str = "secret123";

// ------------------------------------------------------------------
// Хелперы протокола
// ------------------------------------------------------------------

/// Собрать валидный бинарный кадр: заголовок + псевдо-payload
/// (сервер кадры не декодирует, только проверяет заголовок).
fn test_frame(user_id: u64, seq: u32) -> Vec<u8> {
    let mut payload = vec![0xAA; 20];
    payload.extend_from_slice(&seq.to_le_bytes());
    let mut frame = frame::build_header(user_id, seq).to_vec();
    frame.append(&mut payload);
    frame
}

/// Регистрация с сохранением токена: токен нужен для переподключения
/// по `Auth` после обрыва.
async fn register_with_token(url: &str, username: &str) -> (WsClient, u64, String) {
    let mut client = WsClient::connect(url).await;
    client
        .send(&ClientMessage::Register {
            username: username.into(),
            password: PASSWORD.into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    let (user_id, _, token) = client.recv_ready().await;
    let token = token.expect("регистрация создаёт сессию с токеном");
    (client, user_id, token)
}

/// Создать сообщество и дождаться `guild_created`.
async fn create_guild(client: &mut WsClient, name: &str) -> GuildInfo {
    client
        .send(&ClientMessage::CreateGuild { name: name.into() })
        .await;
    match client.recv_server().await {
        ServerMessage::GuildCreated { guild } => guild,
        other => panic!("expected guild_created, got {other:?}"),
    }
}

/// Список комнат сообщества.
async fn list_channels(client: &mut WsClient, guild_id: u64) -> Vec<ChannelInfo> {
    client.send(&ClientMessage::ListChannels { guild_id }).await;
    match client.recv_server().await {
        ServerMessage::ChannelList { channels, .. } => channels,
        other => panic!("expected channel_list, got {other:?}"),
    }
}

/// Комната по имени (стартовая пара и созданные в сценарии).
async fn channel_by_name(client: &mut WsClient, guild_id: u64, name: &str) -> ChannelInfo {
    list_channels(client, guild_id)
        .await
        .into_iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("канал «{name}» не найден"))
}

/// Создать комнату: ответ создателю + рассылка участникам.
async fn create_channel(
    client: &mut WsClient,
    guild_id: u64,
    name: &str,
    channel_type: ChannelType,
) -> ChannelInfo {
    client
        .send(&ClientMessage::CreateChannel {
            guild_id,
            name: name.into(),
            channel_type,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelCreated { channel } => channel,
        other => panic!("expected channel_created, got {other:?}"),
    }
}

/// Подписаться на комнату: ответ `channel_subscribed`.
async fn subscribe(client: &mut WsClient, channel_id: u64) {
    client
        .send(&ClientMessage::SubscribeChannel { channel_id })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelSubscribed {
            channel_id: got, ..
        } => assert_eq!(got, channel_id),
        other => panic!("expected channel_subscribed, got {other:?}"),
    }
}

/// Отправить сообщение (ответ читается отдельно).
async fn send_message(client: &mut WsClient, channel_id: u64, request_id: &str, text: &str) {
    client
        .send(&ClientMessage::SendChatMessage {
            channel_id,
            request_id: request_id.into(),
            text: text.into(),
        })
        .await;
}

/// Дождаться подтверждения отправки с данным `request_id`.
async fn recv_ack(client: &mut WsClient, request_id: &str) -> ChatMessage {
    match client.recv_server().await {
        ServerMessage::ChatMessageSent {
            request_id: got,
            message,
        } => {
            assert_eq!(got, request_id);
            message
        }
        other => panic!("expected chat_message_sent({request_id}), got {other:?}"),
    }
}

/// Дождаться рассылки нового сообщения.
async fn recv_posted(client: &mut WsClient) -> ChatMessage {
    match client.recv_server().await {
        ServerMessage::ChatMessagePosted { message } => message,
        other => panic!("expected chat_message_posted, got {other:?}"),
    }
}

/// Загрузить историю комнаты (последняя страница).
async fn load_history(client: &mut WsClient, channel_id: u64, limit: u32) -> Vec<ChatMessage> {
    client
        .send(&ClientMessage::LoadChannelHistory {
            channel_id,
            before_id: None,
            after_id: None,
            limit,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelHistory { messages, .. } => messages,
        other => panic!("expected channel_history, got {other:?}"),
    }
}

/// Вход в голосовой канал с проверкой ответа.
async fn join_voice_checked(client: &mut WsClient, channel_id: u64) -> usize {
    client
        .send(&ClientMessage::JoinVoiceChannel { channel_id })
        .await;
    match client.recv_server().await {
        ServerMessage::VoiceChannelState {
            channel_id: got,
            members,
            ..
        } => {
            assert_eq!(got, channel_id);
            members.len()
        }
        other => panic!("expected voice_channel_state, got {other:?}"),
    }
}

/// Тишина: в течение окна ни одного текстового сообщения от сервера.
async fn expect_silence(client: &mut WsClient) {
    match tokio::time::timeout(Duration::from_millis(400), client.recv_server()).await {
        Err(_) => {}
        Ok(msg) => panic!("expected no messages, got {msg:?}"),
    }
}

/// Тишина в бинарных кадрах: в течение окна ни одного аудиокадра.
async fn expect_no_binary(client: &mut WsClient) {
    match tokio::time::timeout(Duration::from_millis(400), client.recv_binary()).await {
        Err(_) => {}
        Ok(frame) => panic!("expected no binary frames, got {} bytes", frame.len()),
    }
}

/// Количество сообщений комнаты в БД.
async fn message_count(server: &TestServer, channel_id: u64) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM messages WHERE channel_id = ?")
        .bind(channel_id as i64)
        .fetch_one(server.pool())
        .await
        .expect("count");
    count
}

// ------------------------------------------------------------------
// Сквозной сценарий
// ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn full_scenario_from_registration_to_conversation() {
    let server = TestServer::start().await;

    // --- 1. Аня регистрируется и создаёт сервер «Клуб» ---------------
    let (mut anya, anya_id) = WsClient::register(&server.url, "anya", PASSWORD).await;
    let guild = create_guild(&mut anya, "Клуб").await;

    // Стартовая пара создаётся вместе с сервером: текст + голос.
    let channels = list_channels(&mut anya, guild.id).await;
    let names: Vec<(&str, ChannelType)> = channels
        .iter()
        .map(|c| (c.name.as_str(), c.channel_type))
        .collect();
    assert_eq!(
        names,
        vec![
            ("общий", ChannelType::Text),
            ("Гостиная", ChannelType::Voice),
        ],
        "стартовая пара «общий» + «Гостиная»"
    );
    let text = channel_by_name(&mut anya, guild.id, "общий").await;
    let guest = channel_by_name(&mut anya, guild.id, "Гостиная").await;

    // --- 2. Аня приглашает Бориса -----------------------------------
    anya.send(&ClientMessage::CreateInvite { guild_id: guild.id })
        .await;
    let code = match anya.recv_server().await {
        ServerMessage::InviteCreated { code, .. } => code,
        other => panic!("expected invite_created, got {other:?}"),
    };
    let (mut boris, boris_id, boris_token) = register_with_token(&server.url, "boris").await;
    boris.send(&ClientMessage::JoinGuild { code }).await;
    match boris.recv_server().await {
        ServerMessage::GuildJoined { guild: joined } => assert_eq!(joined.id, guild.id),
        other => panic!("expected guild_joined, got {other:?}"),
    }
    match anya.recv_server().await {
        ServerMessage::GuildMemberJoined { guild_id, member } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(member.user_id, boris_id);
            assert!(!member.is_owner, "Борис — обычный участник");
        }
        other => panic!("expected guild_member_joined, got {other:?}"),
    }

    // --- 3. Переписка в «общем» ------------------------------------
    subscribe(&mut anya, text.id).await;
    subscribe(&mut boris, text.id).await;

    // Аня пишет: подтверждение и рассылка автору (он подписан),
    // Борис получает рассылку.
    send_message(&mut anya, text.id, "r-a1", "привет, Борис").await;
    let a1 = recv_ack(&mut anya, "r-a1").await;
    assert_eq!(a1.author_id, anya_id);
    assert_eq!(
        recv_posted(&mut anya).await.id,
        a1.id,
        "своя рассылка автору"
    );
    assert_eq!(recv_posted(&mut boris).await.id, a1.id);

    // Борис отвечает: зеркально.
    send_message(&mut boris, text.id, "r-b1", "привет, Аня").await;
    let b1 = recv_ack(&mut boris, "r-b1").await;
    assert_eq!(b1.author_id, boris_id);
    assert_eq!(recv_posted(&mut boris).await.id, b1.id);
    assert_eq!(recv_posted(&mut anya).await.id, b1.id);

    // --- 4. Второй чат и второй голосовой канал ---------------------
    // Ответ получает создатель (внутри хелпера), остальным участникам
    // уходит рассылка: Борис видит обе комнаты в порядке создания.
    let flood = create_channel(&mut anya, guild.id, "флуд", ChannelType::Text).await;
    let second_voice = create_channel(&mut anya, guild.id, "Вторая", ChannelType::Voice).await;
    for expected in [&flood, &second_voice] {
        match boris.recv_server().await {
            ServerMessage::ChannelCreated { channel } => assert_eq!(channel.id, expected.id),
            other => panic!("expected channel_created for boris, got {other:?}"),
        }
    }

    // --- 5. Голос в «Гостиной»: кадры доходят, чужое не слышно ------
    assert_eq!(join_voice_checked(&mut anya, guest.id).await, 1);
    assert_eq!(join_voice_checked(&mut boris, guest.id).await, 2);
    // Аня видела вход Бориса.
    match anya.recv_server().await {
        ServerMessage::VoicePeerJoined { channel_id, member } => {
            assert_eq!(channel_id, guest.id);
            assert_eq!(member.user_id, boris_id);
        }
        other => panic!("expected voice_peer_joined, got {other:?}"),
    }

    // Аня говорит — Борис слышит; Борис говорит — Аня слышит.
    anya.send_binary(test_frame(anya_id, 1)).await;
    let frame = boris.recv_binary().await;
    assert_eq!(
        &frame[..protocol::frame::HEADER_LEN],
        &frame::build_header(anya_id, 1),
        "заголовок отправителя сохранён"
    );
    boris.send_binary(test_frame(boris_id, 2)).await;
    let frame = anya.recv_binary().await;
    assert_eq!(
        &frame[..protocol::frame::HEADER_LEN],
        &frame::build_header(boris_id, 2)
    );

    // --- 6. Вера: знает ID, но не участник -------------------------
    let mut vera = WsClient::connect(&server.url).await;
    vera.send(&ClientMessage::Register {
        username: "vera".into(),
        password: PASSWORD.into(),
        version: PROTOCOL_VERSION,
    })
    .await;
    vera.recv_ready().await;

    // Своих серверов у Веры нет.
    vera.send(&ClientMessage::ListGuilds {}).await;
    match vera.recv_server().await {
        ServerMessage::GuildList { guilds } => assert!(guilds.is_empty()),
        other => panic!("expected empty guild_list, got {other:?}"),
    }
    // Чужие комнаты: единый код GuildNotFound (наличие не раскрывается).
    vera.send(&ClientMessage::ListChannels { guild_id: guild.id })
        .await;
    vera.recv_error(ErrorCode::GuildNotFound).await;
    // Чужой чат: канал существует, но членства нет — подписка,
    // история и отправка отклоняются GuildNotFound (наличие чужого
    // сообщества не раскрывается).
    vera.send(&ClientMessage::SubscribeChannel {
        channel_id: text.id,
    })
    .await;
    vera.recv_error(ErrorCode::GuildNotFound).await;
    vera.send(&ClientMessage::LoadChannelHistory {
        channel_id: text.id,
        before_id: None,
        after_id: None,
        limit: 10,
    })
    .await;
    vera.recv_error(ErrorCode::GuildNotFound).await;
    send_message(&mut vera, text.id, "r-v1", "стук в дверь").await;
    match vera.recv_server().await {
        ServerMessage::Error {
            code: ErrorCode::GuildNotFound,
            request_id,
        } => assert_eq!(request_id.as_deref(), Some("r-v1")),
        other => panic!("expected guild_not_found for send, got {other:?}"),
    }
    // Чужой голос: вход отклонён.
    vera.send(&ClientMessage::JoinVoiceChannel {
        channel_id: guest.id,
    })
    .await;
    vera.recv_error(ErrorCode::ChannelNotFound).await;

    // События чужого сообщества до Веры не доходят: Аня пишет в «общий»
    // и создаёт комнату — Вера молчит.
    send_message(&mut anya, text.id, "r-a2", "сообщение для Бориса").await;
    // Аня: подтверждение строго раньше своей рассылки.
    let a2 = recv_ack(&mut anya, "r-a2").await;
    assert_eq!(recv_posted(&mut anya).await.id, a2.id);
    anya.send(&ClientMessage::CreateChannel {
        guild_id: guild.id,
        name: "Третий".into(),
        channel_type: ChannelType::Text,
    })
    .await;
    // Борис: рассылка сообщения раньше события создания комнаты.
    assert_eq!(recv_posted(&mut boris).await.id, a2.id);
    match boris.recv_server().await {
        ServerMessage::ChannelCreated { channel } => assert_eq!(channel.name, "Третий"),
        other => panic!("expected channel_created for boris, got {other:?}"),
    }
    match anya.recv_server().await {
        ServerMessage::ChannelCreated { channel } => assert_eq!(channel.name, "Третий"),
        other => panic!("expected channel_created for anya, got {other:?}"),
    }
    expect_silence(&mut vera).await;
    // Сообщение Веры в БД не попало.
    assert_eq!(
        message_count(&server, text.id).await,
        3,
        "r-a1, r-b1, r-a2: сообщение Веры отклонено"
    );

    // --- 7. Изоляция звука между двумя голосовыми каналами ----------
    // Аня переходит в «Вторую»: атомарно покидает «Гостиную».
    assert_eq!(join_voice_checked(&mut anya, second_voice.id).await, 1);
    match boris.recv_server().await {
        ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        } => {
            assert_eq!(channel_id, guest.id, "ушёл из «Гостиной»");
            assert_eq!(user_id, anya_id);
        }
        other => panic!("expected voice_peer_left, got {other:?}"),
    }
    // Борис (в «Гостиной») говорит — Аня (в «Второй») не слышит.
    boris.send_binary(test_frame(boris_id, 3)).await;
    expect_no_binary(&mut anya).await;
    // Аня говорит в «Второй» — Борис её не слышит.
    anya.send_binary(test_frame(anya_id, 4)).await;
    expect_no_binary(&mut boris).await;
    // Звонок не прервался навигацией по чатам: Аня продолжает
    // переписку из «Второй» комнаты голоса.
    send_message(&mut anya, text.id, "r-a3", "пишу из второй комнаты").await;
    let a3 = recv_ack(&mut anya, "r-a3").await;
    assert_eq!(recv_posted(&mut anya).await.id, a3.id);
    assert_eq!(recv_posted(&mut boris).await.id, a3.id);

    // --- 8. Обрыв связи во время отправки ---------------------------
    // Борис отправляет сообщение и рвёт соединение, не дождавшись
    // подтверждения (сервер его уже мог сохранить). Закрытие с
    // ограничением ожидания: обрыв не должен вечно ждать handshake.
    send_message(&mut boris, text.id, "r-drop", "сообщение до обрыва").await;
    let _ = tokio::time::timeout(Duration::from_millis(500), boris.ws.close(None)).await;
    // Переподключение по токену: сессия жива (обрыв токен не отзывает).
    let mut boris2 = WsClient::connect(&server.url).await;
    boris2
        .send(&ClientMessage::Auth {
            token: boris_token,
            version: PROTOCOL_VERSION,
        })
        .await;
    let (reconnected_id, _, auth_token) = boris2.recv_ready().await;
    assert_eq!(reconnected_id, boris_id, "та же учётная запись");
    assert!(auth_token.is_none(), "auth не создаёт новую сессию");
    // Идемпотентный повтор с тем же ключом: прежнее сообщение,
    // без новой записи и рассылки.
    send_message(&mut boris2, text.id, "r-drop", "сообщение до обрыва").await;
    let retried = recv_ack(&mut boris2, "r-drop").await;
    // История цела и без дублей: r-a1, r-b1, r-a2, r-a3, r-drop.
    let history = load_history(&mut boris2, text.id, 20).await;
    assert_eq!(history.len(), 5);
    assert_eq!(history[4].text, "сообщение до обрыва");
    assert_eq!(history[4].id, retried.id, "повтор вернул то же сообщение");
    assert_eq!(
        message_count(&server, text.id).await,
        5,
        "повтор не продублировал запись"
    );
    // Рассылка до обрыва дошла до подписчика: Аня получила сообщение.
    match anya.recv_server().await {
        ServerMessage::ChatMessagePosted { message } => {
            assert_eq!(message.text, "сообщение до обрыва");
        }
        other => panic!("expected posted for anya, got {other:?}"),
    }

    // --- 9. Удаление активной комнаты и выход участника -------------
    // Аня удаляет «Вторую», в которой сама находится.
    anya.send(&ClientMessage::DeleteChannel {
        channel_id: second_voice.id,
    })
    .await;
    for client in [&mut anya, &mut boris2] {
        match client.recv_server().await {
            ServerMessage::ChannelDeleted {
                guild_id,
                channel_id,
            } => {
                assert_eq!(guild_id, guild.id);
                assert_eq!(channel_id, second_voice.id);
            }
            other => panic!("expected channel_deleted, got {other:?}"),
        }
    }
    // Канала нет: повторный вход отклонён.
    anya.send(&ClientMessage::JoinVoiceChannel {
        channel_id: second_voice.id,
    })
    .await;
    anya.recv_error(ErrorCode::ChannelNotFound).await;

    // Борис вышел из голоса при обрыве сокета (присутствие чистится
    // сервером) и теперь покидает сообщество: выход участника.
    boris2
        .send(&ClientMessage::LeaveGuild { guild_id: guild.id })
        .await;
    match boris2.recv_server().await {
        ServerMessage::GuildLeft { guild_id } => assert_eq!(guild_id, guild.id),
        other => panic!("expected guild_left, got {other:?}"),
    }
    match anya.recv_server().await {
        ServerMessage::GuildMemberLeft { guild_id, user_id } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(user_id, boris_id);
        }
        other => panic!("expected guild_member_left, got {other:?}"),
    }
    // Выйдяший теряет доступ к комнатам сообщества.
    boris2
        .send(&ClientMessage::ListChannels { guild_id: guild.id })
        .await;
    boris2.recv_error(ErrorCode::GuildNotFound).await;
    // Повторное вступление по новому приглашению владельца.
    anya.send(&ClientMessage::CreateInvite { guild_id: guild.id })
        .await;
    let code2 = match anya.recv_server().await {
        ServerMessage::InviteCreated { code, .. } => code,
        other => panic!("expected invite_created, got {other:?}"),
    };
    boris2.send(&ClientMessage::JoinGuild { code: code2 }).await;
    match boris2.recv_server().await {
        ServerMessage::GuildJoined { guild: joined } => assert_eq!(joined.id, guild.id),
        other => panic!("expected guild_joined, got {other:?}"),
    }
    match anya.recv_server().await {
        ServerMessage::GuildMemberJoined { guild_id, member } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(member.user_id, boris_id)
        }
        other => panic!("expected guild_member_joined, got {other:?}"),
    }

    // --- 10. Перезапуск сервера -------------------------------------
    // Снимок файла БД (WAL сброшен в основной файл) и «перезапуск»:
    // второй сервер поверх снимка, миграции идемпотентны.
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(server.pool())
        .await;
    let restart_path =
        std::env::temp_dir().join(format!("rast_rupor_e2e_restart_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&restart_path);
    std::fs::copy(server.db_file(), &restart_path).expect("copy db");
    drop(server); // первый сервер остановлен, его файл БД удалён

    let server2 =
        TestServer::start_at(restart_path.clone(), server::di::SessionSettings::default()).await;

    // Владельцы находят свои серверы и комнаты; история цела.
    let (mut anya2, anya_id2) = WsClient::login(&server2.url, "anya", PASSWORD).await;
    let (mut boris3, boris_id3) = WsClient::login(&server2.url, "boris", PASSWORD).await;
    assert_eq!(anya_id2, anya_id);
    assert_eq!(boris_id3, boris_id);

    anya2.send(&ClientMessage::ListGuilds {}).await;
    match anya2.recv_server().await {
        ServerMessage::GuildList { guilds } => {
            assert_eq!(guilds.len(), 1);
            assert_eq!(guilds[0].name, "Клуб");
            assert_eq!(guilds[0].owner_id, anya_id);
        }
        other => panic!("expected guild_list, got {other:?}"),
    }
    // Порядок списка — по позиции комнаты: «Вторая» удалена, её
    // место не занимает «флуд» (позиции стабильны).
    let expected_channels = vec!["общий", "Гостиная", "флуд", "Третий"];
    for client in [&mut anya2, &mut boris3] {
        let names: Vec<String> = list_channels(client, guild.id)
            .await
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, expected_channels, "комнаты пережили перезапуск");
    }
    let history = load_history(&mut anya2, text.id, 20).await;
    assert_eq!(history.len(), 5, "история целая");
    assert_eq!(history[0].text, "привет, Борис");
    assert_eq!(history[4].text, "сообщение до обрыва");

    // Борис не может управлять сервером: переименование — только
    // владелец; после перезапуска право сохраняется.
    boris3
        .send(&ClientMessage::RenameGuild {
            guild_id: guild.id,
            name: "Захват".into(),
        })
        .await;
    boris3.recv_error(ErrorCode::NotGuildOwner).await;
    // Владелец переименовал — событие получили оба участника.
    anya2
        .send(&ClientMessage::RenameGuild {
            guild_id: guild.id,
            name: "Клуб 2".into(),
        })
        .await;
    for client in [&mut anya2, &mut boris3] {
        match client.recv_server().await {
            ServerMessage::GuildRenamed { name, .. } => assert_eq!(name, "Клуб 2"),
            other => panic!("expected guild_renamed, got {other:?}"),
        }
    }

    let _ = std::fs::remove_file(&restart_path);
    let _ = std::fs::remove_file(format!("{}-wal", restart_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", restart_path.display()));
}
