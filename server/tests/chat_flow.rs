//! Этап 06 ТЗ: текстовый чат комнат сообществ.
//!
//! Покрывает приёмку этапа: одновременная отправка двумя клиентами;
//! идемпотентный повтор запроса и отказ ключа с другим текстом;
//! страницы истории без пропусков и с догрузкой после обрыва;
//! сообщение в момент подписки (курсор `latest_message_id`);
//! потеря соединения и восстановление через историю; перезапуск
//! сервера (сообщения хранятся в БД); удаление комнаты (история
//! удаляется вместе с ней, соседний канал продолжает работать);
//! запрет чтения и рассылки после выхода из сообщества; отсутствие
//! событий и записей при откате записи; валидация текста и
//! идентификатора запроса; частотный лимит отправки.

mod support;

use std::time::Duration;

use protocol::{
    ChannelInfo, ChannelType, ChatMessage, ClientMessage, ErrorCode, GuildInfo, ServerMessage,
    HISTORY_PAGE_MAX, MESSAGE_MAX_LEN, REQUEST_ID_MAX_LEN,
};
use support::{TestServer, WsClient};

/// Создать сервер и дождаться `guild_created`.
async fn create_guild(client: &mut WsClient, name: &str) -> GuildInfo {
    client
        .send(&ClientMessage::CreateGuild { name: name.into() })
        .await;
    match client.recv_server().await {
        ServerMessage::GuildCreated { guild } => guild,
        other => panic!("expected guild_created, got {other:?}"),
    }
}

/// Вступить по коду приглашения (владелец создаёт и передаёт код).
async fn join_via_invite(owner: &mut WsClient, guild_id: u64) -> String {
    owner.send(&ClientMessage::CreateInvite { guild_id }).await;
    match owner.recv_server().await {
        ServerMessage::InviteCreated { code, .. } => code,
        other => panic!("expected invite_created, got {other:?}"),
    }
}

/// Запросить список комнат и дождаться `channel_list`.
async fn list_channels(client: &mut WsClient, guild_id: u64) -> Vec<ChannelInfo> {
    client.send(&ClientMessage::ListChannels { guild_id }).await;
    match client.recv_server().await {
        ServerMessage::ChannelList {
            guild_id: got,
            channels,
        } => {
            assert_eq!(got, guild_id);
            channels
        }
        other => panic!("expected channel_list, got {other:?}"),
    }
}

/// Комната сервера по имени.
async fn channel_by_name(client: &mut WsClient, guild_id: u64, name: &str) -> ChannelInfo {
    list_channels(client, guild_id)
        .await
        .into_iter()
        .find(|c| c.name == name)
        .expect("channel exists")
}

/// Создать текстовую комнату и дождаться `channel_created`.
async fn create_text_channel(client: &mut WsClient, guild_id: u64, name: &str) -> ChannelInfo {
    client
        .send(&ClientMessage::CreateChannel {
            guild_id,
            name: name.into(),
            channel_type: ChannelType::Text,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelCreated { channel } => channel,
        other => panic!("expected channel_created, got {other:?}"),
    }
}

/// Вычитать рассылку `channel_created` о новой комнате у участника,
/// не являющегося её создателем (создание транслируется всем).
async fn drain_channel_created(client: &mut WsClient) {
    match client.recv_server().await {
        ServerMessage::ChannelCreated { .. } => {}
        other => panic!("expected channel_created broadcast, got {other:?}"),
    }
}

/// Подписаться на комнату и дождаться `channel_subscribed`:
/// вернуть курсор `latest_message_id`.
async fn subscribe(client: &mut WsClient, channel_id: u64) -> u64 {
    client
        .send(&ClientMessage::SubscribeChannel { channel_id })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelSubscribed {
            channel_id: got,
            latest_message_id,
        } => {
            assert_eq!(got, channel_id);
            latest_message_id
        }
        other => panic!("expected channel_subscribed, got {other:?}"),
    }
}

/// Отправить сообщение (ответ проверяется отдельно).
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

/// Дождаться ошибки с кодом и привязкой к запросу.
async fn recv_error_with_request(client: &mut WsClient, code: ErrorCode, request_id: Option<&str>) {
    match client.recv_server().await {
        ServerMessage::Error {
            code: got,
            request_id: rid,
        } => {
            assert_eq!(got, code, "код ошибки");
            assert_eq!(rid.as_deref(), request_id, "привязка к запросу");
        }
        other => panic!("expected error {code:?} (request_id={request_id:?}), got {other:?}"),
    }
}

/// Загрузить страницу истории и вернуть сообщения.
async fn load_history(
    client: &mut WsClient,
    channel_id: u64,
    before_id: Option<u64>,
    after_id: Option<u64>,
    limit: u32,
) -> Vec<ChatMessage> {
    client
        .send(&ClientMessage::LoadChannelHistory {
            channel_id,
            before_id,
            after_id,
            limit,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::ChannelHistory {
            channel_id: got,
            messages,
        } => {
            assert_eq!(got, channel_id);
            messages
        }
        other => panic!("expected channel_history, got {other:?}"),
    }
}

/// Ожидаемая ошибка загрузки истории.
async fn load_history_expect_error(client: &mut WsClient, channel_id: u64, code: ErrorCode) {
    client
        .send(&ClientMessage::LoadChannelHistory {
            channel_id,
            before_id: None,
            after_id: None,
            limit: 10,
        })
        .await;
    match client.recv_server().await {
        ServerMessage::Error { code: got, .. } => assert_eq!(got, code),
        other => panic!("expected error {code:?}, got {other:?}"),
    }
}

/// Прочитать `n` сообщений подряд (порядок доставки).
async fn recv_n(client: &mut WsClient, n: usize) -> Vec<ServerMessage> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(client.recv_server().await);
    }
    out
}

/// Тишина: в течение окна ни одного сообщения от сервера.
async fn expect_silence(client: &mut WsClient) {
    match tokio::time::timeout(Duration::from_millis(400), client.recv_server()).await {
        Err(_) => {}
        Ok(msg) => panic!("expected no messages, got {msg:?}"),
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

/// Идентификаторы сообщений (порядок ответа).
fn ids(messages: &[ChatMessage]) -> Vec<u64> {
    messages.iter().map(|m| m.id).collect()
}

/// Иван и Анна в одном сообществе; вернуть `(guild, текстовая комната)`.
async fn guild_with_two_members(
    ivan: &mut WsClient,
    anna: &mut WsClient,
) -> (GuildInfo, ChannelInfo) {
    let guild = create_guild(ivan, "Клуб").await;
    let code = join_via_invite(ivan, guild.id).await;
    anna.send(&ClientMessage::JoinGuild { code }).await;
    match anna.recv_server().await {
        ServerMessage::GuildJoined { .. } => {}
        other => panic!("expected guild_joined, got {other:?}"),
    }
    let _ = ivan.recv_server().await; // guild_member_joined владельцу
    let text = channel_by_name(ivan, guild.id, "общий").await;
    (guild, text)
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_send_delivers_to_subscribers() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    // Подписка обоих до отправки: рассылка детерминирована.
    subscribe(&mut ivan, text.id).await;
    subscribe(&mut anna, text.id).await;

    // Одновременная отправка двух клиентов: оба сообщения сохранены,
    // оба доставлены подписчикам (включая авторов).
    tokio::join!(
        send_message(&mut ivan, text.id, "ivan-1", "от ивана"),
        send_message(&mut anna, text.id, "anna-1", "от анны"),
    );

    // Иван (автор и подписчик): подтверждение строго раньше рассылки
    // (детерминированный порядок: ответ текущей итерации цикла,
    // рассылка — через очередь сокета), затем две рассылки.
    let ivan_messages = recv_n(&mut ivan, 3).await;
    match &ivan_messages[0] {
        ServerMessage::ChatMessageSent {
            request_id,
            message,
        } => {
            assert_eq!(request_id, "ivan-1");
            assert_eq!(message.text, "от ивана");
            assert_eq!(message.author_id, ivan_id);
            assert_eq!(message.author_name, "ivan", "автор из БД, не из запроса");
            assert!(message.id > 0, "стабильный идентификатор");
            assert!(message.sent_at > 0, "серверное время");
        }
        other => panic!("expected ack first, got {other:?}"),
    }
    // Порядок двух рассылок между клиентами не детерминирован —
    // сравниваем как набор.
    let mut ivan_posted_ids: Vec<u64> = ivan_messages[1..]
        .iter()
        .map(|m| match m {
            ServerMessage::ChatMessagePosted { message } => message.id,
            other => panic!("expected posted, got {other:?}"),
        })
        .collect();
    let ack_id = match &ivan_messages[0] {
        ServerMessage::ChatMessageSent { message, .. } => message.id,
        _ => unreachable!(),
    };
    ivan_posted_ids.sort_unstable();
    assert!(
        ivan_posted_ids.contains(&ack_id),
        "своё сообщение в рассылке"
    );
    assert_ne!(ivan_posted_ids[0], ivan_posted_ids[1], "оба сообщения");

    // Анна: её подтверждение и две рассылки (набор).
    let anna_messages = recv_n(&mut anna, 3).await;
    let mut anna_acked = None;
    let mut anna_posted_ids: Vec<u64> = Vec::new();
    for m in anna_messages {
        match m {
            ServerMessage::ChatMessageSent {
                request_id,
                message,
            } => {
                assert_eq!(request_id, "anna-1");
                anna_acked = Some(message.id);
            }
            ServerMessage::ChatMessagePosted { message } => anna_posted_ids.push(message.id),
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(anna_acked.is_some(), "подтверждение автора");
    anna_posted_ids.sort_unstable();
    assert_eq!(anna_posted_ids.len(), 2, "обе рассылки доставлены");

    // Оба сообщения в БД.
    assert_eq!(message_count(&server, text.id).await, 2);

    // Соседний канал: рассылка только подписчикам комнаты.
    let second = create_text_channel(&mut ivan, _guild.id, "чат-2").await;
    drain_channel_created(&mut anna).await; // рассылка участнику
    subscribe(&mut ivan, second.id).await;
    send_message(&mut ivan, second.id, "ivan-2", "в соседний").await;
    let ack = recv_ack(&mut ivan, "ivan-2").await;
    assert_eq!(ack.text, "в соседний");
    assert_eq!(recv_posted(&mut ivan).await.id, ack.id, "рассылка автору");
    // Анна подписана только на «общий»: сообщений соседнего канала
    // она не получает.
    expect_silence(&mut anna).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribe_to_voice_channel_is_rejected() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let voice = channel_by_name(&mut ivan, guild.id, "Гостиная").await;

    // Подписка на голосовую комнату отклоняется.
    ivan.send(&ClientMessage::SubscribeChannel {
        channel_id: voice.id,
    })
    .await;
    ivan.recv_error(ErrorCode::NotTextChannel).await;

    // История голосовой комнаты отклоняется.
    load_history_expect_error(&mut ivan, voice.id, ErrorCode::NotTextChannel).await;

    // Отправка в голосовую комнату отклоняется с привязкой к запросу.
    send_message(&mut ivan, voice.id, "voice-1", "текст").await;
    recv_error_with_request(&mut ivan, ErrorCode::NotTextChannel, Some("voice-1")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn idempotent_retry_and_conflict() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    subscribe(&mut anna, text.id).await;

    // Первая отправка: подтверждение и рассылка.
    send_message(&mut ivan, text.id, "dup", "текст").await;
    let first = recv_ack(&mut ivan, "dup").await;
    assert_eq!(
        recv_posted(&mut anna).await.id,
        first.id,
        "рассылка — то же сообщение"
    );

    // Повтор запроса: тот же ключ, тот же текст — прежнее сообщение,
    // без новой записи и без повторной рассылки.
    send_message(&mut ivan, text.id, "dup", "текст").await;
    let retry = recv_ack(&mut ivan, "dup").await;
    assert_eq!(retry.id, first.id, "идемпотентность: тот же идентификатор");
    expect_silence(&mut anna).await;
    assert_eq!(message_count(&server, text.id).await, 1);

    // Повтор ключа с пробелами по краям: текст нормализуется,
    // ключ тот же — прежний текст считается совпадением.
    send_message(&mut ivan, text.id, "dup", "  текст  ").await;
    let trimmed = recv_ack(&mut ivan, "dup").await;
    assert_eq!(trimmed.id, first.id);
    assert_eq!(trimmed.text, "текст");
    expect_silence(&mut anna).await;
    assert_eq!(message_count(&server, text.id).await, 1);

    // Повтор ключа с другим текстом: отклоняется, запись не меняется.
    send_message(&mut ivan, text.id, "dup", "другой текст").await;
    recv_error_with_request(&mut ivan, ErrorCode::RequestIdConflict, Some("dup")).await;
    expect_silence(&mut anna).await;
    assert_eq!(message_count(&server, text.id).await, 1);

    // Другой ключ — новое сообщение (тот же текст допустим).
    send_message(&mut ivan, text.id, "other", "текст").await;
    let second = recv_ack(&mut ivan, "other").await;
    assert_ne!(second.id, first.id);
    assert_eq!(message_count(&server, text.id).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn history_pages_have_no_gaps() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;

    // 10 сообщений: по 5 от каждого (частотный лимит — на пользователя).
    for i in 1..=5 {
        send_message(
            &mut ivan,
            text.id,
            &format!("i{i}"),
            &format!("сообщение {i}"),
        )
        .await;
        recv_ack(&mut ivan, &format!("i{i}")).await;
    }
    for i in 1..=5 {
        send_message(
            &mut anna,
            text.id,
            &format!("a{i}"),
            &format!("сообщение {i}"),
        )
        .await;
        recv_ack(&mut anna, &format!("a{i}")).await;
    }

    // Без курсора: последние 3 сообщения, хронологический порядок
    // (по возрастанию ID).
    let last = load_history(&mut anna, text.id, None, None, 3).await;
    assert_eq!(last.len(), 3);
    assert!(ids(&last).windows(2).all(|w| w[0] < w[1]), "возрастание");
    assert_eq!(last[2].author_name, "anna");

    // Прокрутка вверх (before_id): страницы стыкуются в полный
    // хронологический список без пропусков и дублей.
    let page_b = load_history(&mut anna, text.id, Some(last[0].id), None, 3).await;
    let page_a = load_history(&mut anna, text.id, Some(page_b[0].id), None, 3).await;
    let page_start = load_history(&mut anna, text.id, Some(page_a[0].id), None, 3).await;
    assert!(
        ids(&page_b).iter().all(|id| *id < last[0].id),
        "старше курсора"
    );
    assert!(page_start.is_empty() || ids(&page_start).iter().all(|id| *id < page_a[0].id));

    let mut all = Vec::new();
    all.extend(page_start);
    all.extend(page_a);
    all.extend(page_b);
    all.extend(last);
    assert_eq!(all.len(), 10, "все сообщения получены страницами");
    assert!(
        ids(&all).windows(2).all(|w| w[0] < w[1]),
        "порядок без разрывов"
    );
    let unique: std::collections::HashSet<u64> = ids(&all).iter().copied().collect();
    assert_eq!(unique.len(), 10, "без дублей");
    assert_eq!(all[0].author_name, "ivan", "самое раннее сообщение");

    // Догрузка вперёд (after_id): страница новее курсора.
    let forward = load_history(&mut anna, text.id, None, Some(all[3].id), 3).await;
    assert_eq!(ids(&forward), vec![all[4].id, all[5].id, all[6].id]);
    // После последнего сообщения: пусто.
    let beyond = load_history(&mut anna, text.id, None, Some(all[9].id), 3).await;
    assert!(beyond.is_empty());

    // Некорректные запросы: оба курсора, граница размера страницы.
    anna.send(&ClientMessage::LoadChannelHistory {
        channel_id: text.id,
        before_id: Some(all[5].id),
        after_id: Some(all[2].id),
        limit: 3,
    })
    .await;
    anna.recv_error(ErrorCode::InvalidHistoryQuery).await;

    anna.send(&ClientMessage::LoadChannelHistory {
        channel_id: text.id,
        before_id: None,
        after_id: None,
        limit: 0,
    })
    .await;
    anna.recv_error(ErrorCode::InvalidHistoryQuery).await;

    anna.send(&ClientMessage::LoadChannelHistory {
        channel_id: text.id,
        before_id: None,
        after_id: None,
        limit: HISTORY_PAGE_MAX + 1,
    })
    .await;
    anna.recv_error(ErrorCode::InvalidHistoryQuery).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribe_cursor_and_unsubscribe() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;

    // Два сообщения до подписки Анны.
    send_message(&mut ivan, text.id, "m1", "первое").await;
    let m1 = recv_ack(&mut ivan, "m1").await;
    send_message(&mut ivan, text.id, "m2", "второе").await;
    let m2 = recv_ack(&mut ivan, "m2").await;

    // Подписка: курсор — максимальный ID на момент подписки.
    // Разрыва между подпиской и чтением истории нет: сообщения,
    // сохранённые до регистрации подписки, входят в курсор.
    let latest = subscribe(&mut anna, text.id).await;
    assert_eq!(latest, m2.id);
    let history = load_history(&mut anna, text.id, None, None, 10).await;
    assert_eq!(ids(&history), vec![m1.id, m2.id]);

    // Сообщение в момент подписки (после регистрации): доедет
    // рассылкой — подписка уже активна.
    send_message(&mut ivan, text.id, "m3", "третье").await;
    let m3 = recv_ack(&mut ivan, "m3").await;
    assert_eq!(recv_posted(&mut anna).await.id, m3.id);

    // Отписка: идемпотентна, ответа не требует; рассылка прекращается.
    anna.send(&ClientMessage::UnsubscribeChannel {
        channel_id: text.id,
    })
    .await;
    send_message(&mut ivan, text.id, "m4", "четвёртое").await;
    let m4 = recv_ack(&mut ivan, "m4").await;
    expect_silence(&mut anna).await;

    // Повторная отписка: без ошибок и паники.
    anna.send(&ClientMessage::UnsubscribeChannel {
        channel_id: text.id,
    })
    .await;

    // Новая подписка: курсор догнал пропущенное.
    let latest = subscribe(&mut anna, text.id).await;
    assert_eq!(latest, m4.id);
    let history = load_history(&mut anna, text.id, None, None, 10).await;
    assert_eq!(ids(&history), vec![m1.id, m2.id, m3.id, m4.id]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_recovers_missed_messages() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    subscribe(&mut anna, text.id).await;

    // До обрыва: доставка работает.
    send_message(&mut ivan, text.id, "c1", "до обрыва").await;
    let m1 = recv_ack(&mut ivan, "c1").await;
    assert_eq!(recv_posted(&mut anna).await.id, m1.id);

    // Потеря соединения: сокет Анны закрывается, подписки снимаются.
    drop(anna);

    // Сообщения в отсутствие подписчика сохраняются.
    send_message(&mut ivan, text.id, "c2", "пропущено 1").await;
    let m2 = recv_ack(&mut ivan, "c2").await;
    send_message(&mut ivan, text.id, "c3", "пропущено 2").await;
    let m3 = recv_ack(&mut ivan, "c3").await;

    // Переподключение: курсор подписки догнал пропущенное, история
    // догружается страницей по after_id (восстановление после обрыва).
    let (mut anna2, _) = WsClient::login(&server.url, "anna", "secret123").await;
    let latest = subscribe(&mut anna2, text.id).await;
    assert_eq!(latest, m3.id);

    let gap = load_history(&mut anna2, text.id, None, Some(m1.id), 10).await;
    assert_eq!(ids(&gap), vec![m2.id, m3.id], "догрузка пропусков");

    let full = load_history(&mut anna2, text.id, None, None, 10).await;
    assert_eq!(ids(&full), vec![m1.id, m2.id, m3.id]);
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_survive_restart() {
    // База создаётся заранее: после «перезапуска» нужен снимок файла.
    let db_path =
        std::env::temp_dir().join(format!("rast_rupor_chat_restart_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let server =
        TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;
    let text = channel_by_name(&mut ivan, guild.id, "общий").await;

    // Три сообщения до перезапуска.
    let mut expected = Vec::new();
    for i in 1..=3 {
        send_message(
            &mut ivan,
            text.id,
            &format!("r{i}"),
            &format!("до перезапуска {i}"),
        )
        .await;
        expected.push(recv_ack(&mut ivan, &format!("r{i}")).await);
    }

    // Снимок файла (WAL сброшен в основной файл) и «перезапуск».
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(server.pool())
        .await;
    let restart_path = std::env::temp_dir().join(format!(
        "rast_rupor_chat_restart_new_{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&restart_path);
    std::fs::copy(&db_path, &restart_path).expect("copy db");
    drop(server);

    let server2 = TestServer::start_at(restart_path, server::di::SessionSettings::default()).await;
    let (mut ivan2, _) = WsClient::login(&server2.url, "ivan", "secret123").await;

    // История цела: те же идентификаторы, тексты и авторы.
    let history = load_history(&mut ivan2, text.id, None, None, 10).await;
    assert_eq!(ids(&history), ids(&expected));
    for (got, want) in history.iter().zip(&expected) {
        assert_eq!(got.text, want.text);
        assert_eq!(got.author_id, want.author_id);
        assert_eq!(got.sent_at, want.sent_at);
    }

    // Отправка после перезапуска: новый ключ — новое сообщение.
    send_message(&mut ivan2, text.id, "r4", "после перезапуска").await;
    let fourth = recv_ack(&mut ivan2, "r4").await;
    assert_eq!(fourth.text, "после перезапуска");
    assert_eq!(message_count(&server2, text.id).await, 4);

    // Повтор старого ключа после перезапуска: прежнее сообщение.
    send_message(&mut ivan2, text.id, "r1", "до перезапуска 1").await;
    let replay = recv_ack(&mut ivan2, "r1").await;
    assert_eq!(replay.id, expected[0].id);
    assert_eq!(message_count(&server2, text.id).await, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_delete_removes_history() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    let second = create_text_channel(&mut ivan, guild.id, "чат-2").await;
    drain_channel_created(&mut anna).await; // рассылка участнику
    subscribe(&mut anna, text.id).await;

    // Сообщения в оба канала.
    send_message(&mut ivan, text.id, "d1", "в удаляемом").await;
    let m1 = recv_ack(&mut ivan, "d1").await;
    assert_eq!(recv_posted(&mut anna).await.id, m1.id);
    send_message(&mut ivan, second.id, "d2", "в соседнем").await;
    let m2 = recv_ack(&mut ivan, "d2").await;

    // Удаление комнаты: событие всем участникам сообщества.
    ivan.send(&ClientMessage::DeleteChannel {
        channel_id: text.id,
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::ChannelDeleted {
            guild_id,
            channel_id,
        } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(channel_id, text.id);
        }
        other => panic!("expected channel_deleted, got {other:?}"),
    }
    match anna.recv_server().await {
        ServerMessage::ChannelDeleted { channel_id, .. } => assert_eq!(channel_id, text.id),
        other => panic!("expected channel_deleted for anna, got {other:?}"),
    }

    // История удалённой комнаты удалена вместе с ней (CASCADE):
    // содержимое чата исчезает без следов и не восстанавливается.
    assert_eq!(message_count(&server, text.id).await, 0);
    assert_eq!(
        message_count(&server, second.id).await,
        1,
        "соседний канал не затронут"
    );

    // Доступ к чату удалённой комнаты закрыт: подписка, история
    // и отправка отклоняются.
    ivan.send(&ClientMessage::SubscribeChannel {
        channel_id: text.id,
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNotFound).await;

    load_history_expect_error(&mut ivan, text.id, ErrorCode::ChannelNotFound).await;

    send_message(&mut ivan, text.id, "d3", "после удаления").await;
    recv_error_with_request(&mut ivan, ErrorCode::ChannelNotFound, Some("d3")).await;

    // Чат соседнего канала продолжает работать.
    let latest = subscribe(&mut anna, second.id).await;
    assert_eq!(latest, m2.id);
    let history = load_history(&mut anna, second.id, None, None, 10).await;
    assert_eq!(ids(&history), vec![m2.id]);
    send_message(&mut ivan, second.id, "d4", "продолжение").await;
    let m3 = recv_ack(&mut ivan, "d4").await;
    assert_eq!(recv_posted(&mut anna).await.id, m3.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn leave_guild_stops_chat() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    let (guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    subscribe(&mut anna, text.id).await;

    // До выхода: доставка работает.
    send_message(&mut ivan, text.id, "l1", "до выхода").await;
    let m1 = recv_ack(&mut ivan, "l1").await;
    assert_eq!(recv_posted(&mut anna).await.id, m1.id);

    // Выход из сообщества: подтверждение ушедшему, событие остальным.
    anna.send(&ClientMessage::LeaveGuild { guild_id: guild.id })
        .await;
    match anna.recv_server().await {
        ServerMessage::GuildLeft { guild_id } => assert_eq!(guild_id, guild.id),
        other => panic!("expected guild_left, got {other:?}"),
    }
    match ivan.recv_server().await {
        ServerMessage::GuildMemberLeft { user_id, .. } => assert_eq!(user_id, anna_id),
        other => panic!("expected guild_member_left, got {other:?}"),
    }

    // Выход прекращает рассылку: новое сообщение Анне не доставляется.
    send_message(&mut ivan, text.id, "l2", "после выхода").await;
    let after_leave = recv_ack(&mut ivan, "l2").await;
    assert_eq!(after_leave.text, "после выхода");
    expect_silence(&mut anna).await;
    // Сообщение сохранено: отправка разрешена автору-участнику.
    assert_eq!(message_count(&server, text.id).await, 2);

    // Чтение и отправка после выхода запрещены: проверка доступа
    // при каждой операции.
    anna.send(&ClientMessage::SubscribeChannel {
        channel_id: text.id,
    })
    .await;
    anna.recv_error(ErrorCode::GuildNotFound).await;

    load_history_expect_error(&mut anna, text.id, ErrorCode::GuildNotFound).await;

    send_message(&mut anna, text.id, "l3", "чужое").await;
    recv_error_with_request(&mut anna, ErrorCode::GuildNotFound, Some("l3")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_insert_rolls_back_without_events() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let (_guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;
    subscribe(&mut anna, text.id).await;

    // Сбой на уровне БД: триггер отклоняет запись сообщения.
    sqlx::query(
        "CREATE TRIGGER block_message BEFORE INSERT ON messages \
         BEGIN SELECT RAISE(ABORT, 'message insert blocked'); END",
    )
    .execute(server.pool())
    .await
    .expect("create trigger");

    // Откат: ошибка с привязкой к запросу, событий ни у кого нет,
    // записей нет; ключ идемпотентности не израсходован.
    send_message(&mut ivan, text.id, "rb", "текст").await;
    recv_error_with_request(&mut ivan, ErrorCode::Internal, Some("rb")).await;
    expect_silence(&mut anna).await;
    assert_eq!(message_count(&server, text.id).await, 0);

    // После удаления сбоя та же отправка проходит: откат не оставил
    // следов, включая ключ запроса.
    sqlx::query("DROP TRIGGER block_message")
        .execute(server.pool())
        .await
        .expect("drop trigger");
    send_message(&mut ivan, text.id, "rb", "текст").await;
    let ack = recv_ack(&mut ivan, "rb").await;
    assert_eq!(recv_posted(&mut anna).await.id, ack.id);
    assert_eq!(message_count(&server, text.id).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn message_text_and_request_id_validation() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;
    let (mut petr, _) = WsClient::register(&server.url, "petr", "secret123").await;

    let (guild, text) = guild_with_two_members(&mut ivan, &mut anna).await;

    // Пустой текст и только пробелы отклоняются.
    send_message(&mut ivan, text.id, "v1", "").await;
    recv_error_with_request(&mut ivan, ErrorCode::EmptyMessage, Some("v1")).await;
    send_message(&mut ivan, text.id, "v2", "   ").await;
    recv_error_with_request(&mut ivan, ErrorCode::EmptyMessage, Some("v2")).await;

    // Длина: MESSAGE_MAX_LEN символов — граница допустимого,
    // больше — отклоняется.
    send_message(&mut ivan, text.id, "v3", &"я".repeat(MESSAGE_MAX_LEN + 1)).await;
    recv_error_with_request(&mut ivan, ErrorCode::MessageTooLong, Some("v3")).await;

    // Управляющие символы (кроме перевода строки и табуляции) — нет.
    send_message(&mut ivan, text.id, "v4", "nul\0byte").await;
    recv_error_with_request(&mut ivan, ErrorCode::InvalidMessageText, Some("v4")).await;

    // Граница длины: допустимо.
    send_message(&mut ivan, text.id, "v5", &"я".repeat(MESSAGE_MAX_LEN)).await;
    let boundary = recv_ack(&mut ivan, "v5").await;
    assert_eq!(boundary.text.chars().count(), MESSAGE_MAX_LEN);

    // Частотный лимит отправки: за окно — не более CHAT_SEND_MAX
    // попыток на пользователя (считаются все дошедшие попытки);
    // шестая отклоняется, соединение остаётся живым.
    send_message(&mut ivan, text.id, "v6", "шестое").await;
    recv_error_with_request(&mut ivan, ErrorCode::TooManyRequests, Some("v6")).await;
    let channels = list_channels(&mut ivan, guild.id).await;
    assert_eq!(channels.len(), 2, "соединение активно после отказа");

    // Переносы строк и табуляция сохраняются в тексте.
    send_message(&mut anna, text.id, "a1", "строка1\nстрока2\tтаб").await;
    let multiline = recv_ack(&mut anna, "a1").await;
    assert_eq!(multiline.text, "строка1\nстрока2\tтаб");

    // Идентификатор запроса: пустой, слишком длинный, с управляющими.
    petr.send(&ClientMessage::SendChatMessage {
        channel_id: text.id,
        request_id: String::new(),
        text: "текст".into(),
    })
    .await;
    recv_error_with_request(&mut petr, ErrorCode::InvalidRequestId, Some("")).await;

    petr.send(&ClientMessage::SendChatMessage {
        channel_id: text.id,
        request_id: "r".repeat(REQUEST_ID_MAX_LEN + 1),
        text: "текст".into(),
    })
    .await;
    recv_error_with_request(
        &mut petr,
        ErrorCode::InvalidRequestId,
        Some(&"r".repeat(REQUEST_ID_MAX_LEN + 1)),
    )
    .await;

    petr.send(&ClientMessage::SendChatMessage {
        channel_id: text.id,
        request_id: "r\n1".into(),
        text: "текст".into(),
    })
    .await;
    recv_error_with_request(&mut petr, ErrorCode::InvalidRequestId, Some("r\n1")).await;
}
