//! Этап 08: перенос старых комнат (`rooms` из `0001_init.sql`) в
//! сообщества: SQL-часть — `0006_voice_channels.sql` (сообщества,
//! членства, текстовый канал), Rust-часть — `legacy_rooms.rs`
//! (голосовые каналы, дедупликация имён, удаление `rooms`).
//!
//! Проверка на временной БД с реальными миграциями с версии 0001:
//! база старого формата наполняется комнатами, сервер запускается
//! поверх неё и накладывает оставшиеся миграции с шагом переноса.

mod support;

use support::{TestServer, WsClient};

/// Создать базу старого формата (миграции 0001–0005) и наполнить её
/// данными старой модели: пользователи иван (id 1) и анна (id 2) плюс
/// заданные комнаты `(id, имя, владелец)`. `tag` различает файлы
/// тестов: они выполняются параллельно в одном процессе. Возвращает
/// путь к файлу БД.
async fn legacy_db_path_with_rooms(tag: &str, rooms: &[(i64, &str, i64)]) -> std::path::PathBuf {
    let db_path = std::env::temp_dir().join(format!(
        "rast_rupor_rooms_migration_{}_{}.db",
        std::process::id(),
        tag
    ));
    let migrations_dir = std::env::temp_dir().join(format!(
        "rast_rupor_rooms_migration_src_{}_{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&migrations_dir);
    std::fs::create_dir_all(&migrations_dir).expect("migrations dir");
    // Копия файлов — чтобы журнал миграций (_sqlx_migrations) совпал
    // с боевым: сервер наложит только 0006 и шаг переноса.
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
        (
            "0004_channels.sql",
            include_str!("../migrations/0004_channels.sql"),
        ),
        ("0005_chat.sql", include_str!("../migrations/0005_chat.sql")),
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
            .expect("apply 0001-0005");

        // Пользователи старого формата: иван (id 1) и анна (id 2).
        let hash = server::apps::auth::security::hash_password("secret123").expect("hash");
        for (id, username) in [(1, "ivan"), (2, "anna")] {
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
        // Комнаты старого формата: id, имена и порядок заданы тестом.
        for (id, name, owner_id) in rooms {
            sqlx::query("INSERT INTO rooms (id, code, name, owner_id) VALUES (?, ?, ?, ?)")
                .bind(id)
                .bind(format!("CODE{id}"))
                .bind(name)
                .bind(owner_id)
                .execute(&pool)
                .await
                .expect("old room");
        }
    }
    let _ = std::fs::remove_dir_all(&migrations_dir);
    db_path
}

/// Стандартный сценарий: у ивана дубликаты имён, у анны комната с
/// именем, совпадающим с комнатой ивана (разные владельцы — данные не
/// объединяются).
async fn legacy_db_path() -> std::path::PathBuf {
    legacy_db_path_with_rooms(
        "std",
        &[
            (1, "Гостиная", 1),
            (2, "Лобби", 1),
            (3, "Гостиная", 1),
            (4, "Гостиная", 2),
        ],
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_rooms_migrate_into_guilds() {
    let db_path = legacy_db_path().await;

    // Запуск сервера накладывает 0006: перенос комнат.
    let server =
        TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;

    // Старых комнат не осталось: вход по коду закрыт навсегда.
    let rooms_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'rooms'",
    )
    .fetch_one(server.pool())
    .await
    .expect("rooms table check");
    assert_eq!(rooms_left, 0, "таблица rooms удалена переносом");

    // Сообщество на каждого владельца: имя — username владельца.
    let guilds: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT id, name, owner_id FROM guilds ORDER BY id")
            .fetch_all(server.pool())
            .await
            .expect("guilds");
    assert_eq!(
        guilds,
        vec![(1, "ivan".to_string(), 1), (2, "anna".to_string(), 2)],
        "сообщество на владельца, имя сохранено"
    );

    // Членство владельца в его сообществе.
    let memberships: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT guild_id, user_id FROM guild_memberships ORDER BY guild_id, user_id",
    )
    .fetch_all(server.pool())
    .await
    .expect("memberships");
    assert_eq!(
        memberships,
        vec![(1, 1), (2, 2)],
        "членство владельца, данные владельцев не объединены"
    );

    // Комнаты: у ивана — «общий» (текст) + голосовые по его комнатам
    // в порядке id; дубликат «Гостиная» разрешён суффиксом появления.
    // У анны — свой «общий» + своя «Гостиная»: её имя не пострадало
    // от дубликата ивана (сообщества разные).
    let channels: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT guild_id, name, channel_type, position FROM channels ORDER BY guild_id, position",
    )
    .fetch_all(server.pool())
    .await
    .expect("channels");
    assert_eq!(
        channels,
        vec![
            (1, "общий".to_string(), "text".to_string(), 0),
            (1, "Гостиная".to_string(), "voice".to_string(), 1),
            (1, "Лобби".to_string(), "voice".to_string(), 2),
            (1, "Гостиная 2".to_string(), "voice".to_string(), 3),
            (2, "общий".to_string(), "text".to_string(), 0),
            (2, "Гостиная".to_string(), "voice".to_string(), 1),
        ],
        "один текст + голосовой канал на комнату, дубликаты детерминированы"
    );

    // Сервер рабочий: вход пользователей прошёл перенос.
    let (mut ivan, ivan_id) = WsClient::login(&server.url, "ivan", "secret123").await;
    assert_eq!(ivan_id, 1);
    let (mut anna, _) = WsClient::login(&server.url, "anna", "secret123").await;

    // Список комнат своего сообщества. Идентификаторы каналов не
    // детерминированы (порядок вставки миграцией), поэтому вход в голос
    // выполняется по идентификатору из ответа списка.
    ivan.send(&protocol::ClientMessage::ListChannels { guild_id: 1 })
        .await;
    let ivan_voice_id = match ivan.recv_server().await {
        protocol::ServerMessage::ChannelList { channels, .. } => {
            let names: Vec<String> = channels.iter().map(|c| c.name.clone()).collect();
            assert_eq!(names, vec!["общий", "Гостиная", "Лобби", "Гостиная 2"]);
            channels
                .iter()
                .find(|c| c.name == "Гостиная" && c.channel_type == protocol::ChannelType::Voice)
                .expect("голосовая «Гостиная» перенесена")
                .id
        }
        other => panic!("expected channel_list, got {other:?}"),
    };
    // Анна видит только свои комнаты.
    anna.send(&protocol::ClientMessage::ListChannels { guild_id: 2 })
        .await;
    match anna.recv_server().await {
        protocol::ServerMessage::ChannelList { channels, .. } => {
            let names: Vec<String> = channels.iter().map(|c| c.name.clone()).collect();
            assert_eq!(names, vec!["общий", "Гостиная"]);
        }
        other => panic!("expected channel_list, got {other:?}"),
    }
    // Голос унаследованных каналов работает: вход по channel_id.
    ivan.send(&protocol::ClientMessage::JoinVoiceChannel {
        channel_id: ivan_voice_id,
    })
    .await;
    match ivan.recv_server().await {
        protocol::ServerMessage::VoiceChannelState {
            channel_id,
            guild_id,
            name,
            members,
        } => {
            assert_eq!(channel_id, ivan_voice_id);
            assert_eq!(guild_id, 1);
            assert_eq!(name, "Гостиная");
            assert_eq!(members.len(), 1);
        }
        other => panic!("expected voice_channel_state, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn generated_name_colliding_with_explicit_room_is_resolved() {
    // Второй «Комната» желает суффикс «Комната 2», но комната 3 явно
    // так названа: UNIQUE (guild_id, name) не должен уронить перенос —
    // повтор уступает и берёт ближайший свободный номер.
    let db_path = legacy_db_path_with_rooms(
        "collision",
        &[(1, "Комната", 1), (2, "Комната", 1), (3, "Комната 2", 1)],
    )
    .await;
    let server =
        TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;

    let channels: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT name, channel_type, position FROM channels ORDER BY position")
            .fetch_all(server.pool())
            .await
            .expect("channels");
    assert_eq!(
        channels,
        vec![
            ("общий".to_string(), "text".to_string(), 0),
            ("Комната".to_string(), "voice".to_string(), 1),
            ("Комната 2".to_string(), "voice".to_string(), 2),
            ("Комната 2 1".to_string(), "voice".to_string(), 3),
        ],
        "сгенерированное имя, совпавшее с явным, уступает номер"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn migration_without_rooms_is_noop() {
    // Пустая база: перенос не создаёт лишнего.
    let server = TestServer::start().await;

    let guilds: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM guilds")
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(guilds.0, 0, "без комнат сообщества не создаются");
    let channels: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channels")
        .fetch_one(server.pool())
        .await
        .expect("count");
    assert_eq!(channels.0, 0, "без комнат каналы не создаются");
}

/// Количество строк в таблице (имя таблицы задаёт тест, не пользователь).
async fn count(pool: &sqlx::sqlite::SqlitePool, table: &str) -> i64 {
    let (count,): (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM {table}"))
        .fetch_one(pool)
        .await
        .expect("count");
    count
}

#[tokio::test(flavor = "multi_thread")]
async fn rerun_after_migration_duplicates_nothing() {
    // Матрица этапа 11: «повторный запуск ничего не дублирует».
    // Миграции уже применены (журнал `_sqlx_migrations`), таблицы
    // `rooms` больше нет — повторный запуск не создаёт ни сообществ,
    // ни членств, ни каналов; вход и список комнат работают.
    // Тег «rerun» отделает файл от сценария «std» (параллельные тесты).
    let db_path = legacy_db_path_with_rooms(
        "rerun",
        &[
            (1, "Гостиная", 1),
            (2, "Лобби", 1),
            (3, "Гостиная", 1),
            (4, "Гостиная", 2),
        ],
    )
    .await;

    let (guilds, memberships, channels);
    let snapshot = std::env::temp_dir().join(format!(
        "rast_rupor_rooms_rerun_{}_rerun.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&snapshot);
    let _ = std::fs::remove_file(format!("{}-wal", snapshot.display()));
    let _ = std::fs::remove_file(format!("{}-shm", snapshot.display()));
    {
        let server =
            TestServer::start_at(db_path.clone(), server::di::SessionSettings::default()).await;
        // Снимок файла после сброса WAL в основной файл — до остановки
        // сервера (его Drop удаляет исходный файл).
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(server.pool())
            .await;
        guilds = count(server.pool(), "guilds").await;
        memberships = count(server.pool(), "guild_memberships").await;
        channels = count(server.pool(), "channels").await;
        assert_eq!(
            (guilds, memberships, channels),
            (2, 2, 6),
            "состояние после первого переноса"
        );
        std::fs::copy(&db_path, &snapshot).expect("copy db");
    } // сервер остановлен, его файл БД удалён

    // Второй запуск поверх снимка: миграции — no-op.
    let server2 =
        TestServer::start_at(snapshot.clone(), server::di::SessionSettings::default()).await;

    assert_eq!(
        count(server2.pool(), "guilds").await,
        guilds,
        "сообщества не задублированы"
    );
    assert_eq!(
        count(server2.pool(), "guild_memberships").await,
        memberships,
        "членства не задублированы"
    );
    assert_eq!(
        count(server2.pool(), "channels").await,
        channels,
        "каналы не задублированы"
    );

    // Вход работает, владелец находит свои комнаты.
    let (mut ivan, ivan_id) = WsClient::login(&server2.url, "ivan", "secret123").await;
    assert_eq!(ivan_id, 1);
    ivan.send(&protocol::ClientMessage::ListChannels { guild_id: 1 })
        .await;
    match ivan.recv_server().await {
        protocol::ServerMessage::ChannelList { channels, .. } => {
            let names: Vec<String> = channels.iter().map(|c| c.name.clone()).collect();
            assert_eq!(names, vec!["общий", "Гостиная", "Лобби", "Гостиная 2"]);
        }
        other => panic!("expected channel_list, got {other:?}"),
    }

    let _ = std::fs::remove_file(&snapshot);
    let _ = std::fs::remove_file(format!("{}-wal", snapshot.display()));
    let _ = std::fs::remove_file(format!("{}-shm", snapshot.display()));
}
