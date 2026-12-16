//! Источник времени сервера.
//!
//! Срок действия сессий вычисляется в unix-секундах; тесты подменяют
//! часы, чтобы проверять истечение сессии без ожидания реального времени.

/// Источник unix-времени в секундах.
pub trait Clock: Send + Sync {
    /// Текущее время в unix-секундах.
    fn now_secs(&self) -> i64;
}

/// Часы операционной системы.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_secs(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            // Время до 1970 года невозможно; 0 — безопасный ноль отсчёта.
            .unwrap_or(0)
    }
}

/// Момент окончания сессии: creation + ttl. Насыщающее сложение:
/// аномально большой ttl не переполняет i64.
pub fn expires_at(created_secs: i64, ttl: std::time::Duration) -> i64 {
    created_secs.saturating_add(ttl.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_at_adds_ttl() {
        assert_eq!(expires_at(1_000, std::time::Duration::from_secs(60)), 1_060);
    }

    #[test]
    fn expires_at_saturates_on_absurd_ttl() {
        let huge = std::time::Duration::from_secs(i64::MAX as u64);
        assert_eq!(expires_at(1_000, huge), i64::MAX);
    }

    #[test]
    fn system_clock_is_after_2020() {
        // Отсчёт unix-времени: любое разумное Wall-clock время позже 2020 года.
        assert!(SystemClock.now_secs() > 1_577_836_800);
    }
}
