//! Пароли (Argon2id) и сессии (случайный токен, в БД только SHA-256).
//! Чистые функции без I/O; интеграционные проверки (хэш пароля,
//! уникальность, токены) — в `server/tests/auth_flow.rs` через живой сервер.
//!
//! Асинхронные обёртки (`*_async`) выносят вычисление Argon2 в блокирующий
//! пул потоков и ограничивают параллелизм семафором: лавина запросов
//! не должна занимать рабочие потоки Tokio.

use std::sync::OnceLock;

use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::constants::SESSION_TOKEN_LEN;

/// Ошибка подсистемы безопасности.
#[derive(Debug, thiserror::Error)]
pub enum SecurityError {
    #[error("failed to hash password")]
    HashFailed,
}

/// Argon2id (RFC 9106, version 0x13) с параметрами по умолчанию
/// (m = 19 MiB, t = 3, p = 1).
fn argon2() -> argon2::Argon2<'static> {
    use argon2::Algorithm;
    use argon2::Argon2;
    use argon2::Params;
    use argon2::Version;
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        // Параметры по умолчанию валидны по определению.
        Params::new(19_456, 3, 1, None).expect("default argon2id params must be valid"),
    )
}

/// Соль по умолчанию для Argon2 — 16 байт.
const SALT_LEN: usize = 16;

/// Посчитать хэш пароля в формате PHC (хранится в БД как строка).
pub fn hash_password(password: &str) -> Result<String, SecurityError> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let mut salt_bytes = [0u8; SALT_LEN];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|_| SecurityError::HashFailed)?;
    let hash = argon2()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| SecurityError::HashFailed)?;
    Ok(hash.to_string())
}

/// Проверить пароль против хэша из БД.
pub fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Число параллельных вычислений Argon2. Одно: вычисление тяжёлое и
/// короткое, семафор не даёт лавине запросов занять все потоки.
const ARGON2_PARALLELISM: usize = 1;

fn argon2_slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Semaphore::new(ARGON2_PARALLELISM))
}

/// Асинхронный хэш пароля: вычисление в блокирующем пуле, параллелизм
/// ограничен семафором. Ошибка пула (отмена/паника) — ошибка хэша.
pub async fn hash_password_async(password: &str) -> Result<String, SecurityError> {
    let owned = password.to_string();
    let _permit = argon2_slots().acquire().await;
    match tokio::task::spawn_blocking(move || hash_password(&owned)).await {
        Ok(result) => result,
        // Паника внутри spawn_blocking уже залогирована рантаймом.
        Err(_) => Err(SecurityError::HashFailed),
    }
}

/// Асинхронная проверка пароля: те же гарантии, что у [`verify_password`].
pub async fn verify_password_async(password: &str, hash: &str) -> bool {
    let password = password.to_string();
    let hash = hash.to_string();
    let _permit = argon2_slots().acquire().await;
    // Сбой пула (отмена/паника) — пароль не подтверждён.
    tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or_default()
}

/// Сгенерировать токен сессии: 32 случайных байта в hex (для передачи по WS).
pub fn generate_token() -> String {
    let mut bytes = [0u8; SESSION_TOKEN_LEN];
    rand::rng().fill_bytes(&mut bytes);
    to_hex(&bytes)
}

/// SHA-256 от токена в hex — единственная форма токена в БД.
pub fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    to_hex(&digest)
}

/// Hex-кодирование байтов (без внешних зависимостей).
pub fn to_hex(bytes: &[u8]) -> String {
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
    fn password_hash_is_argon2id_phc() {
        let hash = hash_password("secret123").expect("hash");
        assert!(hash.starts_with("$argon2id$"), "{hash}");
        assert!(hash.contains("$v=19$"), "{hash}");
        assert!(verify_password("secret123", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn password_hashes_are_salted() {
        let a = hash_password("secret123").expect("hash");
        let b = hash_password("secret123").expect("hash");
        assert_ne!(a, b);
        assert!(verify_password("secret123", &a));
        assert!(verify_password("secret123", &b));
    }

    #[test]
    fn garbage_hash_fails_verification() {
        assert!(!verify_password("x", "not-a-phc-string"));
        assert!(!verify_password("x", ""));
    }

    #[test]
    fn token_is_32_bytes_hex() {
        let token = generate_token();
        assert_eq!(token.len(), SESSION_TOKEN_LEN * 2);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, generate_token());
    }

    #[test]
    fn token_hash_is_sha256_hex() {
        // Известная проверка: sha256("abc")
        assert_eq!(
            token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(token_hash("abc").len(), 64);
    }

    #[test]
    fn to_hex_matches_format() {
        assert_eq!(to_hex(&[0x00, 0x0f, 0xff]), "000fff");
        assert_eq!(to_hex(&[]), "");
    }
}
