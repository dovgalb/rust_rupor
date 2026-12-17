//! Сценарные тесты цикла чата клиента (этап 07): команда UI → сообщение
//! серверу → событие сервера → состояние. Транспорт-заглушка, цикл — та
//! же сборка [`client::di::ClientContainer::with_dependencies`], что и
//! боевая. Живой WebSocket и база данных не используются.

// Хелперы общие для всех сценарных тестов; этот бинарь использует
// не все — мёртвый код support'а не считается ошибкой.
#[allow(dead_code)]
mod support;

use protocol::{ChannelInfo, ChannelType, ChatMessage, ClientMessage, ErrorCode, ServerMessage};
use support::Harness;

use client::apps::chat::models::PendingState;
use client::infrastructure::state::{Screen, UiCommand};

const MY_ID: u64 = 7;
const GUILD_ID: u64 = 1;

fn text_channel(id: u64, name: &str, position: i64) -> ChannelInfo {
    ChannelInfo {
        id,
        guild_id: GUILD_ID,
        name: name.into(),
        channel_type: ChannelType::Text,
        position,
    }
}

fn message(id: u64, channel_id: u64, author_id: u64, author_name: &str, text: &str) -> ChatMessage {
    ChatMessage {
        id,
        channel_id,
        author_id,
        author_name: author_name.into(),
        text: text.into(),
        sent_at: 1_700_000_000 + id as i64,
    }
}

/// Страница истории из `count` сообщений с ID `first..=first+count-1`.
fn history_page(channel_id: u64, first: u64, count: u64) -> Vec<ChatMessage> {
    (first..first + count)
        .map(|id| message(id, channel_id, MY_ID, "anya", "сообщение"))
        .collect()
}

/// Вход + сервер + комнаты + открытая текстовая комната (подписка
/// отправлена; подтверждение и история — на выбор теста).
fn harness_with_open_channel(channel_id: u64) -> Harness {
    let harness = Harness::start();
    login(&harness, "anya", MY_ID);
    push_guild(&harness);
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.sent_contains(&ClientMessage::ListChannels { guild_id: GUILD_ID }));
    harness.push_server(&ServerMessage::ChannelList {
        guild_id: GUILD_ID,
        channels: vec![
            text_channel(10, "общий", 0),
            text_channel(12, "чат-2", 1),
            ChannelInfo {
                id: 11,
                guild_id: GUILD_ID,
                name: "Гостиная".into(),
                channel_type: ChannelType::Voice,
                position: 2,
            },
        ],
    });
    harness.wait(|h| h.snapshot().channels.len() == 3);

    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(channel_id),
    });
    harness.wait(|h| h.snapshot().chat.channel_id == Some(channel_id));
    harness.wait(|h| h.sent_contains(&ClientMessage::SubscribeChannel { channel_id }));
    harness
}

fn login(harness: &Harness, username: &str, user_id: u64) {
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: username.into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-123".into()),
        user_id,
        username: username.into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuilds {}));
}

fn push_guild(harness: &Harness) {
    harness.push_server(&ServerMessage::GuildList {
        guilds: vec![protocol::GuildInfo {
            id: GUILD_ID,
            name: "Разработка".into(),
            owner_id: MY_ID,
        }],
    });
    harness.wait(|h| h.snapshot().guilds.len() == 1);
}

/// Сколько раз клиент отправил серверу сообщение, удовлетворяющее
/// условию (порядок записей сохраняется).
fn count_sent(harness: &Harness, predicate: impl Fn(&ClientMessage) -> bool) -> usize {
    harness.sent().iter().filter(|m| predicate(m)).count()
}

#[test]
fn drafts_are_saved_per_channel_and_consumed_by_send() {
    let harness = harness_with_open_channel(10);

    // Черновик комнаты сохраняется в состоянии (отдельно для каждой
    // комнаты в рамках аккаунта).
    harness.commands(UiCommand::UpdateDraft {
        channel_id: 10,
        text: "черновик общего".into(),
    });
    harness
        .wait(|h| h.snapshot().chat.drafts.get(&10).map(String::as_str) == Some("черновик общего"));

    harness.commands(UiCommand::UpdateDraft {
        channel_id: 12,
        text: "черновик чата-2".into(),
    });
    harness.wait(|h| h.snapshot().chat.drafts.len() == 2);

    // Пустой черновик удаляется из карты.
    harness.commands(UiCommand::UpdateDraft {
        channel_id: 12,
        text: String::new(),
    });
    harness.wait(|h| !h.snapshot().chat.drafts.contains_key(&12));

    // Отправка расходует черновик комнаты: карта очищается, сообщение
    // уходит серверу и появляется в pending со статусом «отправляется».
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-draft".into(),
        text: "черновик общего".into(),
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::SendChatMessage {
            channel_id: 10,
            request_id: "7-req-draft".into(),
            text: "черновик общего".into(),
        })
    });
    let snapshot = harness.snapshot();
    assert!(!snapshot.chat.drafts.contains_key(&10));
    assert_eq!(snapshot.chat.pending.len(), 1);
    assert_eq!(snapshot.chat.pending[0].state, PendingState::Sending);
}

#[test]
fn failed_send_is_retried_with_the_same_request_id() {
    let harness = harness_with_open_channel(10);

    // Отправка отклонена сервером (частотный лимит): ошибка привязана
    // к запросу отправки, сообщение помечено неудачей. Глобальный
    // статус не засоряется: ошибка видна в переписке.
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-retry".into(),
        text: "привет".into(),
    });
    harness.wait(|h| h.snapshot().chat.pending.len() == 1);
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::TooManyRequests,
        request_id: Some("7-req-retry".into()),
    });
    harness.wait(|h| {
        matches!(
            h.snapshot().chat.pending.first().map(|p| &p.state),
            Some(PendingState::Failed { error }) if !error.is_empty()
        )
    });
    assert!(harness.snapshot().error.is_none());

    // Повтор использует исходный ключ запроса и тот же текст: сервер
    // вернёт то же сообщение без дубликата (идемпотентность).
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-retry".into(),
        text: "привет".into(),
    });
    harness.wait(|h| {
        count_sent(h, |m| {
            matches!(
                m,
                ClientMessage::SendChatMessage {
                    channel_id: 10,
                    request_id,
                    text,
                } if request_id == "7-req-retry" && text == "привет"
            )
        }) == 2
    });
    harness.wait(|h| {
        h.snapshot().chat.pending.first().map(|p| &p.state) == Some(&PendingState::Sending)
    });

    // Ошибка без привязки к отправке (заказчик неизвестен) не ломает
    // переписку: pending остаётся в статусе «отправляется».
    harness.push_server(&ServerMessage::Error {
        code: ErrorCode::Internal,
        request_id: None,
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        harness.snapshot().chat.pending.first().map(|p| &p.state),
        Some(&PendingState::Sending)
    );
}

#[test]
fn posted_arriving_before_ack_reconciles_pending() {
    let harness = harness_with_open_channel(10);

    // Сервер шлёт рассылку раньше подтверждения автора: сообщение
    // попадает в историю, неотправленная pending (тот же канал и текст)
    // удаляется.
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-early".into(),
        text: "привет".into(),
    });
    harness.wait(|h| h.snapshot().chat.pending.len() == 1);
    let posted = message(100, 10, MY_ID, "anya", "привет");
    harness.push_server(&ServerMessage::ChatMessagePosted {
        message: posted.clone(),
    });
    harness.wait(|h| {
        h.snapshot().chat.messages.iter().any(|m| m.id == 100)
            && h.snapshot().chat.pending.is_empty()
    });

    // Подтверждение, пришедшее после рассылки, игнорируется: pending
    // уже нет, история не дублируется.
    harness.push_server(&ServerMessage::ChatMessageSent {
        request_id: "7-req-early".into(),
        message: posted,
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let snapshot = harness.snapshot();
    assert!(snapshot.chat.pending.is_empty());
    assert_eq!(
        snapshot
            .chat
            .messages
            .iter()
            .filter(|m| m.id == 100)
            .count(),
        1
    );
}

#[test]
fn ack_arriving_before_posted_marks_sent_then_reconciles() {
    let harness = harness_with_open_channel(10);

    // Обратный порядок: подтверждение раньше рассылки. Pending
    // помечается подтверждённым (сообщение получило ID, но в загруженную
    // историю ещё не попало).
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-late".into(),
        text: "привет".into(),
    });
    harness.wait(|h| h.snapshot().chat.pending.len() == 1);
    let acked = message(101, 10, MY_ID, "anya", "привет");
    harness.push_server(&ServerMessage::ChatMessageSent {
        request_id: "7-req-late".into(),
        message: acked.clone(),
    });
    harness.wait(|h| {
        h.snapshot()
            .chat
            .pending
            .first()
            .map(|p| &p.state)
            .is_some_and(|state| match state {
                PendingState::Sent { message } => message.id == 101,
                _ => false,
            })
    });

    // Рассылка приходит: pending удаляется по ID, сообщение — в истории
    // один раз.
    harness.push_server(&ServerMessage::ChatMessagePosted {
        message: acked.clone(),
    });
    harness.wait(|h| {
        h.snapshot().chat.messages.iter().any(|m| m.id == 101)
            && h.snapshot().chat.pending.is_empty()
    });

    // Подтверждение для истёкшей отправки (pending уже нет) игнорируется.
    harness.push_server(&ServerMessage::ChatMessageSent {
        request_id: "7-req-unknown".into(),
        message: message(102, 10, MY_ID, "anya", "чужое"),
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(harness.snapshot().chat.pending.is_empty());
}

#[test]
fn history_pages_load_with_pagination() {
    let harness = harness_with_open_channel(10);

    // Подписка оформлена: запрошена страница последних сообщений
    // (полная страница — старше могут быть сообщения).
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 100,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: None,
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 51, 50),
    });
    harness.wait(|h| h.snapshot().chat.messages.len() == 50 && h.snapshot().chat.has_older);

    // Догрузка старой страницы: курсор — ID самой старой загруженной
    // истории.
    harness.commands(UiCommand::LoadOlderMessages);
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: Some(51),
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 1, 50),
    });
    harness.wait(|h| {
        h.snapshot().chat.messages.len() == 100
            && h.snapshot().chat.messages.first().map(|m| m.id) == Some(1)
            && h.snapshot().chat.messages.last().map(|m| m.id) == Some(100)
    });

    // Запоздавший ответ другой фазы (сообщения не старше курсора Older)
    // отбрасывается: история не портится.
    harness.commands(UiCommand::LoadOlderMessages);
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: Some(1),
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: vec![message(500, 10, MY_ID, "anya", "не по курсору")],
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(harness.snapshot().chat.messages.len(), 100);
}

#[test]
fn resubscribe_same_channel_loads_gap_by_cursor() {
    let harness = harness_with_open_channel(10);

    // Неполная страница: старше загруженного нет.
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 3,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: None,
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 1, 3),
    });
    harness.wait(|h| h.snapshot().chat.messages.len() == 3);
    assert!(!harness.snapshot().chat.has_older);

    // Повторный выбор открытой комнаты: данные сохраняются, подписка
    // обновляется (отписки нет), история догружается пропусками от
    // последнего ID (курсор после обрыва/пропуска).
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(10),
    });
    harness.wait(|h| {
        count_sent(h, |m| {
            matches!(m, ClientMessage::SubscribeChannel { channel_id: 10 })
        }) == 2
    });
    assert!(!harness
        .sent()
        .iter()
        .any(|m| matches!(m, ClientMessage::UnsubscribeChannel { .. })));
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 6,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: None,
            after_id: Some(3),
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 4, 3),
    });
    harness.wait(|h| {
        h.snapshot().chat.messages.len() == 6
            && h.snapshot().chat.messages.last().map(|m| m.id) == Some(6)
    });
}

#[test]
fn fast_channel_switch_does_not_show_foreign_history() {
    let harness = harness_with_open_channel(10);

    // Быстрое переключение до подтверждения подписки: открытая комната
    // уже другая, прежняя отписана.
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(12),
    });
    harness.wait(|h| h.snapshot().chat.channel_id == Some(12));
    harness.wait(|h| h.sent_contains(&ClientMessage::UnsubscribeChannel { channel_id: 10 }));
    harness.wait(|h| h.sent_contains(&ClientMessage::SubscribeChannel { channel_id: 12 }));

    // Запоздавшие события прежней комнаты (подписка, страница истории)
    // игнорируются: чужая история не смешивается с открытой.
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 5,
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 1, 5),
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let snapshot = harness.snapshot();
    assert!(snapshot.chat.messages.is_empty());
    assert!(!harness
        .sent()
        .iter()
        .any(|m| matches!(m, ClientMessage::LoadChannelHistory { channel_id: 10, .. })));

    // Подписка новой комнаты: история запрашивается для неё.
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 12,
        latest_message_id: 0,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 12,
            before_id: None,
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 12,
        messages: vec![message(200, 12, 8, "boris", "из чата-2")],
    });
    harness.wait(|h| h.snapshot().chat.messages.len() == 1);
    assert_eq!(harness.snapshot().chat.messages[0].channel_id, 12);
}

#[test]
fn disconnect_fails_sending_and_preserves_history() {
    let harness = harness_with_open_channel(10);

    // История и черновик загружены, отправка в полёте.
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 3,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: None,
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 1, 3),
    });
    harness.wait(|h| h.snapshot().chat.messages.len() == 3);
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-lost".into(),
        text: "важное".into(),
    });
    harness.wait(|h| h.snapshot().chat.pending.len() == 1);
    // Черновик следующей фразы: отправка расходует черновик текущей
    // фразы, здесь он не связан с отправкой.
    harness.commands(UiCommand::UpdateDraft {
        channel_id: 10,
        text: "черновик".into(),
    });
    harness.wait(|h| h.snapshot().chat.drafts.contains_key(&10));

    // Обрыв соединения: незавершённая отправка помечена ошибкой
    // (доступен повтор), история и черновик сохранены для
    // восстановления, запрос истории в полёте сброшен.
    harness.close_connection();
    harness.wait(|h| !h.snapshot().connected);
    harness.wait(|h| h.snapshot().status == "Соединение потеряно");
    let snapshot = harness.snapshot();
    assert_eq!(snapshot.chat.messages.len(), 3, "история сохранена");
    assert_eq!(
        snapshot.chat.drafts.get(&10).map(String::as_str),
        Some("черновик")
    );
    assert!(matches!(
        snapshot.chat.pending.first().map(|p| &p.state),
        Some(PendingState::Failed { error }) if !error.is_empty()
    ));
    assert!(snapshot.chat.history_request.is_none());
    // Личность и токен сохранены: переподключение возможно.
    assert!(snapshot.can_reconnect);
}

#[test]
fn account_switch_clears_chat_state() {
    let harness = harness_with_open_channel(10);

    // Данные аккаунта: история, черновик, отправка в полёте.
    harness.push_server(&ServerMessage::ChannelSubscribed {
        channel_id: 10,
        latest_message_id: 3,
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::LoadChannelHistory {
            channel_id: 10,
            before_id: None,
            after_id: None,
            limit: 50,
        })
    });
    harness.push_server(&ServerMessage::ChannelHistory {
        channel_id: 10,
        messages: history_page(10, 1, 3),
    });
    harness.wait(|h| h.snapshot().chat.messages.len() == 3);
    harness.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-account".into(),
        text: "текст".into(),
    });
    harness.wait(|h| h.snapshot().chat.pending.len() == 1);
    harness.commands(UiCommand::UpdateDraft {
        channel_id: 10,
        text: "черновик".into(),
    });
    harness.wait(|h| h.snapshot().chat.drafts.contains_key(&10));

    // Выход: состояние чата очищается полностью (история, черновики,
    // отправки) — данные прошлого аккаунта скрыты.
    harness.commands(UiCommand::Logout);
    harness.wait(|h| h.snapshot().screen == Screen::Auth);
    harness.wait(|h| h.snapshot().identity.is_none());
    let snapshot = harness.snapshot();
    assert_eq!(
        snapshot.chat,
        client::apps::chat::models::ChatState::default()
    );

    // Вход другим аккаунтом: чат пуст до открытия комнаты.
    login(&harness, "boris", 8);
    let snapshot = harness.snapshot();
    assert_eq!(
        snapshot.chat,
        client::apps::chat::models::ChatState::default()
    );
}

#[test]
fn two_clients_exchange_messages_without_reload() {
    // Два клиента в одной комнате: Аня и Борис. Обмен идёт через
    // relay-заглушку (сообщения одного клиента передаются другому),
    // соединения не перезапускаются.
    let anya = harness_with_open_channel(10);
    let boris = Harness::start();
    login(&boris, "boris", 8);
    push_guild(&boris);
    boris.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    boris.wait(|h| h.sent_contains(&ClientMessage::ListChannels { guild_id: GUILD_ID }));
    boris.push_server(&ServerMessage::ChannelList {
        guild_id: GUILD_ID,
        channels: vec![text_channel(10, "общий", 0)],
    });
    boris.wait(|h| h.snapshot().channels.len() == 1);
    boris.commands(UiCommand::SelectChannel {
        channel_id: Some(10),
    });
    boris.wait(|h| h.snapshot().chat.channel_id == Some(10));
    boris.wait(|h| h.sent_contains(&ClientMessage::SubscribeChannel { channel_id: 10 }));

    // Аня отправляет сообщение: сервер подтверждает автору и рассылает
    // обоим (порядок сервера: рассылка раньше подтверждения).
    anya.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "7-req-anya".into(),
        text: "привет от Ани".into(),
    });
    anya.wait(|h| {
        h.sent_contains(&ClientMessage::SendChatMessage {
            channel_id: 10,
            request_id: "7-req-anya".into(),
            text: "привет от Ани".into(),
        })
    });
    let posted = message(300, 10, MY_ID, "anya", "привет от Ани");
    boris.push_server(&ServerMessage::ChatMessagePosted {
        message: posted.clone(),
    });
    anya.push_server(&ServerMessage::ChatMessagePosted {
        message: posted.clone(),
    });
    anya.push_server(&ServerMessage::ChatMessageSent {
        request_id: "7-req-anya".into(),
        message: posted,
    });

    // Оба клиента видят сообщение без перезагрузки: Аня — история и
    // снятый pending, Борис — рассылка.
    anya.wait(|h| {
        h.snapshot().chat.messages.iter().any(|m| m.id == 300)
            && h.snapshot().chat.pending.is_empty()
    });
    boris.wait(|h| h.snapshot().chat.messages.iter().any(|m| m.id == 300));
    assert!(anya.snapshot().connected);
    assert!(boris.snapshot().connected);

    // Борис отвечает: Аня получает ответ рассылкой.
    boris.commands(UiCommand::SendChatMessage {
        channel_id: 10,
        request_id: "8-req-boris".into(),
        text: "привет от Бориса".into(),
    });
    boris.wait(|h| {
        h.sent_contains(&ClientMessage::SendChatMessage {
            channel_id: 10,
            request_id: "8-req-boris".into(),
            text: "привет от Бориса".into(),
        })
    });
    let reply = message(301, 10, 8, "boris", "привет от Бориса");
    anya.push_server(&ServerMessage::ChatMessagePosted { message: reply });
    anya.wait(|h| h.snapshot().chat.messages.iter().any(|m| m.id == 301));
}
