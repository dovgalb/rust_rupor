//! Частотный лимит отправки сообщений чата: скользящее окно на
//! пользователя. Ограничивает размер и частоту входных данных:
//! слишком быстрый автор не вытесняет из очереди остальных.
//!
//! Считаются все попытки отправки, дошедшие до лимитера (включая
//! идемпотентные повторы): повторная отправка не даёт обойти лимит.
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
struct History {
    /// Моменты отправок внутри окна.
    moments: VecDeque<Instant>,
}

/// Рейт-лимитер отправки сообщений: не более `max` отправка за `window`
/// на пользователя.
pub struct SendRateLimiter {
    window: Duration,
    max: usize,
    inner: Mutex<HashMap<u64, History>>,
}

impl SendRateLimiter {
    /// Создать лимитер: не более `max` отправок за `window` на пользователя.
    pub fn new(window: Duration, max: usize) -> Self {
        Self {
            window,
            max,
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Разрешена ли отправка: если да — попытка засчитывается в окно.
    pub fn try_send(&self, user_id: u64) -> bool {
        let mut inner = self.lock();
        let history = inner.entry(user_id).or_default();
        history
            .moments
            .retain(|moment| moment.elapsed() < self.window);
        if history.moments.len() >= self.max {
            return false;
        }
        history.moments.push_back(Instant::now());
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, History>> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner.lock().expect("send rate limiter mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_until_limit_reached() {
        let limiter = SendRateLimiter::new(Duration::from_secs(60), 2);
        assert!(limiter.try_send(1));
        assert!(limiter.try_send(1));
        assert!(!limiter.try_send(1), "третья отправка после двух за окно");
        // Другой пользователь не затронут.
        assert!(limiter.try_send(2));
    }

    #[test]
    fn moments_fall_out_of_window() {
        // Короткое окно: отправки «старевают» без подмены часов.
        let limiter = SendRateLimiter::new(Duration::from_millis(60), 1);
        assert!(limiter.try_send(1));
        assert!(!limiter.try_send(1));
        std::thread::sleep(Duration::from_millis(80));
        assert!(limiter.try_send(1), "после окна отправка снова разрешена");
    }

    #[test]
    fn limits_are_per_user() {
        let limiter = SendRateLimiter::new(Duration::from_secs(60), 1);
        assert!(limiter.try_send(1));
        assert!(!limiter.try_send(1));
        assert!(
            limiter.try_send(2),
            "лимит не переносится на другого пользователя"
        );
    }
}
