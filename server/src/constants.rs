//! Константы сервера. Единственное место, где они заданы.

use std::time::Duration;

/// Лимит участников комнаты.
pub const MAX_ROOM_MEMBERS: usize = 8;

/// Алфавит кода комнаты (без неоднозначных символов O/0, I/1).
pub const ROOM_CODE_ALPHABET: [char; 32] = [
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'L', 'M', 'N', 'P', 'Q', 'R', 'S', 'T', 'U',
    'V', 'W', 'X', 'Y', 'Z', '2', '3', '4', '5', '6', '7', '8', '9',
];

/// Длина кода комнаты.
pub const ROOM_CODE_LEN: usize = 6;

/// Максимум попыток сгенерировать уникальный код комнаты.
pub const ROOM_CODE_MAX_ATTEMPTS: usize = 10;

/// Длина случайного токена сессии в байтах.
pub const SESSION_TOKEN_LEN: usize = 32;

/// Срок действия сессии по умолчанию: 7 суток.
/// Переопределяется переменной `RAST_RUPOR_SESSION_TTL_SECS`.
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Интервал повторной проверки сессии на активном сокете
/// (защита от «молчащего» сокета с истёкшей сессией).
pub const DEFAULT_SESSION_RECHECK: Duration = Duration::from_secs(15);

/// Скользящее окно неудачных попыток аутентификации.
pub const AUTH_FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// Лимит неудачных попыток аутентификации с одного IP за окно.
/// Успешные входы не считаются: за общим NAT легитимные
/// пользователи не должны блокировать друг друга.
pub const AUTH_MAX_FAILURES: usize = 5;

/// Максимальный размер входящего сообщения WebSocket (собранных
/// из фрагментов). Команды протокола — короткий JSON, аудиокадр —
/// десятки байт; 64 КиБ с большим запасом ограничивают входные данные.
pub const MAX_WS_MESSAGE_BYTES: usize = 64 * 1024;
