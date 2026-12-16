//! Этап 2 ТЗ: регистрация, логин, логаут, сессии.
//!
//! Покрывает: хэш пароля (юнит-тесты в apps/auth/security.rs),
//! уникальность username без учёта регистра, неверный пароль,
//! протухший (удалённый) токен, откат регистрации при сбое записи
//! сессии (Unit of Work).

mod support;

use protocol::{ClientMessage, ErrorCode, PROTOCOL_VERSION};
use support::{TestServer, WsClient};

#[tokio::test(flavor = "multi_thread")]
async fn register_returns_session_and_works_for_auth() {
    let server = TestServer::start().await;

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Register {
            username: "ivan".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    let (user_id, username, token) = client.recv_ready().await;
    assert!(user_id > 0);
    assert_eq!(username, "ivan");
    let token = token.expect("register must return token");
    drop(client);

    // Новый сокет с токеном: auth → ready без нового токена.
    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Auth {
            token,
            version: PROTOCOL_VERSION,
        })
        .await;
    let (authed_id, authed_name, token_after_auth) = client.recv_ready().await;
    assert_eq!(authed_id, user_id);
    assert_eq!(authed_name, "ivan");
    assert_eq!(token_after_auth, None, "auth не создаёт новую сессию");
}

#[tokio::test(flavor = "multi_thread")]
async fn username_uniqueness_is_case_insensitive() {
    let server = TestServer::start().await;

    let (_client, _) = WsClient::register(&server.url, "Ivan", "secret123").await;

    // Другой регистр — тот же username.
    let mut dup = WsClient::connect(&server.url).await;
    dup.send(&ClientMessage::Register {
        username: "iVAN".into(),
        password: "secret123".into(),
        version: PROTOCOL_VERSION,
    })
    .await;
    dup.recv_error(ErrorCode::UsernameTaken).await;
    dup.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_with_wrong_password_is_rejected() {
    let server = TestServer::start().await;
    let (_client, _) = WsClient::register(&server.url, "anna", "secret123").await;

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Login {
            username: "anna".into(),
            password: "wrong-pass".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::BadPassword).await;
    client.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_with_unknown_user_is_bad_password() {
    let server = TestServer::start().await;

    // Несуществующий пользователь и неверный пароль неразличимы.
    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Login {
            username: "ghost".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::BadPassword).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logout_invalidates_token() {
    let server = TestServer::start().await;

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Register {
            username: "petr".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    let (_, _, token) = client.recv_ready().await;
    let token = token.expect("register must return token");

    // Logout: сервер удаляет сессию и закрывает сокет.
    client.send(&ClientMessage::Logout {}).await;
    client.expect_closed().await;

    // "Протухший" токен: auth с ним отклоняется.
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
async fn garbage_token_is_unauthenticated() {
    let server = TestServer::start().await;

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Auth {
            token: "f".repeat(64),
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::Unauthenticated).await;
    client.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn actions_before_auth_are_rejected() {
    let server = TestServer::start().await;

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::CreateRoom { name: "x".into() })
        .await;
    client.recv_error(ErrorCode::Unauthenticated).await;
    client.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_username_and_bad_version_are_rejected() {
    let server = TestServer::start().await;

    let mut short = WsClient::connect(&server.url).await;
    short
        .send(&ClientMessage::Register {
            username: "ab".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    short.recv_error(ErrorCode::InvalidUsername).await;

    let mut wrong_version = WsClient::connect(&server.url).await;
    wrong_version
        .send(&ClientMessage::Register {
            username: "valid_name".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION + 100,
        })
        .await;
    wrong_version
        .recv_error(ErrorCode::UnsupportedVersion)
        .await;
    wrong_version.expect_closed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn short_password_is_rejected_on_register_and_login() {
    let server = TestServer::start().await;

    // Регистрация с паролем короче 8 символов отклоняется.
    let mut short = WsClient::connect(&server.url).await;
    short
        .send(&ClientMessage::Register {
            username: "valid_name".into(),
            password: "short".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    short.recv_error(ErrorCode::InvalidPassword).await;

    // Вход с коротким паролем — BadPassword (БД не опрашивается).
    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Login {
            username: "valid_name".into(),
            password: "short".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::BadPassword).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_session_save_rolls_back_user_creation() {
    let server = TestServer::start().await;

    // Сбой сохранения сессии на уровне БД: триггер прерывает
    // INSERT INTO sessions. Пользователь уже вставлен в той же
    // транзакции — Unit of Work обязан откатить всё.
    sqlx::query(
        "CREATE TRIGGER fail_session_insert BEFORE INSERT ON sessions \
         BEGIN SELECT RAISE(ABORT, 'test: forced session failure'); END;",
    )
    .execute(server.pool())
    .await
    .expect("create trigger");

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Register {
            username: "ivan".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    client.recv_error(ErrorCode::Internal).await;

    // Пользователь не остался в БД: транзакция откатана полностью.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE username_norm = 'ivan'")
        .fetch_one(server.pool())
        .await
        .expect("count users");
    assert_eq!(count.0, 0, "пользователь не должен выжить после отката");
    let sessions: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions")
        .fetch_one(server.pool())
        .await
        .expect("count sessions");
    assert_eq!(sessions.0, 0, "сессия не должна создаться");

    // Убираем сбой: повторная регистрация с тем же именем успешна.
    sqlx::query("DROP TRIGGER fail_session_insert")
        .execute(server.pool())
        .await
        .expect("drop trigger");

    let mut client = WsClient::connect(&server.url).await;
    client
        .send(&ClientMessage::Register {
            username: "ivan".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        })
        .await;
    let (user_id, username, token) = client.recv_ready().await;
    assert!(user_id > 0);
    assert_eq!(username, "ivan");
    assert!(token.is_some(), "register возвращает новый токен сессии");
}
