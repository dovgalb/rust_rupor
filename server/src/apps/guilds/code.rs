//! Коды приглашений: генерация из защищённого алфавита
//! (без неоднозначных символов O/0, I/1) и хэш для хранения.
//!
//! Полный код показывается пользователю один раз при создании;
//! в БД хранится только SHA-256 хэш (уникальный индекс).

use rand::Rng;
use sha2::{Digest, Sha256};

use crate::constants::{CODE_ALPHABET, INVITE_CODE_LEN};

/// Сгенерировать код приглашения из [CODE_ALPHABET] длиной
/// [INVITE_CODE_LEN].
pub fn generate_invite_code() -> String {
    (0..INVITE_CODE_LEN)
        .map(|_| CODE_ALPHABET[rand::rng().random_range(0..CODE_ALPHABET.len())])
        .collect()
}

/// SHA-256 хэш кода приглашения в hex — единственная форма кода в БД.
pub fn invite_code_hash(code: &str) -> String {
    to_hex(&Sha256::digest(code.as_bytes()))
}

/// Hex-кодирование байт.
fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_code_shape() {
        for _ in 0..100 {
            let code = generate_invite_code();
            assert_eq!(code.chars().count(), INVITE_CODE_LEN);
            assert!(code.chars().all(|c| CODE_ALPHABET.contains(&c)));
        }
    }

    #[test]
    fn invite_codes_differ() {
        // Вероятность совпадения кодов длины 10 ничтожна; проверка —
        // что генератор не ленивый константный.
        let codes: std::collections::HashSet<String> =
            (0..50).map(|_| generate_invite_code()).collect();
        assert!(codes.len() > 1);
    }

    #[test]
    fn invite_code_hash_is_sha256_hex() {
        // Известная проверка: sha256("abc").
        assert_eq!(
            invite_code_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(invite_code_hash("abc").len(), 64);
        assert_ne!(invite_code_hash("abc"), invite_code_hash("abd"));
    }
}
