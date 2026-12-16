//! Реестр подписок на комнаты текстового чата: комната → пользователи
//! и поколение их соединений.
//!
//! Онлайн-состояние живёт только здесь: SQLite хранит сообщения.
//! Подписка привязана к поколению соединения ([Connection] при
//! регистрации в реестре соединений): рассылка сверяет поколение с
//! текущим соединением пользователя, поэтому записи вытесненного
//! сокета не доставляются, даже если кадр kick не дошёл (ограниченная
//! очередь сокета).
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
struct SubscriptionInner {
    /// channel_id → (user_id → поколение соединения).
    channels: HashMap<u64, HashMap<u64, u64>>,
}

/// Реестр подписок на комнаты чата.
#[derive(Default)]
pub struct ChatSubscriptions {
    inner: Mutex<SubscriptionInner>,
}

impl ChatSubscriptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Подписать пользователя на комнату. Повторная подписка того же
    /// пользователя (того же или нового поколения) идемпотентна:
    /// хранится одно вхождение на пользователя в комнате.
    pub fn subscribe(&self, channel_id: u64, user_id: u64, generation: u64) {
        let mut inner = self.lock();
        inner
            .channels
            .entry(channel_id)
            .or_default()
            .insert(user_id, generation);
    }

    /// Отписать пользователя от комнаты. Идемпотентно: отсутствие
    /// записи — не ошибка (отписка не проверяет доступ).
    pub fn unsubscribe(&self, channel_id: u64, user_id: u64) {
        let mut inner = self.lock();
        if let Some(subscribers) = inner.channels.get_mut(&channel_id) {
            subscribers.remove(&user_id);
            if subscribers.is_empty() {
                inner.channels.remove(&channel_id);
            }
        }
    }

    /// Подписчики комнаты: `(user_id, поколение соединения)`.
    /// Проверка актуальности поколения — задача рассылающего кода
    /// (сравнение с текущим соединением пользователя).
    pub fn subscribers(&self, channel_id: u64) -> Vec<(u64, u64)> {
        let inner = self.lock();
        match inner.channels.get(&channel_id) {
            Some(subscribers) => subscribers
                .iter()
                .map(|(&user_id, &generation)| (user_id, generation))
                .collect(),
            None => Vec::new(),
        }
    }

    /// Удалить все подписки пользователя: закрытие его текущего
    /// соединения. Записи вытесненного сокета остаются до очистки —
    /// они не доставляются (фильтр поколений), а удаление текущим
    /// соединением убирает и их.
    pub fn remove_user(&self, user_id: u64) {
        let mut inner = self.lock();
        inner.channels.retain(|_, subscribers| {
            subscribers.remove(&user_id);
            !subscribers.is_empty()
        });
    }

    /// Удалить все подписки комнаты: комната удалена владельцем.
    /// Рассылка в удалённую комнату прекращается сразу; клиент
    /// закрывает чат по событию `channel_deleted`.
    pub fn remove_channel(&self, channel_id: u64) {
        let mut inner = self.lock();
        inner.channels.remove(&channel_id);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SubscriptionInner> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner
            .lock()
            .expect("chat subscriptions mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_and_subscribers() {
        let subs = ChatSubscriptions::new();
        assert!(subs.subscribers(1).is_empty());

        subs.subscribe(1, 10, 100);
        subs.subscribe(1, 20, 200);
        let mut got = subs.subscribers(1);
        got.sort();
        assert_eq!(got, vec![(10, 100), (20, 200)]);

        // Повторная подписка идемпотентна: одно вхождение на пользователя.
        subs.subscribe(1, 10, 100);
        assert_eq!(subs.subscribers(1).len(), 2);
    }

    #[test]
    fn resubscribe_updates_generation() {
        // Новое соединение того же пользователя заменяет поколение:
        // старая запись не доставляется фильтром поколений.
        let subs = ChatSubscriptions::new();
        subs.subscribe(1, 10, 100);
        subs.subscribe(1, 10, 200);
        assert_eq!(subs.subscribers(1), vec![(10, 200)]);
    }

    #[test]
    fn unsubscribe_is_idempotent() {
        let subs = ChatSubscriptions::new();
        // Отписка без подписки: не паника, записей нет.
        subs.unsubscribe(1, 10);
        assert!(subs.subscribers(1).is_empty());

        subs.subscribe(1, 10, 100);
        subs.subscribe(1, 20, 200);
        subs.unsubscribe(1, 10);
        assert_eq!(subs.subscribers(1), vec![(20, 200)]);
        // Повторная отписка: без изменений.
        subs.unsubscribe(1, 10);
        assert_eq!(subs.subscribers(1), vec![(20, 200)]);
        // Отписка последнего: комната исчезает из реестра.
        subs.unsubscribe(1, 20);
        assert!(subs.subscribers(1).is_empty());
        assert!(subs.subscribers(999).is_empty());
    }

    #[test]
    fn remove_channel_clears_all_subscribers() {
        let subs = ChatSubscriptions::new();
        subs.subscribe(1, 10, 100);
        subs.subscribe(1, 20, 200);
        subs.subscribe(2, 10, 100);

        subs.remove_channel(1);
        assert!(subs.subscribers(1).is_empty());
        // Другая комната не затронута.
        assert_eq!(subs.subscribers(2), vec![(10, 100)]);
        // Повторное удаление: без изменений.
        subs.remove_channel(1);
    }

    #[test]
    fn remove_user_clears_all_channels() {
        let subs = ChatSubscriptions::new();
        subs.subscribe(1, 10, 100);
        subs.subscribe(2, 10, 100);
        subs.subscribe(1, 20, 200);

        subs.remove_user(10);
        assert_eq!(subs.subscribers(1), vec![(20, 200)]);
        assert!(subs.subscribers(2).is_empty());
    }
}
