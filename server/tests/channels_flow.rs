//! Этап 05 ТЗ: комнаты-каналы сообществ.
//!
//! Покрывает приёмку этапа: изменения владельца видны второму
//! клиенту без повторного входа; одинаковые имена на разных серверах
//! не смешивают данные; запросы постороннего отклоняются; правила
//! имён (пробелы, Unicode, регистр, длина, контрольные символы);
//! стартовая пара «общий»+«Гостиная» создаётся с сервером одной
//! транзакцией и откатывается целиком при сбое; бэкфилл существующим
//! серверам однократен и не восстанавливает удалённые комнаты.

mod support;

use protocol::{ChannelInfo, ChannelType, ClientMessage, ErrorCode, GuildInfo, ServerMessage};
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

/// Создать комнату и дождаться `channel_created` у вызывающего.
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

/// Стартовая пара комнат сервера: имя, тип, позиция.
fn default_pair(guild_id: u64) -> Vec<ChannelInfo> {
    vec![
        ChannelInfo {
            id: 0, // идентификаторы проверяются отдельно
            guild_id,
            name: "общий".into(),
            channel_type: ChannelType::Text,
            position: 0,
        },
        ChannelInfo {
            id: 0,
            guild_id,
            name: "Гостиная".into(),
            channel_type: ChannelType::Voice,
            position: 1,
        },
    ]
}

/// Списать идентификаторы и позиции для сравнения состава.
fn composition(channels: &[ChannelInfo]) -> Vec<(String, ChannelType, i64)> {
    channels
        .iter()
        .map(|c| (c.name.clone(), c.channel_type, c.position))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn new_guild_gets_default_channels() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let channels = list_channels(&mut ivan, guild.id).await;

    // Стартовая пара создана вместе с сервером: «общий» (текстовая)
    // и «Гостиная» (голосовая), позиции 0 и 1.
    let expected = default_pair(guild.id);
    assert_eq!(channels.len(), 2);
    for (got, want) in channels.iter().zip(&expected) {
        assert_eq!(got.guild_id, guild.id, "комната привязана к серверу");
        assert_eq!(got.name, want.name);
        assert_eq!(got.channel_type, want.channel_type);
        assert_eq!(got.position, want.position);
        assert!(got.id > 0, "стабильный идентификатор");
    }

    // Пара записана в БД в той же транзакции, что и сервер.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channels WHERE guild_id = ?")
        .bind(guild.id as i64)
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(count.0, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_crud_visible_to_member() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let code = join_via_invite(&mut ivan, guild.id).await;
    anna.send(&ClientMessage::JoinGuild { code }).await;
    match anna.recv_server().await {
        ServerMessage::GuildJoined { guild: joined } => assert_eq!(joined.id, guild.id),
        other => panic!("expected guild_joined, got {other:?}"),
    }
    let _ = ivan.recv_server().await; // guild_member_joined владельцу

    // Создание: ответ создателю и рассылка остальным участникам.
    let created = create_channel(&mut ivan, guild.id, "чат", ChannelType::Text).await;
    assert_eq!(created.guild_id, guild.id);
    match anna.recv_server().await {
        ServerMessage::ChannelCreated { channel } => assert_eq!(channel.id, created.id),
        other => panic!("expected channel_created for anna, got {other:?}"),
    }

    // Переименование: событие ВСЕМ участникам, включая владельца,
    // ответ вызывающему пуст.
    ivan.send(&ClientMessage::RenameChannel {
        channel_id: created.id,
        name: "чат-2".into(),
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::ChannelRenamed {
            guild_id,
            channel_id,
            name,
        } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(channel_id, created.id);
            assert_eq!(name, "чат-2");
        }
        other => panic!("expected channel_renamed for ivan, got {other:?}"),
    }
    match anna.recv_server().await {
        ServerMessage::ChannelRenamed { name, .. } => assert_eq!(name, "чат-2"),
        other => panic!("expected channel_renamed for anna, got {other:?}"),
    }

    // Удаление: событие всем участникам, включая владельца.
    ivan.send(&ClientMessage::DeleteChannel {
        channel_id: created.id,
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::ChannelDeleted {
            guild_id,
            channel_id,
        } => {
            assert_eq!(guild_id, guild.id);
            assert_eq!(channel_id, created.id);
        }
        other => panic!("expected channel_deleted for ivan, got {other:?}"),
    }
    match anna.recv_server().await {
        ServerMessage::ChannelDeleted { channel_id, .. } => assert_eq!(channel_id, created.id),
        other => panic!("expected channel_deleted for anna, got {other:?}"),
    }

    // Списки обоих клиентов: только стартовая пара, изменения видны.
    assert_eq!(
        composition(&list_channels(&mut ivan, guild.id).await).len(),
        2
    );
    assert_eq!(
        composition(&list_channels(&mut anna, guild.id).await).len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn same_name_in_different_guilds_does_not_mix() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    let first = create_guild(&mut ivan, "Клуб").await;
    let second = create_guild(&mut ivan, "Другой клуб").await;

    // Одинаковые имена на разных серверах разрешены.
    let a = create_channel(&mut ivan, first.id, "чат", ChannelType::Text).await;
    let b = create_channel(&mut ivan, second.id, "чат", ChannelType::Text).await;
    assert_eq!(a.guild_id, first.id);
    assert_eq!(b.guild_id, second.id);

    // Списки не смешиваются: у каждого сервера свои комнаты.
    let first_channels = list_channels(&mut ivan, first.id).await;
    assert!(first_channels.iter().all(|c| c.guild_id == first.id));
    assert_eq!(first_channels.iter().filter(|c| c.name == "чат").count(), 1);
    assert!(first_channels.iter().any(|c| c.id == a.id));

    let second_channels = list_channels(&mut ivan, second.id).await;
    assert!(second_channels.iter().all(|c| c.guild_id == second.id));
    assert!(second_channels.iter().any(|c| c.id == b.id));

    // Дубликат имени в пределах ОДНОГО сервера отклоняется.
    ivan.send(&ClientMessage::CreateChannel {
        guild_id: first.id,
        name: "чат".into(),
        channel_type: ChannelType::Text,
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNameTaken).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stranger_requests_are_rejected() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut petr, _) = WsClient::register(&server.url, "petr", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let defaults = list_channels(&mut ivan, guild.id).await;
    let existing = defaults[0].id;

    // Посторонний не даже узнаёт о сообществе: единый код GuildNotFound.
    petr.send(&ClientMessage::ListChannels { guild_id: guild.id })
        .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    petr.send(&ClientMessage::CreateChannel {
        guild_id: guild.id,
        name: "взлом".into(),
        channel_type: ChannelType::Text,
    })
    .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    // Чужая комната через rename/delete: сообщество комнаты чужое —
    // тот же единый код (наличие не раскрывается).
    petr.send(&ClientMessage::RenameChannel {
        channel_id: existing,
        name: "взлом".into(),
    })
    .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    petr.send(&ClientMessage::DeleteChannel {
        channel_id: existing,
    })
    .await;
    petr.recv_error(ErrorCode::GuildNotFound).await;

    // Неизвестный канал (даже владельцу) — ChannelNotFound.
    ivan.send(&ClientMessage::RenameChannel {
        channel_id: 999_999,
        name: "нет такой".into(),
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNotFound).await;

    ivan.send(&ClientMessage::DeleteChannel {
        channel_id: 999_999,
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNotFound).await;

    // Сообщество Ивана после атак живо и нетронуто.
    assert_eq!(
        composition(&list_channels(&mut ivan, guild.id).await).len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn member_cannot_modify_channels() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let (mut anna, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let guild = create_guild(&mut ivan, "Клуб").await;
    let code = join_via_invite(&mut ivan, guild.id).await;
    anna.send(&ClientMessage::JoinGuild { code }).await;
    match anna.recv_server().await {
        ServerMessage::GuildJoined { .. } => {}
        other => panic!("expected guild_joined, got {other:?}"),
    }
    let _ = ivan.recv_server().await; // guild_member_joined владельцу

    let defaults = list_channels(&mut ivan, guild.id).await;
    let existing = defaults[0].id;

    // Список комнат доступен участнику.
    assert_eq!(list_channels(&mut anna, guild.id).await.len(), 2);

    // Изменения — только владельца.
    anna.send(&ClientMessage::CreateChannel {
        guild_id: guild.id,
        name: "захват".into(),
        channel_type: ChannelType::Text,
    })
    .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    anna.send(&ClientMessage::RenameChannel {
        channel_id: existing,
        name: "захват".into(),
    })
    .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    anna.send(&ClientMessage::DeleteChannel {
        channel_id: existing,
    })
    .await;
    anna.recv_error(ErrorCode::NotGuildOwner).await;

    // Имена не изменились, комнаты на месте.
    assert_eq!(
        composition(&list_channels(&mut ivan, guild.id).await).len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_name_rules() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;

    // Пустое имя и только пробелы.
    for name in ["", "   "] {
        ivan.send(&ClientMessage::CreateChannel {
            guild_id: guild.id,
            name: name.into(),
            channel_type: ChannelType::Text,
        })
        .await;
        ivan.recv_error(ErrorCode::InvalidChannelName).await;
    }

    // Длина: 64 символа — граница допустимого, 65 — за границей.
    let ok_len = "д".repeat(64);
    let created = create_channel(&mut ivan, guild.id, &ok_len, ChannelType::Text).await;
    assert_eq!(created.name.chars().count(), 64);
    ivan.send(&ClientMessage::CreateChannel {
        guild_id: guild.id,
        name: "д".repeat(65),
        channel_type: ChannelType::Text,
    })
    .await;
    ivan.recv_error(ErrorCode::InvalidChannelName).await;

    // Управляющие символы.
    for name in ["чат\nкомната", "tab\there"] {
        ivan.send(&ClientMessage::CreateChannel {
            guild_id: guild.id,
            name: name.into(),
            channel_type: ChannelType::Text,
        })
        .await;
        ivan.recv_error(ErrorCode::InvalidChannelName).await;
    }

    // Пробелы по краям отбрасываются: « чат» — тот же «чат».
    let chat = create_channel(&mut ivan, guild.id, "чат", ChannelType::Text).await;
    ivan.send(&ClientMessage::CreateChannel {
        guild_id: guild.id,
        name: "  чат ".into(),
        channel_type: ChannelType::Text,
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNameTaken).await;

    // Внутренние пробелы и Unicode разрешены.
    let unicode = create_channel(&mut ivan, guild.id, "общий чат 日本語", ChannelType::Text).await;
    assert_eq!(unicode.name, "общий чат 日本語");

    // Регистр значим: «Чат» и «чат» — разные комнаты.
    let upper = create_channel(&mut ivan, guild.id, "Чат", ChannelType::Text).await;
    assert_ne!(upper.name, chat.name);

    // Переименование в занятое имя отклоняется.
    ivan.send(&ClientMessage::RenameChannel {
        channel_id: upper.id,
        name: "чат".into(),
    })
    .await;
    ivan.recv_error(ErrorCode::ChannelNameTaken).await;

    // Переименование с trim: имя нормализуется.
    ivan.send(&ClientMessage::RenameChannel {
        channel_id: upper.id,
        name: " новый чат ".into(),
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::ChannelRenamed { name, .. } => assert_eq!(name, "новый чат"),
        other => panic!("expected channel_renamed, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_channels_get_next_position() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;
    let guild = create_guild(&mut ivan, "Клуб").await;

    // Новая комната получает позицию после максимальной: 2 и 3.
    let second_text = create_channel(&mut ivan, guild.id, "чат", ChannelType::Text).await;
    let voice = create_channel(&mut ivan, guild.id, "Сцена", ChannelType::Voice).await;
    assert_eq!(second_text.position, 2);
    assert_eq!(voice.position, 3);

    // Порядок списка: «позиция, затем id».
    let channels = list_channels(&mut ivan, guild.id).await;
    assert_eq!(
        composition(&channels),
        vec![
            ("общий".to_string(), ChannelType::Text, 0),
            ("Гостиная".to_string(), ChannelType::Voice, 1),
            ("чат".to_string(), ChannelType::Text, 2),
            ("Сцена".to_string(), ChannelType::Voice, 3),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn create_guild_rolls_back_when_start_channel_fails() {
    let server = TestServer::start().await;
    let (mut ivan, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    // Сбой на уровне БД: триггер отклоняет вторую стартовую комнату.
    sqlx::query(
        "CREATE TRIGGER block_voice_channel BEFORE INSERT ON channels \
         WHEN NEW.name = 'Гостиная' \
         BEGIN SELECT RAISE(ABORT, 'voice channel insert blocked'); END",
    )
    .execute(server.pool())
    .await
    .expect("create trigger");

    // Откат создания: сообщество и ПЕРВАЯ комната не остаются в БД.
    ivan.send(&ClientMessage::CreateGuild {
        name: "Клуб".into(),
    })
    .await;
    ivan.recv_error(ErrorCode::Internal).await;

    let guilds: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM guilds")
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(guilds.0, 0, "откат: сообщество не создано");
    let channels: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channels")
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(channels.0, 0, "откат: комнаты не созданы");

    // После удаления сбоя создание работает целиком.
    sqlx::query("DROP TRIGGER block_voice_channel")
        .execute(server.pool())
        .await
        .expect("drop trigger");
    let guild = create_guild(&mut ivan, "Клуб").await;
    assert_eq!(list_channels(&mut ivan, guild.id).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn backfill_adds_defaults_once_and_keeps_deletions() {
    // База старого формата: миграции 0001–0003 (серверы есть,
    // таблицы channels нет). Копия файлов — чтобы журнал миграций
    // (_sqlx_migrations) совпал с боевым: сервер наложит только 0004.
    let db_path = std::env::temp_dir().join(format!(
        "rast_rupor_channels_backfill_{}.db",
        std::process::id()
    ));
    let migrations_dir = std::env::temp_dir().join(format!(
        "rast_rupor_channels_backfill_src_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&migrations_dir);
    std::fs::create_dir_all(&migrations_dir).expect("migrations dir");
    for (migration, sql) in [
        ("0001_init.sql", include_str!("../migrations/0001_init.sql")),
        (
            "0002_session_expiry.sql",
            include_str!("../migrations/0002_session_expiry.sql"),
        ),
        (
            "0003_guilds.sql",
            include_str!("../migrations/0003_guilds.sql"),
        ),
    ] {
        std::fs::write(migrations_dir.join(migration), sql).expect("copy migration");
    }

    {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await.expect("old db");

        sqlx::migrate::Migrator::new(migrations_dir.as_path())
            .await
            .expect("migrator")
            .run(&pool)
            .await
            .expect("apply 0001-0003");

        // Два пользователя и по одному серверу у каждого: бэкфилл
        // должен добавить стартовую пару КАЖДОМУ серверу.
        let hash = server::apps::auth::security::hash_password("secret123").expect("hash");
        for (id, username) in [(1, "ivan"), (2, "petr")] {
            sqlx::query(
                "INSERT INTO users (id, username, username_norm, password_hash) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(id)
            .bind(username)
            .bind(username)
            .bind(&hash)
            .execute(&pool)
            .await
            .expect("old user");
        }
        for (guild_id, owner_id, name) in [(1, 1, "Клуб Ивана"), (2, 2, "Клуб Петра")]
        {
            sqlx::query("INSERT INTO guilds (id, name, owner_id) VALUES (?, ?, ?)")
                .bind(guild_id)
                .bind(name)
                .bind(owner_id)
                .execute(&pool)
                .await
                .expect("old guild");
            sqlx::query(
                "INSERT INTO guild_memberships (guild_id, user_id, joined_at) \
                 VALUES (?, ?, 0)",
            )
            .bind(guild_id)
            .bind(owner_id)
            .execute(&pool)
            .await
            .expect("old membership");
        }
    }
    let _ = std::fs::remove_dir_all(&migrations_dir);

    // Запуск сервера накладывает 0004: бэкфилл добавляет стартовую
    // пару обоим существующим серверам.
    let server =
        TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;
    let (mut ivan, ivan_id) = WsClient::login(&server.url, "ivan", "secret123").await;
    assert_eq!(ivan_id, 1);

    let ivan_channels = list_channels(&mut ivan, 1).await;
    assert_eq!(ivan_channels.len(), 2, "бэкфилл: пара добавлена серверу");
    assert!(ivan_channels.iter().all(|c| c.guild_id == 1));
    assert_eq!(ivan_channels[0].name, "общий");
    assert_eq!(ivan_channels[1].name, "Гостиная");

    let (mut petr, _) = WsClient::login(&server.url, "petr", "secret123").await;
    let petr_channels = list_channels(&mut petr, 2).await;
    assert_eq!(petr_channels.len(), 2, "бэкфилл добавлен каждому серверу");
    drop(petr);

    // Удаление комнаты: бэкфилл НЕ должен её восстанавливать.
    let deleted_id = ivan_channels[0].id;
    ivan.send(&ClientMessage::DeleteChannel {
        channel_id: deleted_id,
    })
    .await;
    match ivan.recv_server().await {
        ServerMessage::ChannelDeleted { channel_id, .. } => {
            assert_eq!(channel_id, deleted_id);
        }
        other => panic!("expected channel_deleted, got {other:?}"),
    }
    let after_delete = list_channels(&mut ivan, 1).await;
    assert_eq!(after_delete.len(), 1);
    assert_eq!(after_delete[0].name, "Гостиная");

    // Перезапуск поверх той же базы: миграция 0004 не повторяется
    // (журнал _sqlx_migrations), удалённая комната не восстановлена.
    // Снимок файла до удаления первым сервером (TestServer::drop
    // удаляет свою базу).
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(server.pool())
        .await;
    let restart_path = std::env::temp_dir().join(format!(
        "rast_rupor_channels_backfill_restart_{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&restart_path);
    std::fs::copy(&db_path, &restart_path).expect("copy db");
    drop(server);

    let server2 = TestServer::start_at(restart_path, server::di::SessionSettings::default()).await;
    let (mut ivan2, _) = WsClient::login(&server2.url, "ivan", "secret123").await;
    let after_restart = list_channels(&mut ivan2, 1).await;
    assert_eq!(
        after_restart.len(),
        1,
        "бэкфилл однократен: удалённая комната не восстановлена"
    );
    assert_eq!(after_restart[0].name, "Гостиная");
}
