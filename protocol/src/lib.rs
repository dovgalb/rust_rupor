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
/// - 4 — этап 05 refactor-промпта: комнаты сообществ (`channels`:
///   список, создание, переименование, удаление) и связанные коды
///   ошибок. Сервер отклоняет клиентов версий 1–3.
/// - 5 — этап 06 refactor-промпта: текстовый чат комнат сообществ
///   (подписка, отписка, отправка с идентификатором запроса, история
///   страницами) и привязка ошибок к запросу (`request_id` в `error`).
///   Сервер отклоняет клиентов версий 1–4: новые команды без нового
///   сервера молча терялись бы, поэтому несовместимость проверяется явно.
/// - 6 — этап 08 refactor-промпта: голос на комнатах сообществ (вход
///   по `channel_id`, события присутствия с идентификатором комнаты,
///   проверка заголовка кадра) и новые коды ошибок голосовых каналов.
///   Старые команды комнат (`create_room`, `join_room`, `leave_room`)
///   и вход по коду удалены: старые комнаты перенесены в сообщества
///   миграцией 0006. Сервер отклоняет клиентов версий 1–5.
pub const PROTOCOL_VERSION: u32 = 6;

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
/// Максимальная длина названия сервера-сообщества.
pub const GUILD_NAME_MAX_LEN: usize = 64;
/// Максимальная длина имени комнаты сообществ (`channels`).
pub const CHANNEL_NAME_MAX_LEN: usize = 64;
/// Максимальная длина текста сообщения чата (в символах).
/// Хранится обычный текст с переносами строк.
pub const MESSAGE_MAX_LEN: usize = 2000;
/// Максимальная длина идентификатора запроса клиента
/// (идемпотентная повторная отправка сообщения).
pub const REQUEST_ID_MAX_LEN: usize = 64;
/// Максимальный размер страницы истории чата (запросов на страницу).
pub const HISTORY_PAGE_MAX: u32 = 100;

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
    /// Войти в голосовой канал сообщества (текущий голос атомарно
    /// покидается). Требует членства в сообществе комнаты; тип
    /// комнаты — только `voice`. Ответ — `voice_channel_state`.
    JoinVoiceChannel { channel_id: u64 },
    /// Покинуть текущий голос. Сервер не отвечает: клиент чистит
    /// состояние оптимистично (звук останавливается).
    LeaveVoiceChannel {},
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
    /// Список комнат сервера-сообщества (только участник сообщества).
    ListChannels { guild_id: u64 },
    /// Создать комнату сервера (только владелец). Тип неизменен
    /// после создания.
    CreateChannel {
        guild_id: u64,
        name: String,
        channel_type: ChannelType,
    },
    /// Переименовать комнату (только владелец). Тип не меняется.
    RenameChannel { channel_id: u64, name: String },
    /// Удалить комнату (только владелец). История сообщения удаляется
    /// вместе с комнатой (CASCADE): после удаления чат комнаты
    /// не восстанавливается.
    DeleteChannel { channel_id: u64 },
    /// Подписаться на новые сообщения текстовой комнаты. Ответ —
    /// `channel_subscribed` с максимальным ID сообщения на момент
    /// подписки; история читается после этого ответа, поэтому между
    /// подпиской и чтением истории разрыва нет.
    SubscribeChannel { channel_id: u64 },
    /// Отписаться от комнаты (клиент переключается на другую или
    /// закрывает чат). Идемпотентно: повторная отписка и отписка
    /// от комнаты, на которую не подписан, молча игнорируются.
    UnsubscribeChannel { channel_id: u64 },
    /// Отправить сообщение в текстовую комнату. `request_id` —
    /// идентификатор запроса клиента для идемпотентной повторной
    /// отправки: повтор с тем же ключом и тем же текстом возвращает
    /// прежнее сообщение без новой записи и рассылки; повтор с другим
    /// текстом отклоняется. Автор и время задаёт сервер.
    SendChatMessage {
        channel_id: u64,
        request_id: String,
        text: String,
    },
    /// Загрузить историю комнаты страницами по курсору стабильных ID.
    /// `before_id` — страница сообщений старше курсора (прокрутка
    /// вверх), `after_id` — страница сообщений новее курсора
    /// (догрузка пропусков после обрыва); курсоры взаимоисключающи.
    /// Без курсора — последние `limit` сообщений. В ответе сообщения
    /// идут в хронологическом порядке (по возрастанию ID).
    LoadChannelHistory {
        channel_id: u64,
        before_id: Option<u64>,
        after_id: Option<u64>,
        limit: u32,
    },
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
    /// `request_id` — идентификатор запроса, к которому привязана
    /// ошибка (сейчас — отправка сообщения чата): клиент связывает
    /// ошибку с конкретным состоянием отправки. `None` — ошибка не
    /// привязана к запросу чата.
    Error {
        code: ErrorCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// Полное состояние голосового канала: отправляется после входа
    /// (`join_voice_channel`). Событийная часть присутствия (вход,
    /// выход, mute) рассылается остальным участникам канала.
    VoiceChannelState {
        channel_id: u64,
        guild_id: u64,
        name: String,
        members: Vec<VoiceMember>,
    },
    /// В голосовой канал пришёл участник: рассылка участникам канала
    /// (вошедшему не уходит).
    VoicePeerJoined {
        channel_id: u64,
        member: VoiceMember,
    },
    /// Участник покинул голосовой канал (в том числе при обрыве
    /// сокета, вытеснении, удалении канала и выходе с сервера):
    /// рассылка участникам канала.
    VoicePeerLeft { channel_id: u64, user_id: u64 },
    /// Изменился mute участника голосового канала: рассылка
    /// участникам канала.
    VoicePeerMuted {
        channel_id: u64,
        user_id: u64,
        muted: bool,
    },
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
    /// Список комнат сервера: ответ на `list_channels`
    /// (запрашивается при выборе сервера).
    ChannelList {
        guild_id: u64,
        channels: Vec<ChannelInfo>,
    },
    /// Комната создана владельцем: ответ создателю и рассылка
    /// остальным участникам сообщества.
    ChannelCreated { channel: ChannelInfo },
    /// Комната переименована владельцем: рассылка всем участникам
    /// сообщества (включая владельца: его список обновляется событием).
    ChannelRenamed {
        guild_id: u64,
        channel_id: u64,
        name: String,
    },
    /// Комната удалена владельцем: рассылка всем участникам
    /// сообщества. История комнаты удалена вместе с ней (CASCADE).
    /// Клиент обновляет выбор, если удалённая комната была открыта.
    ChannelDeleted { guild_id: u64, channel_id: u64 },
    /// Подписка на комнату оформлена: `latest_message_id` —
    /// максимальный ID сообщения комнаты на момент подписки
    /// (0, если сообщений нет). История читается после этого
    /// ответа: сообщения, сохранённые после регистрации подписки,
    /// приходят рассылкой, разрыва между подпиской и чтением нет.
    ChannelSubscribed {
        channel_id: u64,
        latest_message_id: u64,
    },
    /// Страница истории комнаты: сообщения в хронологическом
    /// порядке (по возрастанию ID). Пустой список — страница пуста.
    ChannelHistory {
        channel_id: u64,
        messages: Vec<ChatMessage>,
    },
    /// Подтверждение отправки: каноническое сообщение с ID и автором.
    /// Ответ на `send_chat_message`; повтор запроса с тем же
    /// `request_id` возвращает то же сообщение. Автор получает
    /// подтверждение раньше рассылки `chat_message_posted`.
    ChatMessageSent {
        request_id: String,
        message: ChatMessage,
    },
    /// Новое сообщение в комнате: рассылка подписчикам после
    /// сохранения в БД (в том числе автору — подтверждение уходит
    /// раньше). Пропущенное событие восстанавливается загрузкой
    /// истории по курсору ID.
    ChatMessagePosted { message: ChatMessage },
}

/// Каноническое сообщение текстового чата: возвращается в
/// подтверждении отправки, рассылке и истории. ID стабилен и
/// используется курсорами страниц истории.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: u64,
    pub channel_id: u64,
    pub author_id: u64,
    /// Имя автора так, как его ввёл пользователь.
    pub author_name: String,
    /// Обычный текст с переносами строк.
    pub text: String,
    /// Серверное время создания (unix-секунды).
    pub sent_at: i64,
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

/// Тип комнаты сообществ (`channels`). Тип неизменен после создания:
/// `text` — будущий чат (этап 06), `voice` — будущий голос (этап 08).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelType {
    Text,
    Voice,
}

impl ChannelType {
    /// Строковое представление для хранения в БД (совпадает с
    /// `CHECK`-ограничением миграции `channels`).
    pub fn as_str(&self) -> &'static str {
        match self {
            ChannelType::Text => "text",
            ChannelType::Voice => "voice",
        }
    }
}

/// Комната сервера-сообщества (`channels`). `guild_id` однозначно
/// связывает комнату с сообществом; `position` — порядок отображения
/// внутри сервера.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: u64,
    pub guild_id: u64,
    pub name: String,
    pub channel_type: ChannelType,
    pub position: i64,
}

/// Участник голосового канала в составе `voice_channel_state` /
/// `voice_peer_joined`. Имя отображается так, как его ввёл пользователь.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceMember {
    pub user_id: u64,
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
    /// Превышен частотный лимит: для попыток аутентификации сервер
    /// закрывает соединение до следующего окна лимита (антибрутфорс),
    /// для отправки сообщений чата — отклоняет сообщение, соединение
    /// остаётся живым.
    TooManyRequests,
    /// Неверный пароль или пользователь не найден (без раскрытия деталей).
    BadPassword,
    /// Username уже занят (сравнение без учёта регистра).
    UsernameTaken,
    /// Username не проходит проверку длины/символов.
    InvalidUsername,
    /// Голосовой канал достиг лимита участников (`MAX_ROOM_MEMBERS`).
    VoiceChannelFull,
    /// Комната существует и доступна, но не является голосовой:
    /// вход в голос возможен только в комнаты типа `voice`.
    NotVoiceChannel,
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
    /// Название комнаты сообществ не проходит проверку.
    InvalidChannelName,
    /// Комната с таким именем уже есть на сервере (регистр значим).
    ChannelNameTaken,
    /// Комната не найдена или пользователь в её сообществе не состоит
    /// (единый код: наличие чужой комнаты не раскрывается).
    ChannelNotFound,
    /// Комната существует и доступна, но не является текстовой:
    /// чат-операции возможны только в комнатах типа `text`.
    NotTextChannel,
    /// Пустой текст сообщения (пустая строка или только пробелы).
    EmptyMessage,
    /// Текст сообщения длиннее `MESSAGE_MAX_LEN` символов.
    MessageTooLong,
    /// Текст сообщения содержит недопустимые управляющие символы
    /// (кроме перевода строки и табуляции).
    InvalidMessageText,
    /// Идентификатор запроса не проходит проверку: пустой, слишком
    /// длинный или содержит управляющие символы.
    InvalidRequestId,
    /// Идентификатор запроса повторно использован с другим текстом:
    /// ключ идемпотентности принадлежит прежщему сообщению.
    RequestIdConflict,
    /// Запрос истории некорректен: оба курсора заданы одновременно
    /// или размер страницы вне диапазона `1..=HISTORY_PAGE_MAX`.
    InvalidHistoryQuery,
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

/// Проверка имени комнаты сообществ: непустое после trim,
/// до `CHANNEL_NAME_MAX_LEN` символов, без управляющих символов.
/// Пробелы по краям отбрасываются, внутренние пробелы и Unicode
/// разрешены. Дубликаты имён в пределах одного сервера запрещены
/// (сравнение чувствительно к регистру — см. миграцию `channels`);
/// проверка уникальности выполняется сервером в БД.
pub fn validate_channel_name(name: &str) -> Result<(), ErrorCode> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > CHANNEL_NAME_MAX_LEN {
        return Err(ErrorCode::InvalidChannelName);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ErrorCode::InvalidChannelName);
    }
    Ok(())
}

/// Проверка текста сообщения чата: непустой после trim (значимых
/// пробелов по краям нет), до `MESSAGE_MAX_LEN` символов. Переносы
/// строк и табуляция сохранены в тексте; прочие управляющие символы
/// запрещены. Проверка выполняется для уже нормализованного (trim)
/// текста — нормализацию выполняет сервер.
pub fn validate_message_text(text: &str) -> Result<(), ErrorCode> {
    if text.trim().is_empty() {
        return Err(ErrorCode::EmptyMessage);
    }
    if text.chars().count() > MESSAGE_MAX_LEN {
        return Err(ErrorCode::MessageTooLong);
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(ErrorCode::InvalidMessageText);
    }
    Ok(())
}

/// Проверка идентификатора запроса: непустой, до `REQUEST_ID_MAX_LEN`
/// символов, без управляющих символов. Идентификатор не нормализуется:
/// ключ идемпотентности сравнивается точно.
pub fn validate_request_id(request_id: &str) -> Result<(), ErrorCode> {
    if request_id.is_empty() || request_id.chars().count() > REQUEST_ID_MAX_LEN {
        return Err(ErrorCode::InvalidRequestId);
    }
    if request_id.chars().any(|c| c.is_control()) {
        return Err(ErrorCode::InvalidRequestId);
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
        roundtrip_client(&ClientMessage::JoinVoiceChannel { channel_id: 5 });
        roundtrip_client(&ClientMessage::LeaveVoiceChannel {});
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
        roundtrip_client(&ClientMessage::ListChannels { guild_id: 7 });
        roundtrip_client(&ClientMessage::CreateChannel {
            guild_id: 7,
            name: "общий".into(),
            channel_type: ChannelType::Text,
        });
        roundtrip_client(&ClientMessage::CreateChannel {
            guild_id: 7,
            name: "Гостиная".into(),
            channel_type: ChannelType::Voice,
        });
        roundtrip_client(&ClientMessage::RenameChannel {
            channel_id: 5,
            name: "новый канал".into(),
        });
        roundtrip_client(&ClientMessage::DeleteChannel { channel_id: 5 });
        roundtrip_client(&ClientMessage::SubscribeChannel { channel_id: 5 });
        roundtrip_client(&ClientMessage::UnsubscribeChannel { channel_id: 5 });
        roundtrip_client(&ClientMessage::SendChatMessage {
            channel_id: 5,
            request_id: "req-1".into(),
            text: "привет\nмир".into(),
        });
        roundtrip_client(&ClientMessage::LoadChannelHistory {
            channel_id: 5,
            before_id: Some(10),
            after_id: None,
            limit: 50,
        });
        roundtrip_client(&ClientMessage::LoadChannelHistory {
            channel_id: 5,
            before_id: None,
            after_id: Some(10),
            limit: 50,
        });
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
            code: ErrorCode::VoiceChannelFull,
            request_id: None,
        });
        roundtrip_server(&ServerMessage::Error {
            code: ErrorCode::MessageTooLong,
            request_id: Some("req-1".into()),
        });
        roundtrip_server(&ServerMessage::VoiceChannelState {
            channel_id: 5,
            guild_id: 7,
            name: "Гостиная".into(),
            members: vec![VoiceMember {
                user_id: 1,
                username: "ivan".into(),
                muted: false,
            }],
        });
        roundtrip_server(&ServerMessage::VoicePeerJoined {
            channel_id: 5,
            member: VoiceMember {
                user_id: 2,
                username: "anna".into(),
                muted: true,
            },
        });
        roundtrip_server(&ServerMessage::VoicePeerLeft {
            channel_id: 5,
            user_id: 3,
        });
        roundtrip_server(&ServerMessage::VoicePeerMuted {
            channel_id: 5,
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
        roundtrip_server(&ServerMessage::ChannelList {
            guild_id: 1,
            channels: vec![
                ChannelInfo {
                    id: 1,
                    guild_id: 1,
                    name: "общий".into(),
                    channel_type: ChannelType::Text,
                    position: 0,
                },
                ChannelInfo {
                    id: 2,
                    guild_id: 1,
                    name: "Гостиная".into(),
                    channel_type: ChannelType::Voice,
                    position: 1,
                },
            ],
        });
        roundtrip_server(&ServerMessage::ChannelCreated {
            channel: ChannelInfo {
                id: 3,
                guild_id: 1,
                name: "новый канал".into(),
                channel_type: ChannelType::Text,
                position: 2,
            },
        });
        roundtrip_server(&ServerMessage::ChannelRenamed {
            guild_id: 1,
            channel_id: 3,
            name: "переименованный".into(),
        });
        roundtrip_server(&ServerMessage::ChannelDeleted {
            guild_id: 1,
            channel_id: 3,
        });
        roundtrip_server(&ServerMessage::ChannelSubscribed {
            channel_id: 3,
            latest_message_id: 42,
        });
        roundtrip_server(&ServerMessage::ChannelHistory {
            channel_id: 3,
            messages: vec![chat_message(7, 3, 2, "anna", "привет\nмир", 1_700_000_000)],
        });
        roundtrip_server(&ServerMessage::ChannelHistory {
            channel_id: 3,
            messages: vec![],
        });
        roundtrip_server(&ServerMessage::ChatMessageSent {
            request_id: "req-1".into(),
            message: chat_message(7, 3, 2, "anna", "текст", 1_700_000_000),
        });
        roundtrip_server(&ServerMessage::ChatMessagePosted {
            message: chat_message(7, 3, 2, "anna", "текст", 1_700_000_000),
        });
    }

    fn chat_message(
        id: u64,
        channel_id: u64,
        author_id: u64,
        author_name: &str,
        text: &str,
        sent_at: i64,
    ) -> ChatMessage {
        ChatMessage {
            id,
            channel_id,
            author_id,
            author_name: author_name.into(),
            text: text.into(),
            sent_at,
        }
    }

    #[test]
    fn client_message_type_field_is_snake_case() {
        let json = serde_json::to_string(&ClientMessage::JoinVoiceChannel { channel_id: 5 })
            .expect("serialize");
        assert!(json.contains("\"type\":\"join_voice_channel\""), "{json}");

        let json = serde_json::to_string(&ClientMessage::LeaveVoiceChannel {}).expect("serialize");
        assert_eq!(json, "{\"type\":\"leave_voice_channel\"}");
    }

    #[test]
    fn server_message_type_field_is_snake_case() {
        let json = serde_json::to_string(&ServerMessage::VoicePeerMuted {
            channel_id: 5,
            user_id: 1,
            muted: false,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"voice_peer_muted\""), "{json}");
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
            serde_json::to_string(&ErrorCode::VoiceChannelFull).expect("serialize"),
            "\"voice_channel_full\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::NotVoiceChannel).expect("serialize"),
            "\"not_voice_channel\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::Internal).expect("serialize"),
            "\"internal\""
        );
    }

    #[test]
    fn protocol_version_is_v6_and_change_password_is_snake_case() {
        assert_eq!(
            PROTOCOL_VERSION, 6,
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
    fn channel_messages_are_snake_case() {
        let json =
            serde_json::to_string(&ClientMessage::ListChannels { guild_id: 1 }).expect("serialize");
        assert!(json.contains("\"type\":\"list_channels\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::CreateChannel {
            guild_id: 1,
            name: "общий".into(),
            channel_type: ChannelType::Text,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"create_channel\""), "{json}");
        assert!(json.contains("\"channel_type\":\"text\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::RenameChannel {
            channel_id: 2,
            name: "x".into(),
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"rename_channel\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::DeleteChannel { channel_id: 2 })
            .expect("serialize");
        assert!(json.contains("\"type\":\"delete_channel\""), "{json}");

        let json = serde_json::to_string(&ServerMessage::ChannelDeleted {
            guild_id: 1,
            channel_id: 2,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"channel_deleted\""), "{json}");
    }

    #[test]
    fn channel_error_codes_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::InvalidChannelName).expect("serialize"),
            "\"invalid_channel_name\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::ChannelNameTaken).expect("serialize"),
            "\"channel_name_taken\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::ChannelNotFound).expect("serialize"),
            "\"channel_not_found\""
        );
    }

    #[test]
    fn channel_type_serde_matches_storage() {
        // Строковое представление типа совпадает с CHECK-ограничением БД.
        assert_eq!(ChannelType::Text.as_str(), "text");
        assert_eq!(ChannelType::Voice.as_str(), "voice");
        let json = serde_json::to_string(&ChannelType::Voice).expect("serialize");
        assert_eq!(json, "\"voice\"");
        let back: ChannelType = serde_json::from_str("\"text\"").expect("deserialize");
        assert_eq!(back, ChannelType::Text);
        // Неизвестный тип отклоняется: протокол не допускает молчаливых потерь.
        assert!(serde_json::from_str::<ChannelType>("\"stage\"").is_err());
    }

    #[test]
    fn validate_channel_name_boundaries() {
        // Пробелы по краям отбрасываются, внутренние пробелы разрешены.
        assert_eq!(validate_channel_name("общий"), Ok(()));
        assert_eq!(validate_channel_name("  общий канал  "), Ok(()));
        assert_eq!(validate_channel_name("общий канал"), Ok(()));
        // Пустые и пробельные — отклоняются.
        assert_eq!(
            validate_channel_name(""),
            Err(ErrorCode::InvalidChannelName)
        );
        assert_eq!(
            validate_channel_name("   "),
            Err(ErrorCode::InvalidChannelName)
        );
        // Unicode разрешён; лимит длины в символах.
        assert_eq!(
            validate_channel_name(&"я".repeat(CHANNEL_NAME_MAX_LEN)),
            Ok(())
        );
        assert_eq!(
            validate_channel_name(&"я".repeat(CHANNEL_NAME_MAX_LEN + 1)),
            Err(ErrorCode::InvalidChannelName)
        );
        // Управляющие символы запрещены.
        assert_eq!(
            validate_channel_name("kanal\nsecond"),
            Err(ErrorCode::InvalidChannelName)
        );
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        assert!(serde_json::from_str::<ClientMessage>(r#"{"type":"hack"}"#).is_err());
    }

    #[test]
    fn chat_messages_are_snake_case() {
        let json = serde_json::to_string(&ClientMessage::SubscribeChannel { channel_id: 5 })
            .expect("serialize");
        assert!(json.contains("\"type\":\"subscribe_channel\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::UnsubscribeChannel { channel_id: 5 })
            .expect("serialize");
        assert!(json.contains("\"type\":\"unsubscribe_channel\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::SendChatMessage {
            channel_id: 5,
            request_id: "r".into(),
            text: "т".into(),
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"send_chat_message\""), "{json}");
        let json = serde_json::to_string(&ClientMessage::LoadChannelHistory {
            channel_id: 5,
            before_id: None,
            after_id: None,
            limit: 10,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"load_channel_history\""), "{json}");

        let json = serde_json::to_string(&ServerMessage::ChannelSubscribed {
            channel_id: 5,
            latest_message_id: 0,
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"channel_subscribed\""), "{json}");
        let json = serde_json::to_string(&ServerMessage::ChannelHistory {
            channel_id: 5,
            messages: vec![],
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"channel_history\""), "{json}");
        let json = serde_json::to_string(&ServerMessage::ChatMessageSent {
            request_id: "r".into(),
            message: ChatMessage {
                id: 1,
                channel_id: 5,
                author_id: 2,
                author_name: "anna".into(),
                text: "т".into(),
                sent_at: 0,
            },
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"chat_message_sent\""), "{json}");
        let json = serde_json::to_string(&ServerMessage::ChatMessagePosted {
            message: ChatMessage {
                id: 1,
                channel_id: 5,
                author_id: 2,
                author_name: "anna".into(),
                text: "т".into(),
                sent_at: 0,
            },
        })
        .expect("serialize");
        assert!(json.contains("\"type\":\"chat_message_posted\""), "{json}");
    }

    #[test]
    fn error_without_request_id_keeps_compact_form() {
        // Обратная совместимость формы: ошибка без привязки к запросу
        // сериализуется без поля request_id.
        let json = serde_json::to_string(&ServerMessage::Error {
            code: ErrorCode::VoiceChannelFull,
            request_id: None,
        })
        .expect("serialize");
        assert_eq!(json, "{\"type\":\"error\",\"code\":\"voice_channel_full\"}");
        // Форма с привязкой к запросу.
        let json = serde_json::to_string(&ServerMessage::Error {
            code: ErrorCode::MessageTooLong,
            request_id: Some("r1".into()),
        })
        .expect("serialize");
        assert!(json.contains("\"request_id\":\"r1\""), "{json}");
        // Отсутствие поля разбирается как None.
        let parsed: ServerMessage =
            serde_json::from_str(r#"{"type":"error","code":"voice_channel_full"}"#)
                .expect("deserialize");
        assert_eq!(
            parsed,
            ServerMessage::Error {
                code: ErrorCode::VoiceChannelFull,
                request_id: None
            }
        );
    }

    #[test]
    fn chat_error_codes_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::NotTextChannel).expect("serialize"),
            "\"not_text_channel\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::EmptyMessage).expect("serialize"),
            "\"empty_message\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::MessageTooLong).expect("serialize"),
            "\"message_too_long\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InvalidMessageText).expect("serialize"),
            "\"invalid_message_text\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InvalidRequestId).expect("serialize"),
            "\"invalid_request_id\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::RequestIdConflict).expect("serialize"),
            "\"request_id_conflict\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::InvalidHistoryQuery).expect("serialize"),
            "\"invalid_history_query\""
        );
    }

    #[test]
    fn validate_message_text_boundaries() {
        // Пустой текст и только пробелы отклоняются.
        assert_eq!(validate_message_text(""), Err(ErrorCode::EmptyMessage));
        assert_eq!(validate_message_text("   "), Err(ErrorCode::EmptyMessage));
        // Обычный текст и переносы строк разрешены.
        assert_eq!(validate_message_text("привет"), Ok(()));
        assert_eq!(validate_message_text("строка1\nстрока2"), Ok(()));
        assert_eq!(validate_message_text("таб\there"), Ok(()));
        // Граница длины: MESSAGE_MAX_LEN — допустимо, больше — нет.
        assert_eq!(validate_message_text(&"я".repeat(MESSAGE_MAX_LEN)), Ok(()));
        assert_eq!(
            validate_message_text(&"я".repeat(MESSAGE_MAX_LEN + 1)),
            Err(ErrorCode::MessageTooLong)
        );
        // Прочие управляющие символы запрещены.
        assert_eq!(
            validate_message_text("nul\0byte"),
            Err(ErrorCode::InvalidMessageText)
        );
        // Перенос строки и табуляция — не помеха.
        assert_eq!(validate_message_text("\nтекст\n"), Ok(()));
    }

    #[test]
    fn validate_request_id_boundaries() {
        assert_eq!(validate_request_id("r1"), Ok(()));
        assert_eq!(validate_request_id(""), Err(ErrorCode::InvalidRequestId));
        assert_eq!(validate_request_id(&"r".repeat(REQUEST_ID_MAX_LEN)), Ok(()));
        assert_eq!(
            validate_request_id(&"r".repeat(REQUEST_ID_MAX_LEN + 1)),
            Err(ErrorCode::InvalidRequestId)
        );
        // Идентификатор не нормализуется: пробелы значимы, но
        // управляющие символы запрещены.
        assert_eq!(validate_request_id(" r "), Ok(()));
        assert_eq!(
            validate_request_id("r\n1"),
            Err(ErrorCode::InvalidRequestId)
        );
    }
}
