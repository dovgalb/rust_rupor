//! Ограничение частоты попыток по IP-адресу (антибрутфорс).
//!
//! Считаются только *неудачные* попытки входа/регистрации/смены пароля:
//! успешные входы не блокируют легитимных пользователей за общим NAT.
//! Скользящее окно: каждая неудача живёт `window`, после чего удаляется.
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
struct History {
    /// Моменты неудачных попыток внутри окна, по убыванию свежести.
    failures: Vec<Instant>,
}

/// Рейт-лимитер неудачных попыток аутентификации по IP.
pub struct RateLimiter {
    window: Duration,
    max_failures: usize,
    inner: Mutex<HashMap<IpAddr, History>>,
}

impl RateLimiter {
    /// Создать лимитер: не более `max_failures` неудач за `window`.
    pub fn new(window: Duration, max_failures: usize) -> Self {
        Self {
            window,
            max_failures,
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Разрешена ли ещё одна попытка с этого IP. Не записывает попытку.
    pub fn allow(&self, ip: IpAddr) -> bool {
        let mut inner = self.lock();
        let Some(history) = inner.get_mut(&ip) else {
            return true;
        };
        history
            .failures
            .retain(|moment| moment.elapsed() < self.window);
        if history.failures.is_empty() {
            inner.remove(&ip);
            return true;
        }
        history.failures.len() < self.max_failures
    }

    /// Записать неудачную попытку с этого IP.
    pub fn record_failure(&self, ip: IpAddr) {
        let mut inner = self.lock();
        let history = inner.entry(ip).or_default();
        history
            .failures
            .retain(|moment| moment.elapsed() < self.window);
        history.failures.push(Instant::now());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<IpAddr, History>> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner.lock().expect("rate limiter mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip() -> IpAddr {
        "127.0.0.1".parse().unwrap()
    }

    #[test]
    fn allows_until_limit_reached() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 2);
        assert!(limiter.allow(ip()));
        limiter.record_failure(ip());
        assert!(limiter.allow(ip()));
        limiter.record_failure(ip());
        assert!(!limiter.allow(ip()), "третья попытка после двух неудач");
    }

    #[test]
    fn failures_fall_out_of_window() {
        // Короткое окно: неудачи «стареют» без подмены часов.
        let limiter = RateLimiter::new(Duration::from_millis(60), 1);
        limiter.record_failure(ip());
        assert!(!limiter.allow(ip()));
        std::thread::sleep(Duration::from_millis(80));
        assert!(limiter.allow(ip()), "после окна попытка снова разрешена");
    }

    #[test]
    fn limits_are_per_ip() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 1);
        let other: IpAddr = "10.0.0.1".parse().unwrap();
        limiter.record_failure(ip());
        assert!(!limiter.allow(ip()));
        assert!(limiter.allow(other), "лимит не переносится на другой IP");
    }
}
