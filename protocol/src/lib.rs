//! Общие типы сообщений протокола `rast_rupor`.
//!
//! Крейт не содержит I/O: толькоserde-типы, чистые функции-правила
//! (нормализация имени, разбор кадра) и константы протокола.

pub mod audio;
pub mod frame;

use serde::{Deserialize, Serialize};

/// Версия протокола. Отправляется клиентом в первом сообщении.
///
/// История версий:
/// - 1 — базовый протокол MVP;
/// - 2 — этап 03 refactor-промпта: смена пароля, коды ошибок сессий
///   (`session_expired`, `session_replaced`, `too_many_requests`),
///   ограничение длины пароля. Сервер отклоняет клиентов версии 1.
/// - 3 — этап 04 refactor-промпта: серверы-сообщества (создание, список,
///   участники, переименование, выход), приглашения (создание, список,
///   отзыв, вступление по коду) и связанные коды ошибок. Сервер
///   отклоняет клиентов версий 1 и 2: новые команды без нового сервера
///   молча терялись бы, поэтому несовместимость проверяется явно.
pub const PROTOCOL_VERSION: u32 = 3;

/// Минимальная длина username.
pub const USERNAME_MIN_LEN: usize = 3;
/// Максимальная длина username.
pub const USERNAME_MAX_LEN: usize = 32;
/// Минимальная длина пароля.
pub const PASSWORD_MIN_LEN: usize = 8;
/// Максимальная длина пароля: ограничение размера входных данных.
/// Значение завышено намеренно (OWASP: не запрещать длинные пароли),
/// но ограничивает объём работы Argon2 и размер кадра.
pub const PASSWORD_MAX_LEN: usize = 128;
/// Максимальная длина имени комнаты.
pub const ROOM_NAME_MAX_LEN: usize = 64;
/// Максимальная длина названия сервера-сообщества.
pub const GUILD_NAME_MAX_LEN: usize = 64;

/// Сообщение клиента. Текстовый кадр WebSocket, JSON с полем `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Первая авторизация по токену сессии.
    Auth { token: String, version: u32 },
    /// Первая авторизация логином с паролем (создаёт новую сессию).
    Login {
        username: String,
        password: String,
        version: u32,
    },
    /// Первая авторизация регистрацией (создаёт пользователя и сессию).
    Register {
        username: String,
        password: String,
        version: u32,
    },
    /// Завершить сессию: сервер удаляет токен и закрывает сокет.
    Logout {},
    /// Сменить пароль: проверяется текущий пароль, после смены
    /// отзываются все сессии пользователя и требуется повторный вход.
    ChangePassword {
        current_password: String,
        new_password: String,
    },
    /// Создать комнату и войти в неё (текущую комнату атомарно покидает).
    CreateRoom { name: String },
    /// Войти в комнату по коду (текущую комнату атомарно покидает).
    JoinRoom { code: String },
    /// Покинуть текущую комнату.
    LeaveRoom {},
    /// Состояние mute клиента; сервер только рассылает его остальным.
    Mute { muted: bool },
    /// Список своих серверов-сообществ (членства текущего пользователя).
    /// Клиент запрашивает его после каждой успешной авторизации: так
    /// восстанавливается актуальное состояние после переподключения.
    ListGuilds {},
    /// Создать сервер-сообщество: членство создателя (владельца)
    /// создаётся в той же транзакции.
    CreateGuild { name: String },
    /// Вступить в сервер по коду приглашения. Повторное вступление
    /// действующего участника не создаёт дубликат членства.
    JoinGuild { code: String },
    /// Список участников сервера (только для участников сообщества).
    ListGuildMembers { guild_id: u64 },
    /// Переименовать сервер (только владелец).
    RenameGuild { guild_id: u64, name: String },
    /// Покинуть сервер (участник, не владелец). Сервер отвечает
    /// `guild_left`; остальным участникам уходит `guild_member_left`.
    LeaveGuild { guild_id: u64 },
    /// Создать приглашение на сервер (только владелец): полный код
    /// показывается один раз, в БД хранится только его хэш.
    CreateInvite { guild_id: u64 },
    /// Список действующих приглашений сервера (только владелец):
    /// идентификаторы и сроки действия, без кодов.
    ListInvites { guild_id: u64 },
    /// Отозвать приглашение (только владелец). Уже вступившие
    /// участники остаются в сообществе.
    RevokeInvite { invite_id: u64 },
}

/// Сообщение сервера.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Успешная авторизация. `token` присутствует только после
    /// `register`/`login` (создана новая сессия); при `auth` его нет.
    Ready {
        token: Option<String>,
        user_id: u64,
        username: String,
    },
    /// Машинная ошибка. Клиент не парсит текст, только код.
    Error { code: ErrorCode },
    /// Полное состояние комнаты: отправляется после create/join.
    RoomState {
        room: RoomInfo,
        members: Vec<RoomMember>,
    },
    /// В комнату пришёл участник.
    PeerJoined { member: RoomMember },
    /// Участник покинул комнату (в том числе при обрыве сокета).
    PeerLeft { user_id: u64 },
    /// Изменился mute участника.
    PeerMuted { user_id: u64, muted: bool },
    /// Пароль успешно изменён: все сессии пользователя отозваны,
    /// сервер закрывает сокет, требуется повторный вход.
    PasswordChanged {},
    /// Список своих серверов-сообществ: ответ на `list_guilds`
    /// (клиент запрашивает его после каждой успешной авторизации).
    GuildList { guilds: Vec<GuildInfo> },
    /// Сервер создан: ответ создателю (владельцу).
    GuildCreated { guild: GuildInfo },
    /// Вступление по приглашению выполнено: ответ вступившему.
    /// Повторное вступление участника тоже получает этот ответ
    /// (идемпотентно, без дубликата членства).
    GuildJoined { guild: GuildInfo },
    /// Участник покинул сервер: ответ покинувшему.
    GuildLeft { guild_id: u64 },
    /// Сервер переименован владельцем: рассылка всем участникам.
    GuildRenamed { guild_id: u64, name: String },
    /// В сообщество вступил новый участник: рассылка участникам.
    GuildMemberJoined { guild_id: u64, member: GuildMember },
    /// Участник покинул сообщество: рассылка оставшимся участникам.
    GuildMemberLeft { guild_id: u64, user_id: u64 },
    /// Список участников сервера: ответ на `list_guild_members`.
    GuildMembers {
        guild_id: u64,
        members: Vec<GuildMember>,
    },
    /// Приглашение создано: полный код виден только здесь
    /// (в БД хранится хэш); `expires_at` — unix-секунды.
    InviteCreated {
        guild_id: u64,
        invite_id: u64,
        code: String,
        expires_at: i64,
    },
    /// Действующие приглашения сервера: ответ владельцу на
    /// `list_invites` (без кодов — они хешируются).
    InviteList {
        guild_id: u64,
        invites: Vec<InviteInfo>,
    },
    /// Приглашение отозвано: ответ владельцу.
    InviteRevoked { invite_id: u64 },
}

/// Сервер-сообщество (`guild`). `owner_id` — однозначный источник
/// информации о владельце: роль в членстве не хранится отдельно.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuildInfo {
    pub id: u64,
    pub name: String,
    pub owner_id: u64,
}

/// Участник сервера-сообщества в составе `guild_members`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuildMember {
    pub user_id: u64,
    pub username: String,
    /// Владелец сервера (`guild.owner_id == user_id`).
    pub is_owner: bool,
}

/// Действующее приглашение без кода: идентификатор и срок действия
/// (unix-секунды). Полный код показывается только при создании.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InviteInfo {
    pub id: u64,
    pub guild_id: u64,
    pub expires_at: i64,
}

/// Информация о комнате.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomInfo {
    pub code: String,
    pub name: String,
}

/// Участник комнаты в составе `room_state`/`peer_joined`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomMember {
    pub user_id: u64,
    /// Имя так, как его ввёл пользователь.
    pub username: String,
    pub muted: bool,
}

/// Машинный код ошибки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Токен отсутствует, невалиден или удалён (logout).
    Unauthenticated,
    /// Сессия истекла или отозвана (смена пароля, истечение срока):
    /// сервер закрывает соединение, требуется повторный вход.
    SessionExpired,
    /// Соединение вытеснено: тот же пользователь вошёл новой сессией.
    /// Токен при этом не отозван, но сокет закрывается.
    SessionReplaced,
    /// Превышен частотный лимит попыток (антибрутфорс): сервер
    /// закрывает соединение до следующего окна лимита.
    TooManyRequests,
    /// Неверный пароль или пользователь не найден (без раскрытия деталей).
    BadPassword,
    /// Username уже занят (сравнение без учёта регистра).
    UsernameTaken,
    /// Username не проходит проверку длины/символов.
    InvalidUsername,
    /// Комната с таким кодом не найдена.
    RoomNotFound,
    /// В комнате достигнут лимит участников.
    RoomFull,
    /// Имя комнаты не проходит проверку.
    InvalidRoomName,
    /// Сервер-сообщество не найдено или пользователь в него не входит
    /// (единый код: наличие чужого сообщества не раскрывается).
    GuildNotFound,
    /// Действие требует владельца сервера (переименование,
    /// приглашения, список приглашений).
    NotGuildOwner,
    /// Владелец не может покинуть свой сервер: сначала передайте
    /// владение или удалите сервер (удаление пока не реализовано).
    OwnerCannotLeave,
    /// Приглашение с таким кодом не найдено или отозвано.
    InviteNotFound,
    /// Срок действия приглашения истёк.
    InviteExpired,
    /// Название сервера не проходит проверку.
    InvalidGuildName,
    /// Пароль короче `PASSWORD_MIN_LEN`.
    InvalidPassword,
    /// Версия протокола клиента не поддерживается.
    UnsupportedVersion,
    /// Кадр не удалось разобрать (не JSON, неизвестный `type`, нет полей).
    InvalidMessage,
    /// Внутренняя ошибка сервера (БД, миграции). Детали — только в логах.
    Internal,
}

/// Нормализация username для сравнения и уникальности:
/// trim + lower. Отображается имя так, как его ввёл пользователь.
pub fn normalize_username(username: &str) -> String {
    username.trim().to_lowercase()
}

/// Проверка username: 3–32 символа без управляющих символов.
/// Чистая функция, используется обеими сторонами.
pub fn validate_username(username: &str) -> Result<(), ErrorCode> {
    let trimmed = username.trim();
    let len = trimmed.chars().count();
    if !(USERNAME_MIN_LEN..=USERNAME_MAX_LEN).contains(&len) {
        return Err(ErrorCode::InvalidUsername);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ErrorCode::InvalidUsername);
    }
    Ok(())
}

/// Проверка пароля: от `PASSWORD_MIN_LEN` до `PASSWORD_MAX_LEN` символов.
/// Пробелы по краям сохраняются (пароль не нормализуется — значимые
/// пробелы части пароля).
pub fn validate_password(password: &str) -> Result<(), ErrorCode> {
    let len = password.chars().count();
    if !(PASSWORD_MIN_LEN..=PASSWORD_MAX_LEN).contains(&len) {
        Err(ErrorCode::InvalidPassword)
    } else {
        Ok(())
    }
}

/// Проверка имени комнаты: непустое, до `ROOM_NAME_MAX_LEN` символов,
/// без управляющих символов.
pub fn validate_room_name(name: &str) -> Result<(), ErrorCode> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > ROOM_NAME_MAX_LEN {
        return Err(ErrorCode::InvalidRoomName);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ErrorCode::InvalidRoomName);
    }
    Ok(())
}

/// Проверка названия сервера-сообщества: непустое после trim,
/// до `GUILD_NAME_MAX_LEN` символов, без управляющих символов.
/// Дубликаты названий между серверами разрешены (как у имён комнат).
pub fn validate_guild_name(name: &str) -> Result<(), ErrorCode> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > GUILD_NAME_MAX_LEN {
        return Err(ErrorCode::InvalidGuildName);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ErrorCode::InvalidGuildName);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_username_trims_and_lowercases() {
        assert_eq!(normalize_username("  IvAn "), "ivan");
        assert_eq!(normalize_username("Пётр I"), "пётр i");
    }

    #[test]
    fn validate_username_boundaries() {
        assert_eq!(validate_username("abc"), Ok(()));
        assert_eq!(validate_username("  ab  "), Err(ErrorCode::InvalidUsername));
        assert_eq!(validate_username(&"a".repeat(USERNAME_MAX_LEN)), Ok(()));
        assert_eq!(
            validate_username(&"a".repeat(USERNAME_MAX_LEN + 1)),
            Err(ErrorCode::InvalidUsername)
        );
        assert_eq!(
            validate_username("has\nnewline"),
            Err(ErrorCode::InvalidUsername)
        );
        // Управляющие символы не считаются в длину, но запрещены.
        assert_eq!(
            validate_username("ab\u{0}cd"),
            Err(ErrorCode::InvalidUsername)
        );
    }

    #[test]
    fn validate_room_name_boundaries() {
        assert_eq!(validate_room_name("Комната"), Ok(()));
        assert_eq!(validate_room_name("   "), Err(ErrorCode::InvalidRoomName));
        assert_eq!(validate_room_name(&"я".repeat(ROOM_NAME_MAX_LEN)), Ok(()));
        assert_eq!(
            validate_room_name(&"я".repeat(ROOM_NAME_MAX_LEN + 1)),
            Err(ErrorCode::InvalidRoomName)
        );
    }

    #[test]
    fn validate_password_boundaries() {
        assert!(validate_password(&"a".repeat(PASSWORD_MIN_LEN)).is_ok());
        assert_eq!(
            validate_password(&"a".repeat(PASSWORD_MIN_LEN - 1)),
            Err(ErrorCode::InvalidPassword)
        );
        assert_eq!(validate_password(""), Err(ErrorCode::InvalidPassword));
        // Верхняя граница: слишком длинные пароли отклоняются
        // (ограничение размера входных данных).
        assert!(validate_password(&"a".repeat(PASSWORD_MAX_LEN)).is_ok());
        assert_eq!(
            validate_password(&"a".repeat(PASSWORD_MAX_LEN + 1)),
            Err(ErrorCode::InvalidPassword)
        );
        // Пробелы по краям значимы: пароль не нормализуется.
        let padded = format!("  {}  ", "a".repeat(PASSWORD_MIN_LEN - 4));
        assert!(validate_password(&padded).is_ok());
    }

    fn roundtrip_client(msg: &ClientMessage) {
        let json = serde_json::to_string(msg).expect("serialize");
        let back: ClientMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(&back, msg);
    }

    fn roundtrip_server(msg: &ServerMessage) {
        let json = serde_json::to_string(msg).expect("serialize");
        let back: ServerMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(&back, msg);
    }

    #[test]
    fn client_messages_roundtrip() {
        roundtrip_client(&ClientMessage::Auth {
            token: "abcd".into(),
            version: PROTOCOL_VERSION,
        });
        roundtrip_client(&ClientMessage::Login {
            username: "ivan".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        });
        roundtrip_client(&ClientMessage::Register {
            username: "anna".into(),
            password: "secret123".into(),
            version: PROTOCOL_VERSION,
        });
        roundtrip_client(&ClientMessage::Logout {});
        roundtrip_client(&ClientMessage::ChangePassword {
            current_password: "secret123".into(),
            new_password: "new-secret456".into(),
        });
        roundtrip_client(&ClientMessage::CreateRoom {
            name: "lobby".into(),
        });
        roundtrip_client(&ClientMessage::JoinRoom {
            code: "ABC123".into(),
        });
        roundtrip_client(&ClientMessage::LeaveRoom {});
        roundtrip_client(&ClientMessage::Mute { muted: true });
        roundtrip_client(&ClientMessage::Mute { muted: false });
        roundtrip_client(&ClientMessage::ListGuilds {});
        roundtrip_client(&ClientMessage::CreateGuild {
            name: "Клуб".into(),
        });
        roundtrip_client(&ClientMessage::JoinGuild {
            code: "AbCdEf1234".into(),
        });
        roundtrip_client(&ClientMessage::ListGuildMembers { guild_id: 7 });
        roundtrip_client(&ClientMessage::RenameGuild {
            guild_id: 7,
            name: "Новое имя".into(),
        });
        roundtrip_client(&ClientMessage::LeaveGuild { guild_id: 7 });
        roundtrip_client(&ClientMessage::CreateInvite { guild_id: 7 });
        roundtrip_client(&ClientMessage::ListInvites { guild_id: 7 });
        roundtrip_client(&ClientMessage::RevokeInvite { invite_id: 3 });
    }

    #[test]
    fn server_messages_roundtrip() {
        roundtrip_server(&ServerMessage::Ready {
            token: Some("tok".into()),
            user_id: 7,
            username: "ivan".into(),
        });
        roundtrip_server(&ServerMessage::Ready {
            token: None,
            user_id: 7,
            username: "ivan".into(),
        });
        roundtrip_server(&ServerMessage::Error {
            code: ErrorCode::RoomFull,
        });
        roundtrip_server(&ServerMessage::RoomState {
            room: RoomInfo {
                code: "ABC123".into(),
                name: "lobby".into(),
            },
            members: vec![RoomMember {
                user_id: 1,
                username: "ivan".into(),
                muted: false,
            }],
        });
        roundtrip_server(&ServerMessage::PeerJoined {
            member: RoomMember {
                user_id: 2,
                username: "anna".into(),
                muted: true,
            },
        });
        roundtrip_server(&ServerMessage::PeerLeft { user_id: 3 });
        roundtrip_server(&ServerMessage::PeerMuted {
            user_id: 3,
            muted: true,
        });
        roundtrip_server(&ServerMessage::PasswordChanged {});
        roundtrip_server(&ServerMessage::GuildList {
            guilds: vec![GuildInfo {
                id: 1,
                name: "Клуб".into(),
                owner_id: 7,
            }],
        });
        roundtrip_server(&ServerMessage::GuildCreated {
            guild: GuildInfo {
                id: 1,
                name: "Клуб".into(),
                owner_id: 7,
            },
        });
        roundtrip_server(&ServerMessage::GuildJoined {
            guild: GuildInfo {
                id: 1,
                name: "Клуб".into(),
                owner_id: 7,
            },
        });
        roundtrip_server(&ServerMessage::GuildLeft { guild_id: 1 });
        roundtrip_server(&ServerMessage::GuildRenamed {
            guild_id: 1,
            name: "Новый клуб".into(),
        });
        roundtrip_server(&ServerMessage::GuildMemberJoined {
            guild_id: 1,
            member: GuildMember {
                user_id: 2,
                username: "boris".into(),
                is_owner: false,
            },
        });
        roundtrip_server(&ServerMessage::GuildMemberLeft {
            guild_id: 1,
            user_id: 2,
        });
        roundtrip_server(&ServerMessage::GuildMembers {
            guild_id: 1,
            members: vec![GuildMember {
                user_id: 7,
                username: "anya".into(),
                is_owner: true,
            }],
        });
        roundtrip_server(&ServerMessage::InviteCreated {
            guild_id: 1,
            invite_id: 3,
            code: "AbCdEf1234".into(),
            expires_at: 1_700_000_000,
        });
        roundtrip_server(&ServerMessage::InviteList {
            guild_id: 1,
            invites: vec![InviteInfo {
                id: 3,
                guild_id: 1,
                expires_at: 1_700_000_000,
            }],
        });
        roundtrip_server(&ServerMessage::InviteRevoked { invite_id: 3 });
    }

    #[test]
    fn client_message_type_field_is_snake_case() {
        let json = serde_json::to_string(&ClientMessage::CreateRoom { name: "x".into() })
            .expect("serialize");
        assert!(json.contains("\"type\":\"create_room\""), "{json}");

        let json = serde_json::to_string(&ClientMessage::LeaveRoom {}).expect("serialize");
        assert_eq!(json, "{\"type\":\"leave_room\"}");
    }

    #[test]
    fn server_message_type_field_is_snake_case() {
        let json = serde_json::to_string(&ServerMessage::PeerMuted {
            user_id: 1,
            muted: false,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"peer_muted\""), "{json}");
    }

    #[test]
    fn error_codes_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::UsernameTaken).expect("serialize"),
            "\"username_taken\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::Unauthenticated).expect("serialize"),
            "\"unauthenticated\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::SessionExpired).expect("serialize"),
            "\"session_expired\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::SessionReplaced).expect("serialize"),
            "\"session_replaced\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::TooManyRequests).expect("serialize"),
            "\"too_many_requests\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::RoomNotFound).expect("serialize"),
            "\"room_not_found\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::Internal).expect("serialize"),
            "\"internal\""
        );
    }

    #[test]
    fn protocol_version_is_v3_and_change_password_is_snake_case() {
        assert_eq!(
            PROTOCOL_VERSION, 3,
            "несовместимое изменение — версия поднята"
        );
        let json = serde_json::to_string(&ClientMessage::ChangePassword {
            current_password: "old-pass".into(),
            new_password: "new-pass".into(),
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"change_password\""), "{json}");
    }

    #[test]
    fn guild_messages_are_snake_case() {
        let json = serde_json::to_string(&ClientMessage::CreateGuild {
            name: "Клуб".into(),
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"create_guild\""), "{json}");
        let json = serde_json::to_string(&ServerMessage::GuildMemberLeft {
            guild_id: 1,
            user_id: 2,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"guild_member_left\""), "{json}");
    }

    #[test]
    fn guild_error_codes_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::GuildNotFound).expect("serialize"),
            "\"guild_not_found\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::NotGuildOwner).expect("serialize"),
            "\"not_guild_owner\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::OwnerCannotLeave).expect("serialize"),
            "\"owner_cannot_leave\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InviteNotFound).expect("serialize"),
            "\"invite_not_found\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InviteExpired).expect("serialize"),
            "\"invite_expired\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InvalidGuildName).expect("serialize"),
            "\"invalid_guild_name\""
        );
    }

    #[test]
    fn validate_guild_name_boundaries() {
        assert_eq!(validate_guild_name("Клуб"), Ok(()));
        assert_eq!(validate_guild_name("  Клуб  "), Ok(()));
        assert_eq!(validate_guild_name("   "), Err(ErrorCode::InvalidGuildName));
        assert_eq!(validate_guild_name(""), Err(ErrorCode::InvalidGuildName));
        assert_eq!(validate_guild_name(&"я".repeat(GUILD_NAME_MAX_LEN)), Ok(()));
        assert_eq!(
            validate_guild_name(&"я".repeat(GUILD_NAME_MAX_LEN + 1)),
            Err(ErrorCode::InvalidGuildName)
        );
        assert_eq!(
            validate_guild_name("has\nnewline"),
            Err(ErrorCode::InvalidGuildName)
        );
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        assert!(serde_json::from_str::<ClientMessage>(r#"{"type":"hack"}"#).is_err());
    }
}
