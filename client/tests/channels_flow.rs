//! Сценарные тесты цикла комнат серверов-сообществ клиента (этап 05):
//! команда UI → сообщение серверу → событие сервера → состояние.
//! Транспорт-заглушка, цикл — та же сборка
//! [`client::di::ClientContainer::with_dependencies`], что и боевая.

// Хелперы общие для всех сценарных тестов; этот бинарь использует
// не все — мёртвый код support'а не считается ошибкой.
#[allow(dead_code)]
mod support;

use protocol::{ChannelInfo, ChannelType, ClientMessage, ServerMessage};
use support::Harness;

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

fn voice_channel(id: u64, name: &str, position: i64) -> ChannelInfo {
    ChannelInfo {
        id,
        guild_id: GUILD_ID,
        name: name.into(),
        channel_type: ChannelType::Voice,
        position,
    }
}

/// Вход + список своих серверов + выбор сервера (загружаются каналы).
fn harness_with_selected_guild() -> Harness {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-123".into()),
        user_id: MY_ID,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuilds {}));
    harness.push_server(&ServerMessage::GuildList {
        guilds: vec![protocol::GuildInfo {
            id: GUILD_ID,
            name: "Разработка".into(),
            owner_id: MY_ID,
        }],
    });
    harness.wait(|h| h.snapshot().guilds.len() == 1);

    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    // Выбор сервера запрашивает его комнаты.
    harness.wait(|h| h.sent_contains(&ClientMessage::ListChannels { guild_id: GUILD_ID }));
    harness
}

/// Стартовая комната сервера: «общий» (позиция 0), затем чаты и
/// голосовая «Гостиная» (позиция 1).
fn push_default_channels(harness: &Harness) {
    harness.push_server(&ServerMessage::ChannelList {
        guild_id: GUILD_ID,
        channels: vec![
            text_channel(10, "общий", 0),
            voice_channel(11, "Гостиная", 1),
            text_channel(12, "чат-2", 2),
            text_channel(13, "чат-3", 3),
        ],
    });
    harness.wait(|h| h.snapshot().channels.len() == 4);
}

#[test]
fn select_guild_requests_channels_and_open_subscribes_chat() {
    let harness = harness_with_selected_guild();
    push_default_channels(&harness);

    // Открытие текстовой комнаты: состояние (открытая комната) и чат
    // (подписка на комнату; история запрашивается после подтверждения
    // подписки — см. chat_flow).
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(10),
    });
    harness.wait(|h| h.snapshot().selected_channel == Some(10));
    harness.wait(|h| h.snapshot().chat.channel_id == Some(10));
    harness.wait(|h| h.sent_contains(&ClientMessage::SubscribeChannel { channel_id: 10 }));

    // Голосовую комнату открыть нельзя: звонком она станет на этапе 08.
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(11),
    });
    harness.wait(|h| h.snapshot().selected_channel == Some(10));

    // Повторный клик снимает выбор: пустое состояние центра, чат
    // закрыт (отписка от комнаты).
    harness.commands(UiCommand::SelectChannel { channel_id: None });
    harness.wait(|h| h.snapshot().selected_channel.is_none());
    harness.wait(|h| h.sent_contains(&ClientMessage::UnsubscribeChannel { channel_id: 10 }));
    harness.wait(|h| h.snapshot().chat.channel_id.is_none());
}

#[test]
fn channel_events_reach_only_selected_guild_state() {
    let harness = harness_with_selected_guild();
    push_default_channels(&harness);

    // События того же сервера меняют список.
    harness.push_server(&ServerMessage::ChannelCreated {
        channel: text_channel(13, "чат-3", 3),
    });
    harness.wait(|h| h.snapshot().channels.len() == 4);

    harness.push_server(&ServerMessage::ChannelRenamed {
        guild_id: GUILD_ID,
        channel_id: 12,
        name: "чат-2-new".into(),
    });
    harness.wait(|h| {
        h.snapshot()
            .channels
            .iter()
            .any(|c| c.id == 12 && c.name == "чат-2-new")
    });

    // События ЧУЖОГО сервера состояние не меняют: данные не
    // смешиваются (даже если выбор уже переключён).
    harness.push_server(&ServerMessage::ChannelCreated {
        channel: ChannelInfo {
            id: 20,
            guild_id: 999,
            name: "чужой".into(),
            channel_type: ChannelType::Text,
            position: 0,
        },
    });
    harness.push_server(&ServerMessage::ChannelList {
        guild_id: 999,
        channels: vec![text_channel(21, "чужой список", 0)],
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let snapshot = harness.snapshot();
    assert!(snapshot.channels.iter().all(|c| c.guild_id == GUILD_ID));
    assert!(!snapshot.channels.iter().any(|c| c.id == 20));
}

#[test]
fn delete_selected_channel_selects_neighbour_or_empty() {
    let harness = harness_with_selected_guild();
    push_default_channels(&harness);

    // Удаление НЕвыбранной комнаты выбор не трогает.
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(10),
    });
    harness.wait(|h| h.snapshot().selected_channel == Some(10));
    harness.push_server(&ServerMessage::ChannelDeleted {
        guild_id: GUILD_ID,
        channel_id: 13, // «чат-3», не выбрана
    });
    harness.wait(|h| h.snapshot().channels.len() == 3 && h.snapshot().selected_channel == Some(10));

    // Удаление ВЫБРАННОЙ комнаты: соседняя (следующая по позиции).
    harness.push_server(&ServerMessage::ChannelDeleted {
        guild_id: GUILD_ID,
        channel_id: 10,
    });
    harness.wait(|h| h.snapshot().selected_channel == Some(12));

    // Удаление последней текстовой комнаты: пустое состояние
    // (голосовая «Гостиная» остаётся, но не открывается до этапа 08).
    harness.push_server(&ServerMessage::ChannelDeleted {
        guild_id: GUILD_ID,
        channel_id: 12,
    });
    harness.wait(|h| {
        h.snapshot().selected_channel.is_none()
            && h.snapshot()
                .channels
                .iter()
                .all(|c| c.channel_type == ChannelType::Voice)
    });
}

#[test]
fn navigation_does_not_end_active_call() {
    let harness = harness_with_selected_guild();
    push_default_channels(&harness);

    // Активное голосовое подключение (старая комната до этапа 08).
    harness.push_server(&ServerMessage::RoomState {
        room: protocol::RoomInfo {
            code: "ABC123".into(),
            name: "Комната".into(),
        },
        members: vec![],
    });
    harness.wait(|h| h.audio.start_count() == 1);

    // Навигация по серверу звонок не завершает: состояние комнаты
    // и звук живы, экран основной.
    harness.commands(UiCommand::SelectChannel {
        channel_id: Some(10),
    });
    harness.wait(|h| h.snapshot().selected_channel == Some(10));
    harness.commands(UiCommand::SelectGuild { guild_id: None });
    harness.wait(|h| h.snapshot().selected_guild.is_none());

    let snapshot = harness.snapshot();
    assert!(snapshot.room.is_some(), "навигация не сбросила звонок");
    assert_eq!(snapshot.screen, Screen::Main);
    assert!(harness.audio.running());
    assert_eq!(harness.audio.stop_count(), 0);
}
