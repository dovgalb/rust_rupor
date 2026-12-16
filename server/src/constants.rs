//! Константы сервера. Единственное место, где они заданы.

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
