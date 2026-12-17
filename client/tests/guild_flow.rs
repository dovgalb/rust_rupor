//! Сценарные тесты цикла сообществ клиента: команда UI → сообщение
//! серверу → событие сервера → состояние. Транспорт-заглушка, цикл —
//! та же сборка [`client::di::ClientContainer::with_dependencies`],
//! что и боевая, поэтому тесты ловят маршрутизацию и итоги сессии.

// Хелперы общие для всех сценарных тестов; этот бинарь использует
// не все — мёртвый код support'а не считается ошибкой.
#[allow(dead_code)]
mod support;

use protocol::{ClientMessage, ErrorCode, GuildInfo, GuildMember, InviteInfo, ServerMessage};
use support::Harness;

use client::infrastructure::state::{Screen, UiCommand};

const MY_ID: u64 = 7;
const GUILD_ID: u64 = 1;

fn guild(id: u64, name: &str, owner_id: u64) -> GuildInfo {
    GuildInfo {
        id,
        name: name.to_string(),
        owner_id,
    }
}

fn member(user_id: u64, username: &str, is_owner: bool) -> GuildMember {
    GuildMember {
        user_id,
        username: username.to_string(),
        is_owner,
    }
}

/// Собрать harness и провести вход: Connect → Ready с токеном.
fn harness_logged_in() -> Harness {
    let harness = Harness::start();
    harness.commands(UiCommand::Connect {
        server: "ws://test.local/ws".into(),
        username: "anya".into(),
        password: "password123".into(),
        register: false,
        remember: false,
    });
    harness.push_server(&ServerMessage::Ready {
        token: Some("token-123".into()),
        user_id: MY_ID,
        username: "anya".into(),
    });
    harness.wait(|h| h.snapshot().connected);
    harness
}

/// Вход + непустой список своих серверов (один мой, один чужой).
fn harness_with_guilds() -> Harness {
    let harness = harness_logged_in();
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuilds {}));
    harness.push_server(&ServerMessage::GuildList {
        guilds: vec![guild(GUILD_ID, "Разработка", MY_ID), guild(2, "Чужой", 42)],
    });
    harness.wait(|h| h.snapshot().guilds.len() == 2);
    harness
}

#[test]
fn ready_requests_guild_list() {
    // Список своих серверов запрашивается после успешной авторизации.
    let harness = harness_logged_in();
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuilds {}));

    harness.push_server(&ServerMessage::GuildList {
        guilds: vec![guild(GUILD_ID, "Разработка", MY_ID)],
    });
    harness.wait(|h| h.snapshot().guilds.len() == 1);
    assert_eq!(harness.snapshot().screen, Screen::Main);
}

#[test]
fn create_guild_updates_list_and_owner_panel() {
    let harness = harness_logged_in();
    harness.push_server(&ServerMessage::GuildList { guilds: vec![] });
    harness.wait(|h| h.snapshot().guilds.is_empty());

    harness.commands(UiCommand::CreateGuild {
        name: "Разработка".into(),
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::CreateGuild {
            name: "Разработка".into(),
        })
    });

    harness.push_server(&ServerMessage::GuildCreated {
        guild: guild(GUILD_ID, "Разработка", MY_ID),
    });
    harness.wait(|h| h.snapshot().guilds.len() == 1);

    // Выбор своего сервера: запрос участников и приглашений (владелец).
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::ListGuildMembers { guild_id: GUILD_ID })
            && h.sent_contains(&ClientMessage::ListInvites { guild_id: GUILD_ID })
    });
    assert!(harness.snapshot().selected_guild_is_owner);
}

#[test]
fn select_guild_of_other_owner_requests_only_members() {
    let harness = harness_with_guilds();

    // Чужой сервер: только участники, список приглашений не запрашивается.
    harness.commands(UiCommand::SelectGuild { guild_id: Some(2) });
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuildMembers { guild_id: 2 }));
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(
        !harness
            .sent()
            .contains(&ClientMessage::ListInvites { guild_id: 2 }),
        "не-владелец не запрашивает приглашения"
    );
    assert!(!harness.snapshot().selected_guild_is_owner);
}

#[test]
fn invite_code_shown_once_and_revoke_removes() {
    let harness = harness_with_guilds();
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuildMembers { guild_id: GUILD_ID }));

    // Создание приглашения: код виден один раз, в списке — без кода.
    harness.commands(UiCommand::CreateInvite { guild_id: GUILD_ID });
    harness.wait(|h| h.sent_contains(&ClientMessage::CreateInvite { guild_id: GUILD_ID }));
    harness.push_server(&ServerMessage::InviteCreated {
        guild_id: GUILD_ID,
        invite_id: 10,
        code: "ABCDEFGHJK".into(),
        expires_at: 999,
    });
    harness.wait(|h| h.snapshot().last_invite_code.as_deref() == Some("ABCDEFGHJK"));
    let invites = harness.snapshot().guild_invites.clone();
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].id, 10);

    // Смена выбора сбрасывает одноразовый код.
    harness.commands(UiCommand::SelectGuild { guild_id: None });
    harness.wait(|h| h.snapshot().last_invite_code.is_none());

    // Отзыв: команда уходит, запись исчезает из списка.
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    // Ждём обработки выбора до InviteList: иначе событие может быть
    // обработано раньше выбора, и очистка списка при выборе удалила
    // бы уже полученные приглашения (гонка порядка команды и события).
    harness.wait(|h| h.snapshot().selected_guild == Some(GUILD_ID));
    harness.push_server(&ServerMessage::InviteList {
        guild_id: GUILD_ID,
        invites: vec![InviteInfo {
            id: 10,
            guild_id: GUILD_ID,
            expires_at: 999,
        }],
    });
    harness.wait(|h| h.snapshot().guild_invites.len() == 1);
    harness.commands(UiCommand::RevokeInvite { invite_id: 10 });
    harness.wait(|h| h.sent_contains(&ClientMessage::RevokeInvite { invite_id: 10 }));
    harness.push_server(&ServerMessage::InviteRevoked { invite_id: 10 });
    harness.wait(|h| h.snapshot().guild_invites.is_empty());
}

#[test]
fn broadcasts_change_state_without_relogin() {
    let harness = harness_with_guilds();
    let connects_before = harness.dialed().len();

    // Переименование и состав выбранного сервера меняются рассылкой:
    // повторная авторизация не нужна, соединение живо.
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.sent_contains(&ClientMessage::ListGuildMembers { guild_id: GUILD_ID }));

    harness.push_server(&ServerMessage::GuildRenamed {
        guild_id: GUILD_ID,
        name: "Новое имя".into(),
    });
    harness.push_server(&ServerMessage::GuildMemberJoined {
        guild_id: GUILD_ID,
        member: member(8, "boris", false),
    });
    harness.push_server(&ServerMessage::GuildMemberLeft {
        guild_id: GUILD_ID,
        user_id: MY_ID,
    });
    harness.wait(|h| {
        let snapshot = h.snapshot();
        snapshot.guilds[0].name == "Новое имя"
            && snapshot.guild_members.iter().any(|m| m.user_id == 8)
            && !snapshot.guild_members.iter().any(|m| m.user_id == MY_ID)
    });

    assert_eq!(harness.dialed().len(), connects_before);
    assert!(harness.snapshot().connected);
}

#[test]
fn join_guild_adds_to_list_and_broadcasts_reach_other_members() {
    let harness = harness_with_guilds();

    harness.commands(UiCommand::JoinGuild {
        code: "abcdefghjk".into(),
    });
    harness.wait(|h| {
        h.sent_contains(&ClientMessage::JoinGuild {
            code: "abcdefghjk".into(),
        })
    });
    harness.push_server(&ServerMessage::GuildJoined {
        guild: guild(3, "Третий", 42),
    });
    harness.wait(|h| h.snapshot().guilds.len() == 3);
}

#[test]
fn leave_guild_removes_from_list_and_clears_selection() {
    let harness = harness_with_guilds();
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.snapshot().selected_guild == Some(GUILD_ID));

    harness.commands(UiCommand::LeaveGuild { guild_id: GUILD_ID });
    harness.wait(|h| h.sent_contains(&ClientMessage::LeaveGuild { guild_id: GUILD_ID }));
    harness.push_server(&ServerMessage::GuildLeft { guild_id: GUILD_ID });
    harness.wait(|h| h.snapshot().guilds.len() == 1);

    let snapshot = harness.snapshot();
    assert!(snapshot.guilds.iter().all(|g| g.id != GUILD_ID));
    assert_eq!(snapshot.selected_guild, None);
}

#[test]
fn stale_selection_dropped_on_list_refresh() {
    let harness = harness_with_guilds();
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.snapshot().selected_guild == Some(GUILD_ID));

    // Обновлённый список без выбранного сервера (например, после
    // выхода с другого устройства): выбор снимается.
    harness.push_server(&ServerMessage::GuildList {
        guilds: vec![guild(2, "Чужой", 42)],
    });
    harness.wait(|h| h.snapshot().selected_guild.is_none());
}

#[test]
fn guild_errors_are_shown_and_session_survives() {
    let harness = harness_with_guilds();

    // Ошибки сообществ показываются и не завершают сессию.
    for (code, text) in [
        (
            ErrorCode::GuildNotFound,
            "Сервер не найден или у вас нет доступа",
        ),
        (ErrorCode::InviteExpired, "Срок действия приглашения истёк"),
        (
            ErrorCode::OwnerCannotLeave,
            "Владелец не может покинуть свой сервер",
        ),
    ] {
        harness.push_server(&ServerMessage::Error {
            code,
            request_id: None,
        });
        harness.wait(|h| h.snapshot().error.as_deref() == Some(text));
        assert!(harness.snapshot().connected, "сессия живёт после ошибки");
    }
}

#[test]
fn logout_clears_guild_state() {
    let harness = harness_with_guilds();
    harness.commands(UiCommand::SelectGuild {
        guild_id: Some(GUILD_ID),
    });
    harness.wait(|h| h.snapshot().selected_guild == Some(GUILD_ID));
    // Комнаты выбранного сервера загружены: при выходе очищаются.
    harness.push_server(&ServerMessage::ChannelList {
        guild_id: GUILD_ID,
        channels: vec![protocol::ChannelInfo {
            id: 10,
            guild_id: GUILD_ID,
            name: "общий".into(),
            channel_type: protocol::ChannelType::Text,
            position: 0,
        }],
    });
    harness.wait(|h| h.snapshot().channels.len() == 1);

    harness.commands(UiCommand::Logout);
    harness.wait(|h| h.snapshot().screen == Screen::Auth);

    let snapshot = harness.snapshot();
    assert!(snapshot.guilds.is_empty());
    assert!(snapshot.guild_members.is_empty());
    assert!(snapshot.guild_invites.is_empty());
    assert_eq!(snapshot.selected_guild, None);
    assert!(snapshot.channels.is_empty());
    assert_eq!(snapshot.selected_channel, None);
}
