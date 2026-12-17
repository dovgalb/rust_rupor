//! Идентификаторы запросов отправки сообщений (ключи идемпотентности).
//!
//! Сервер привязывает ключ к автору: идентификатор обязан быть
//! уникальным в пределах отправок пользователя и проходить проверку
//! `protocol::validate_request_id` (непустой, до `REQUEST_ID_MAX_LEN`,
//! без управляющих символов).

use std::time::{SystemTime, UNIX_EPOCH};

/// Собрать идентификатор запроса: пользователь, время в наносекундах,
/// порядковый счётчик. Счётчик гарантирует уникальность при двух
/// отправках в одну и ту же наносекунду.
///
/// Чистая функция: время передаётся снаружи (тестируемость).
pub fn make_request_id(user_id: u64, nanos: u64, counter: u32) -> String {
    format!("{user_id}-{nanos}-{counter}")
}

/// Текущее время в наносекундах от эпохи Unix (для [`make_request_id`]).
pub fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::REQUEST_ID_MAX_LEN;

    #[test]
    fn request_id_format_and_validation() {
        let id = make_request_id(7, 1_700_000_000_000_000_000, 42);
        assert_eq!(id, "7-1700000000000000000-42");
        // Формат проходит проверку протокола: длина и символы.
        assert!(id.len() <= REQUEST_ID_MAX_LEN);
        assert!(protocol::validate_request_id(&id).is_ok());
    }

    #[test]
    fn request_ids_differ_by_counter() {
        // Две отправки в одну наносекунду: идентификаторы различны.
        let a = make_request_id(7, 100, 1);
        let b = make_request_id(7, 100, 2);
        assert_ne!(a, b);
    }

    #[test]
    fn worst_case_length_within_limit() {
        // Максимальные значения компонентов: идентификатор не длиннее
        // REQUEST_ID_MAX_LEN.
        let id = make_request_id(u64::MAX, u64::MAX, u32::MAX);
        assert!(id.len() <= REQUEST_ID_MAX_LEN, "{id}");
        assert!(protocol::validate_request_id(&id).is_ok());
    }
}
