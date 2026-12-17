//! Этап 03 ТЗ: срок жизни сессий, смена пароля, ограничение попыток,
//! вытеснение сокета и отзыв токена.
//!
//! Покрывает: гонку двух регистраций с разным регистром имени, рейт-лимит
//! неудачных попыток, истечение с подменными часами (покомандная и
//! периодическая проверки), смену пароля с отзывом сессий, повторное
//! использование отозванного токена, вытеснение сокета, лимит размера
//! кадра и завершение старых бессрочных сессий миграцией.

mod support;

use std::sync::Arc;
use std::time::Duration;

use protocol::{ClientMessage, ErrorCode, ServerMessage, PROTOCOL_VERSION};
use support::{ManualClock, TestServer, WsClient};

use server::di::SessionSettings;

fn register_message(username: &str, password: &str) -> ClientMessage {
    ClientMessage::Register {
        username: username.into(),
        password: password.into(),
        version: PROTOCOL_VERSION,
    }
}

fn login_message(username: &str, password: &str) -> ClientMessage {
    ClientMessage::Login {
        username: username.into(),
        password: password.into(),
        version: PROTOCOL_VERSION,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_simultaneous_registers_with_different_case() {
    let server = TestServer::start().await;

    // Две регистрации одного имени в разном регистре одновременно:
    // UNIQUE-индекс и busy_timeout дают детерминированный исход —
    // одна побеждает, вторая получает UsernameTaken.
    let first = async {
        let mut client = WsClient::connect(&server.url).await;
        client.send(&register_message("ivan", "secret123")).await;
        client.recv_server().await
    };
    let second = async {
        let mut client = WsClient::connect(&server.url).await;
        client.send(&register_message("IVAN", "secret123")).await;
        client.recv_server().await
    };
    let (a, b) = tokio::join!(first, second);

    let mut ready = 0;
    let mut taken = 0;
    for message in [a, b] {
        match message {
            ServerMessage::Ready { .. } => ready += 1,
            ServerMessage::Error {
                code: ErrorCode::UsernameTaken,
                ..
            } => taken += 1,
            other => panic!("неожиданное сообщение: {other:?}"),
        }
    }
    assert_eq!(ready, 1, "ровно одна регистрация победила");
    assert_eq!(taken, 1, "проигравшая гонку получила UsernameTaken");
}

#[tokio::test(flavor = "multi_thread")]
async fn login_attempts_are_rate_limited() {
    let server = TestServer::start().await;
    WsClient::register(&server.url, "ivan", "secret123").await;

    // Неудачные попытки входa до лимита: каждая — BadPassword.
    for _ in 0..server::constants::AUTH_MAX_FAILURES {
        let mut client = WsClient::connect(&server.url).await;
        client.send(&login_message("ivan", "wrong-pass")).await;
        client.recv_error(ErrorCode::BadPassword).await;
    }

    // Следующая попытка — уже до чтения сообщения: лимит окна исчерпан.
    let mut blocked = WsClient::connect(&server.url).await;
    blocked.send(&login_message("ivan", "wrong-pass")).await;
    blocked.recv_error(ErrorCode::TooManyRequests).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_session_blocks_commands_with_fresh_clock() {
    // Периодическая проверка выключена (очень большой интервал):
    // истечение обнаруживается покомандной проверкой.
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let server = TestServer::start_with(SessionSettings {
        ttl: Duration::from_secs(60),
        recheck: Duration::from_secs(3600),
        clock: clock.clone() as Arc<dyn server::infrastructure::clock::Clock>,
    })
    .await;

    let mut client = WsClient::connect(&server.url).await;
    client.send(&register_message("ivan", "secret123")).await;
    let (_, _, token) = client.recv_ready().await;
    let token = token.expect("register must return token");

    // Время сдвинуто за пределы срока жизни: сессия истекла.
    clock.advance_secs(120);

    // Команда с истёкшей сессии отклоняется, сокет закрывается.
    client.send(&ClientMessage::LeaveVoiceChannel {}).await;
    client.recv_error(ErrorCode::SessionExpired).await;
    client.expect_closed().await;

    // Просроченный токен не проходит повторную авторизацию.
    let mut reused = WsClient::connect(&server.url).await;
    reused
        .send(&ClientMessage::Auth {
            token,
            version: PROTOCOL_VERSION,
        })
        .await;
    reused.recv_error(ErrorCode::Unauthenticated).await;
    reused.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_socket_closes_when_session_expires() {
    // «Молчащий» сокет (в том числе голосовой): периодическая проверка
    // закрывает его без единой команды.
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let server = TestServer::start_with(SessionSettings {
        ttl: Duration::from_secs(60),
        recheck: Duration::from_millis(50),
        clock: clock.clone() as Arc<dyn server::infrastructure::clock::Clock>,
    })
    .await;

    let mut client = WsClient::connect(&server.url).await;
    client.send(&register_message("ivan", "secret123")).await;
    client.recv_ready().await;

    clock.advance_secs(120);

    // Команд нет: сервер сам закрывает сокет в ближайшую проверку.
    let closed = tokio::time::timeout(Duration::from_secs(5), client.expect_closed()).await;
    assert!(closed.is_ok(), "сервер не закрыл сокет с истёкшей сессией");
}

#[tokio::test(flavor = "multi_thread")]
async fn change_password_revokes_all_sessions() {
    let server = TestServer::start().await;

    let mut client = WsClient::connect(&server.url).await;
    client.send(&register_message("ivan", "secret123")).await;
    let (_, _, token) = client.recv_ready().await;
    let old_token = token.expect("register must return token");

    // Неверный текущий пароль: ошибка, сессия жива.
    client
        .send(&ClientMessage::ChangePassword {
            current_password: "wrong-pass".into(),
            new_password: "newsecret1".into(),
        })
        .await;
    client.recv_error(ErrorCode::BadPassword).await;

    // Невалидный новый пароль: ошибка, сессия жива.
    client
        .send(&ClientMessage::ChangePassword {
            current_password: "secret123".into(),
            new_password: "short".into(),
        })
        .await;
    client.recv_error(ErrorCode::InvalidPassword).await;

    // Верная смена: подтверждение и закрытие сокета.
    client
        .send(&ClientMessage::ChangePassword {
            current_password: "secret123".into(),
            new_password: "newsecret1".into(),
        })
        .await;
    match client.recv_server().await {
        ServerMessage::PasswordChanged {} => {}
        other => panic!("ожидался password_changed, получено: {other:?}"),
    }
    client.expect_closed().await;

    // Старый токен отозван: повторная авторизация отклонена.
    let mut reused = WsClient::connect(&server.url).await;
    reused
        .send(&ClientMessage::Auth {
            token: old_token,
            version: PROTOCOL_VERSION,
        })
        .await;
    reused.recv_error(ErrorCode::Unauthenticated).await;
    reused.expect_closed().await;

    // Вход со старым паролем невозможен.
    let mut old_login = WsClient::connect(&server.url).await;
    old_login.send(&login_message("ivan", "secret123")).await;
    old_login.recv_error(ErrorCode::BadPassword).await;

    // Вход с новым паролем работает: тот же пользователь, новая сессия.
    let (_fresh, fresh_id) = WsClient::login(&server.url, "ivan", "newsecret1").await;
    assert!(fresh_id > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn second_login_kicks_first_socket_with_replaced_code() {
    let server = TestServer::start().await;
    let (mut first, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    let (_second, _) = WsClient::login(&server.url, "ivan", "secret123").await;

    // Вытеснение сокета отличается от отзыва токена: старый сокет
    // получает session_replaced перед закрытием.
    match first.recv_server().await {
        ServerMessage::Error {
            code: ErrorCode::SessionReplaced,
            ..
        } => {}
        other => panic!("ожидался session_replaced, получено: {other:?}"),
    }
    first.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoked_socket_cannot_execute_commands() {
    let server = TestServer::start().await;
    let (mut client, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    // Имитация отзыва сессии (например, сменой пароля на другом
    // устройстве): запись удалена напрямую в БД.
    sqlx::query("DELETE FROM sessions")
        .execute(server.pool())
        .await
        .expect("delete sessions");

    // Старое соединение не выполняет команды: сессия отозвана.
    client.send(&ClientMessage::Mute { muted: true }).await;
    client.recv_error(ErrorCode::SessionExpired).await;
    client.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_message_is_rejected() {
    let server = TestServer::start().await;
    let (mut client, _) = WsClient::register(&server.url, "ivan", "secret123").await;

    // Сообщение больше лимита кадра (64 КиБ): сервер отклоняет
    // соединение, не обрабатывая его.
    let big = "x".repeat(server::constants::MAX_WS_MESSAGE_BYTES + 1);
    client.send_raw_text(big).await;
    client.expect_closed().await;

    // Сервер жив: следующее подключение работает.
    let (_fresh, fresh_id) = WsClient::register(&server.url, "boris", "secret123").await;
    assert!(fresh_id > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn migration_ends_old_indefinite_sessions() {
    // База старого формата: только миграция 0001 (пользователь и
    // бессрочная сессия без колонки expires_at). 0001 применяется
    // через sqlx-мигратор из копии файла, чтобы журнал миграций
    // (_sqlx_migrations) совпал с боевым: сервер наложит только 0002.
    let db_path = std::env::temp_dir().join(format!(
        "rast_rupor_migration_test_{}.db",
        std::process::id()
    ));
    let migrations_dir =
        std::env::temp_dir().join(format!("rast_rupor_migration_src_{}", std::process::id()));
    // Файлы от предыдущего запуска ломали бы предпосылки теста.
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&migrations_dir);
    std::fs::create_dir_all(&migrations_dir).expect("migrations dir");
    std::fs::write(
        migrations_dir.join("0001_init.sql"),
        include_str!("../migrations/0001_init.sql"),
    )
    .expect("copy 0001");

    let token = "a".repeat(64);
    {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await.expect("old db");

        // Только схема версии 0001: мигратор видит одну миграцию.
        sqlx::migrate::Migrator::new(migrations_dir.as_path())
            .await
            .expect("migrator")
            .run(&pool)
            .await
            .expect("apply 0001");

        let hash = server::apps::auth::security::hash_password("secret123").expect("hash");
        let token_hash = server::apps::auth::security::token_hash(&token);
        sqlx::query(
            "INSERT INTO users (id, username, username_norm, password_hash) \
             VALUES (1, 'ivan', 'ivan', ?)",
        )
        .bind(&hash)
        .execute(&pool)
        .await
        .expect("old user");
        sqlx::query("INSERT INTO sessions (token_hash, user_id) VALUES (?, 1)")
            .bind(&token_hash)
            .execute(&pool)
            .await
            .expect("old session");
    }
    // Копия исходников миграций больше не нужна.
    let _ = std::fs::remove_dir_all(&migrations_dir);

    // Запуск сервера накладывает миграцию 0002: старые сессии завершены,
    // пользователи сохранены.
    let server = TestServer::start_at(db_path, SessionSettings::default()).await;

    // Бессрочный токен мёртв.
    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Auth {
            token,
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::Unauthenticated).await;

    // Пользователь на месте: вход по паролю работает.
    let (_fresh, user_id) = WsClient::login(&server.url, "ivan", "secret123").await;
    assert_eq!(user_id, 1, "учётная запись сохранена миграцией");

    // Новая сессия имеет срок действия.
    let expires: (i64,) = sqlx::query_as("SELECT expires_at FROM sessions WHERE user_id = 1")
        .fetch_one(server.pool())
        .await
        .expect("expires_at");
    assert!(expires.0 > 0, "у новой сессии есть expires_at");
    // Файл БД удалит деструктор TestServer.
}
