//! Этап 04 ТЗ: серверы-сообщества и приглашения.
//!
//! Покрывает приёмку этапа: два клиента видят изменения без
//! повторного входа; чужое сообщество не раскрывается; истёкшее и
//! отозванное приглашения; конкурентное вступление; выход и запрет
//! действий обычному участнику; откат создания при сбое членства;
//! сохранение данных после перезапуска.

mod support;

use std::sync::Arc;
use std::time::Duration;

use protocol::{ClientMessage, ErrorCode, GuildInfo, GuildMember, ServerMessage};
use support::{ManualClock, TestServer, WsClient};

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

/// Вступить по коду и дождаться `guild_joined`.
async fn join_guild(client: &mut WsClient, code: &str) -> GuildInfo {
    client
        .send(&ClientMessage::JoinGuild { code: code.into() })
        .await;
    match client.recv_server().await {
        ServerMessage::GuildJoined { guild } => guild,
        other => panic!("expected guild_joined, got {other:?}"),
    }
}

/// Создать приглашение и вернуть полный код.
async fn create_invite(client: &mut WsClient, guild_id: u64) -> (u64, String) {
    client.send(&ClientMessage::CreateInvite { guild_id }).await;
    match client.recv_server().await {
        ServerMessage::InviteCreated {
            invite_id, code, ..
        } => (invite_id, code),
        other => panic!("expected invite_created, got {other:?}"),
    }
}

fn guild_member(user_id: u64, username: &str, is_owner: bool) -> GuildMember {
    GuildMember {
        user_id,
        username: username.into(),
        is_owner,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_see_changes_without_relogin() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    assert_eq!(guild.name, "Клуб");
    assert_eq!(guild.owner_id, ivan_id);

    // Анна вступает: получает сообщество, владелец — событие.
    let (_, code) = create_invite(&mut ivan, guild.id).await;
    let joined = join_guild(&mut anna, &code).await;
    assert_eq!(joined.id, guild.id);
    match ivan.recv_server().await {
        ServerMessage::GuildMemberJoined { guild_id, member } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(member, guild_member(anna_id, "anna", false));
        }
        other => panic!("expected guild_member_joined, got {other:?}"),
    }

    // Владелец переименовывает: событие получают ОБА клиента,
    // повторный вход не нужен.
    ivan.send(&ClientMessage::RenameGuild {
        guild_id: guild.id,
        name: "Новый клуб".into(),
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::GuildRenamed { guild_id, name } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(name, "Новый клуб");
        }
        other => panic!("expected guild_renamed, got {other:?}"),
    }
    match anna.recv_server().await {
        ServerMessage::GuildRenamed { guild_id, name } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(name, "Новый клуб");
        }
        other => panic!("expected guild_renamed, got {other:?}"),
    }
    // Список своих серверов у обоих отражает новое имя.
    ivan.send(&ClientMessage::ListGuilds {}).await;
    match ivan.recv_server().await {
        ServerMessage::GuildList { guilds } => {
            assert_eq!(
                guilds,
                vec![GuildInfo {
                    id: guild.id,
                    name: "Новый клуб".into(),
                    owner_id: ivan_id
                }]
            );
        }
        other => panic!("expected guild_list, got {other:?}"),
    }
    anna.send(&ClientMessage::ListGuilds {}).await;
    match anna.recv_server().await {
        ServerMessage::GuildList { guilds } => {
            assert_eq!(guilds.len(), 1);
            assert_eq!(guilds[0].name, "Новый клуб");
        }
        other => panic!("expected guild_list, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stranger_does_not_see_other_guild() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut petr, _) = WsClient::register(&server.url, "petr", "secret123").await;

    let guild = create_guild(&mut ivan, "Секретный клуб").await;
    let (invite_id, _) = create_invite(&mut ivan, guild.id).await;

    // У Петра своих серверов нет.
    petr.send(&ClientMessage::ListGuilds {}).await;
    match petr.recv_server().await {
        ServerMessage::GuildList { guilds } => assert!(guilds.is_empty()),
        other => panic!("expected guild_list, got {other:?}"),
    }

    // Чужое сообщество Петру не видно: единый код, наличие не раскрывается.
    petr.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    petr.send(&ClientMessage::RenameGuild {
        guild_id: guild.id,
        name: "Взлом".into(),
    })
    .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    petr.send(&ClientMessage::CreateInvite { guild_id: guild.id })
        .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    petr.send(&ClientMessage::ListInvites { guild_id: guild.id })
        .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    // Чужое приглашение отозвать нельзя (владелец чужого сообщества).
    petr.send(&ClientMessage::RevokeInvite { invite_id }).await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    // После неудачной попытки сообщество Ивана живо.
    ivan.send(&ClientMessage::ListGuilds {}).await;
    match ivan.recv_server().await {
        ServerMessage::GuildList { guilds } => assert_eq!(guilds.len(), 1),
        other => panic!("expected guild_list, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn invite_code_shown_once_and_revoke_stops_joins() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (invite_id, code) = create_invite(&mut ivan, guild.id).await;
    assert_eq!(code.chars().count(), 10);

    // Список приглашений: идентификаторы и сроки, БЕЗ кодов.
    ivan.send(&ClientMessage::ListInvites { guild_id: guild.id })
        .await;
    match ivan.recv_server().await {
        ServerMessage::InviteList { guild_id, invites } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(invites.len(), 1);
            assert_eq!(invites[0].id, invite_id);
            assert_eq!(invites[0].guild_id, guild.id);
            assert!(invites[0].expires_at > 0, "срок действия задан");
        }
        other => panic!("expected invite_list, got {other:?}"),
    }

    // Вступление по коду в другом регистре и с пробелами работает.
    let entered = join_guild(&mut anna, &format!("  {} ", code.to_ascii_lowercase())).await;
    assert_eq!(entered.id, guild.id);
    let _ = ivan.recv_server().await; // guild_member_joined

    // Отзыв: список пуст, вступление по отозванному коду — ошибка.
    ivan.send(&ClientMessage::RevokeInvite { invite_id }).await;
    match ivan.recv_server().await {
        ServerMessage::InviteRevoked { invite_id: got } => assert_eq!(got, invite_id),
        other => panic!("expected invite_revoked, got {other:?}"),
    }
    ivan.send(&ClientMessage::ListInvites { guild_id: guild.id })
        .await;
    match ivan.recv_server().await {
        ServerMessage::InviteList { invites, .. } => assert!(invites.is_empty()),
        other => panic!("expected invite_list, got {other:?}"),
    }
    anna.send(&ClientMessage::JoinGuild { code: code.clone() })
        .await;
    anna.recv_error(ErrorCode::InviteNotFound).await;

    // Неизвестный код — та же ошибка «не найден».
    anna.send(&ClientMessage::JoinGuild {
        code: "ZZZZZZZZZZ".into(),
    })
    .await;
    anna.recv_error(ErrorCode::InviteNotFound).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rejoin_is_idempotent_without_duplicate_membership() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;
    join_guild(&mut anna, &code).await;
    let _ = ivan.recv_server().await; // guild_member_joined

    // Повторное вступление: идемпотентно, дубликат членства не создаётся.
    join_guild(&mut anna, &code).await;

    // Сокет ivan — FIFO: если бы повторнаяjoin породила рассылку,
    // она пришла бы ПЕРЕД ответом на список участников.
    ivan.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    match ivan.recv_server().await {
        ServerMessage::GuildMembers { guild_id, members } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(members.len(), 2, "дубликат членства не создан");
        }
        other => panic!("expected guild_members, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_invite_is_rejected() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let server = TestServer::start_with(server::di::SessionSettings {
        ttl: Duration::from_secs(7 * 24 * 3600),
        recheck: Duration::from_secs(3600),
        clock: clock.clone() as Arc<dyn server::infrastructure::clock::Clock>,
    })
    .await;

    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;

    // Срок действия приглашения — сутки; сдвиг за пределы.
    clock.advance_secs(24 * 3600 + 1);
    anna.send(&ClientMessage::JoinGuild { code }).await;
    anna.recv_error(ErrorCode::InviteExpired).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_join_creates_no_duplicate() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;
    let (mut petr, petr_id) = WsClient::register(&server.url, "petr", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;

    // Два клиента вступают одновременно по одному коду.
    let (anna_guild, petr_guild) =
        tokio::join!(async { join_guild(&mut anna, &code).await }, async {
            join_guild(&mut petr, &code).await
        },);
    assert_eq!(anna_guild.id, guild.id);
    assert_eq!(petr_guild.id, guild.id);

    // Участники: владелец + двое вступивших, без дубликатов.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM guild_memberships WHERE guild_id = ?")
        .bind(guild.id as i64)
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(count.0, 3);

    ivan.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    // Сокет ivan мог получить две рассылки в любом порядке.
    let mut members = Vec::new();
    for _ in 0..2 {
        match ivan.recv_server().await {
            ServerMessage::GuildMemberJoined { member, .. } => members.push(member),
            other => panic!("expected guild_member_joined, got {other:?}"),
        }
    }
    members.sort_by_key(|m| m.user_id);
    assert_eq!(members[0].user_id, anna_id);
    assert_eq!(members[1].user_id, petr_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn leave_flow_and_owner_cannot_leave() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;
    join_guild(&mut anna, &code).await;
    let _ = ivan.recv_server().await; // guild_member_joined

    // Владелец покинуть свой сервер не может.
    ivan.send(&ClientMessage::LeaveGuild { guild_id: guild.id })
        .await;
    ivan.recv_error(ErrorCode::OwnerCannotLeave).await;

    // Участник выходит: себе — guild_left, владельцу — guild_member_left.
    anna.send(&ClientMessage::LeaveGuild { guild_id: guild.id })
        .await;
    match anna.recv_server().await {
        ServerMessage::GuildLeft { guild_id } => assert_eq!(guild_id, guild.id),
        other => panic!("expected guild_left, got {other:?}"),
    }
    match ivan.recv_server().await {
        ServerMessage::GuildMemberLeft { guild_id, user_id } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(user_id, anna_id);
        }
        other => panic!("expected guild_member_left, got {other:?}"),
    }

    // Бывший участник не видит сообщество.
    anna.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    anna.recv_error(ErrorCode::GuildNotFound).await;
    anna.send(&ClientMessage::ListGuilds {}).await;
    match anna.recv_server().await {
        ServerMessage::GuildList { guilds } => assert!(guilds.is_empty()),
        other => panic!("expected guild_list, got {other:?}"),
    }

    // Членство владельца untouched: список участников — только он.
    ivan.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    match ivan.recv_server().await {
        ServerMessage::GuildMembers { members, .. } => {
            assert_eq!(members, vec![guild_member(ivan_id, "ivan", true)]);
        }
        other => panic!("expected guild_members, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn membership_survives_disconnect() {
    let server = TestServer::start().await;
    let (mut ivan, ivan_id) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (anna, anna_id) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;

    // Анна вступает и отключается: членство — в БД, не в сокете.
    let mut anna = anna;
    join_guild(&mut anna, &code).await;
    let _ = ivan.recv_server().await; // guild_member_joined
    drop(anna);

    ivan.send(&ClientMessage::ListGuildMembers { guild_id: guild.id })
        .await;
    match ivan.recv_server().await {
        ServerMessage::GuildMembers { members, .. } => {
            assert_eq!(members.len(), 2, "членство независимо от подключения");
            assert!(members.iter().any(|m| m.user_id == anna_id));
            assert!(members.iter().any(|m| m.user_id == ivan_id && m.is_owner));
        }
        other => panic!("expected guild_members, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn regular_member_cannot_use_owner_actions() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let (_, code) = create_invite(&mut ivan, guild.id).await;
    join_guild(&mut anna, &code).await;
    let _ = ivan.recv_server().await; // guild_member_joined

    // Переименование, приглашения и их список — только владельца.
    anna.send(&ClientMessage::RenameGuild {
        guild_id: guild.id,
        name: "Захват".into(),
    })
    .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    anna.send(&ClientMessage::CreateInvite { guild_id: guild.id })
        .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    anna.send(&ClientMessage::ListInvites { guild_id: guild.id })
        .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    // Имя не изменилось.
    ivan.send(&ClientMessage::ListGuilds {}).await;
    match ivan.recv_server().await {
        ServerMessage::GuildList { guilds } => assert_eq!(guilds[0].name, "Клуб"),
        other => panic!("expected guild_list, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_guild_name_is_rejected() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    ivan.send(&ClientMessage::CreateGuild { name: "   ".into() })
        .await;
    ivan.recv_error(ErrorCode::InvalidGuildName).await;

    // Сообщество не создано: список пуст.
    ivan.send(&ClientMessage::ListGuilds {}).await;
    match ivan.recv_server().await {
        ServerMessage::GuildList { guilds } => assert!(guilds.is_empty()),
        other => panic!("expected guild_list, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn create_guild_rolls_back_when_membership_fails() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    // Сбой на уровне БД: триггер отклоняет любую вставку членства.
    sqlx::query(
        "CREATE TRIGGER block_membership BEFORE INSERT ON guild_memberships \
         BEGIN SELECT RAISE(ABORT, 'membership insert blocked'); END",
    )
    .execute(server.pool())
    .await
    .expect("create trigger");

    // Создание сервера падает целиком: сообщество без владельца
    // в БД не остаётся.
    ivan.send(&ClientMessage::CreateGuild {
        name: "Клуб".into(),
    })
    .await;
    ivan.recv_error(ErrorCode::Internal).await;

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM guilds")
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(count.0, 0, "откат: сообщество не создано");

    // После удаления сбоя создание работает.
    sqlx::query("DROP TRIGGER block_membership")
        .execute(server.pool())
        .await
        .expect("drop trigger");
    let guild = create_guild(&mut ivan, "Клуб").await;
    assert!(guild.id > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn guild_persists_after_restart() {
    let db_path = std::env::temp_dir().join(format!(
        "rupor_guild_restart_test_{}.db",
        std::process::id()
    ));
    let backup_path = std::env::temp_dir().join(format!(
        "rupor_guild_restart_test_{}_backup.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(&backup_path);

    let guild_id;
    let owner_id;
    {
        let server =
            TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;
        let (mut ivan, id) = WsClient::register(&server.url, "ivan", "secret123").await;
        owner_id = id;
        let guild = create_guild(&mut ivan, "Клуб").await;
        guild_id = guild.id;

        // Снимок файла БД: данные должны пережить перезапуск.
        // (checkpoint безопасен в любом режиме журнала)
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(server.pool())
            .await;
        std::fs::copy(&db_path, &backup_path).expect("copy db");
    } // первый сервер остановлен, его файл БД удалён

    // Второй сервер поверх снимка: миграции идемпотентны.
    let server2 =
        TestServer::start_at(backup_path.clone(), server::di::SessionSettings::default()).await;
    let (mut ivan2, ivan_id2) = WsClient::login(&server2.url, "ivan", "secret123").await;
    assert_eq!(ivan_id2, owner_id, "пользователь сохранён");

    ivan2.send(&ClientMessage::ListGuilds {}).await;
    match ivan2.recv_server().await {
        ServerMessage::GuildList { guilds } => {
            assert_eq!(
                guilds,
                vec![GuildInfo {
                    id: guild_id,
                    name: "Клуб".into(),
                    owner_id,
                }]
            );
        }
        other => panic!("expected guild_list, got {other:?}"),
    }

    let _ = std::fs::remove_file(&backup_path);
}
