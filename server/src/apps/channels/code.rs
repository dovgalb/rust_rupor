//! Коды старых комнат: генерация из защищённого алфавита
//! (без неоднозначных символов O/0, I/1).

use rand::Rng;

use crate::constants::{ROOM_CODE_ALPHABET, ROOM_CODE_LEN};

/// Сгенерировать код комнаты из [ROOM_CODE_ALPHABET] длиной
/// [ROOM_CODE_LEN].
pub fn generate_room_code() -> String {
    (0..ROOM_CODE_LEN)
        .map(|_| ROOM_CODE_ALPHABET[rand::rng().random_range(0..ROOM_CODE_ALPHABET.len())])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_code_shape() {
        for _ in 0..100 {
            let code = generate_room_code();
            assert_eq!(code.len(), ROOM_CODE_LEN);
            assert!(code.chars().all(|c| ROOM_CODE_ALPHABET.contains(&c)));
        }
    }

    #[test]
    fn room_codes_differ() {
        // Вероятность совпадения двух кодов ничтожна; проверка — что
        // генератор не ленивый константный.
        let codes: std::collections::HashSet<String> =
            (0..50).map(|_| generate_room_code()).collect();
        assert!(codes.len() > 1);
    }
}
