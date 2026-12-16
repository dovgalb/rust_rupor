//! Реестр активных соединений и канал сообщений отдельного сокета.
//!
//! Управление подключениями разделено с голосовым состоянием
//! ([crate::apps::audio::presence]): реестр знает только о сокетах
//! пользователей, поэтому позднее через сокет можно получать чат,
//! не входя в голос.
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use protocol::ServerMessage;
use tokio::sync::mpsc::{channel, Receiver, Sender};

use crate::constants::OUT_CHANNEL_CAPACITY;

/// Сообщение от приложения к задаче соединения.
#[derive(Debug, PartialEq)]
pub enum OutMessage {
    /// Текстовое сообщение протокола.
    Server(ServerMessage),
    /// Бинарный аудиокадр для пересылки участнику.
    Binary(Vec<u8>),
    /// Принудительное закрытие: вошёл новый сокет того же пользователя.
    Kick,
}

/// Ограниченная очередь: один медленный клиент не съедает память
/// сервера. Отправители используют `try_send`: при переполнении
/// событие отбрасывается (аудиокадр устарел, событие чата
/// восстанавливается загрузкой истории по курсору ID).
pub type OutSender = Sender<OutMessage>;
pub type OutReceiver = Receiver<OutMessage>;

/// Создать канал для соединения (ёмкость [OUT_CHANNEL_CAPACITY]).
pub fn out_channel() -> (OutSender, OutReceiver) {
    channel(OUT_CHANNEL_CAPACITY)
}

/// Контекст пользователя одного сокета: идентифицирован аутентификацией.
pub struct SocketContext {
    pub user_id: u64,
    pub username: String,
    /// Поколение соединения в реестре: подписки чата привязываются
    /// к нему, рассылка отбрасывает записи вытесненных сокетов.
    pub generation: u64,
    /// Токен сессии этого соединения; нужен для `logout`.
    pub session_token: Option<String>,
    /// Канал этого сокета для рассылок (peer_joined, kick и т.д.).
    pub out_tx: OutSender,
}

struct ConnHandle {
    tx: OutSender,
    generation: u64,
}

/// Реестр активных соединений: пользователь → его текущий сокет.
#[derive(Default)]
pub struct ConnectionRegistry {
    inner: Mutex<HashMap<u64, ConnHandle>>,
    /// счётчик поколений соединений: защищает очистку от гонки с kick.
    next_generation: AtomicU64,
}

/// Результат регистрации соединения.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Connection {
    /// Поколение соединения: задача сокета обязана передать его при очистке.
    pub generation: u64,
    /// Существующее соединение заменено (старый сокет вытеснен):
    /// вызывающий код обязан очистить голосовое состояние пользователя.
    pub replaced_existing: bool,
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Зарегистрировать соединение пользователя.
    ///
    /// Если у пользователя уже есть соединение — старый сокет закрывается
    /// (Kick), а результат сообщает о замене.
    pub fn register(&self, user_id: u64, tx: OutSender) -> Connection {
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let mut inner = self.lock();
        let replaced_existing = match inner.insert(
            user_id,
            ConnHandle {
                tx: tx.clone(),
                generation,
            },
        ) {
            Some(old) => {
                // Старый сокет вытеснен: закрыть его. Очередь могла
                // быть полна (медленный клиент): kick отбрасывается,
                // но старый сокет безопасен — его поколение больше
                // не текущее, рассылки его отсеивают.
                let _ = old.tx.try_send(OutMessage::Kick);
                true
            }
            None => false,
        };
        Connection {
            generation,
            replaced_existing,
        }
    }

    /// Канал текущего соединения пользователя для рассылок
    /// (события сообщества уходят только действующим участникам).
    /// `None` — пользователь не подключён.
    pub fn lookup(&self, user_id: u64) -> Option<OutSender> {
        let inner = self.lock();
        inner.get(&user_id).map(|handle| handle.tx.clone())
    }

    /// Поколение текущего соединения пользователя: `None` — не
    /// подключён. Рассылки чата сверяют его с поколением в записи
    /// подписки: вытесненный сокет не получает события.
    pub fn generation_of(&self, user_id: u64) -> Option<u64> {
        let inner = self.lock();
        inner.get(&user_id).map(|handle| handle.generation)
    }

    /// Удалить соединение при закрытии сокета.
    ///
    /// `generation` защищает от гонки: если пользователя уже "подхватил"
    /// новый сокет (Kick), стартовая задача не должна удалить новое
    /// соединение. Возвращает `true`, если удалённое соединение — текущее
    /// для пользователя; тогда вызывающий код очищает голосовое состояние.
    pub fn remove(&self, user_id: u64, generation: u64) -> bool {
        let mut inner = self.lock();
        let is_current = inner
            .get(&user_id)
            .is_none_or(|handle| handle.generation == generation);
        if !is_current {
            return false;
        }
        inner.remove(&user_id);
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, ConnHandle>> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner.lock().expect("connections mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_reports_replacement_and_kicks_old_socket() {
        let registry = ConnectionRegistry::new();
        let (tx_first, mut rx_first) = out_channel();
        let (tx_second, _rx_second) = out_channel();

        let first = registry.register(1, tx_first.clone());
        assert!(
            !first.replaced_existing,
            "первое соединение не кого не вытесняет"
        );
        assert!(rx_first.try_recv().is_err());

        let second = registry.register(1, tx_second);
        assert!(second.replaced_existing);
        assert_ne!(first.generation, second.generation);
        // Старый сокет получил Kick.
        assert_eq!(rx_first.try_recv().expect("kick"), OutMessage::Kick);
    }

    #[test]
    fn remove_does_not_touch_new_socket() {
        let registry = ConnectionRegistry::new();
        let (tx_old, _rx_old) = out_channel();
        let (tx_new, _rx_new) = out_channel();

        let old = registry.register(1, tx_old.clone());
        registry.register(1, tx_new);

        // Стартовая задача завершилась и пытается удалить соединение.
        assert!(!registry.remove(1, old.generation));
        // Новое соединение не тронуто: новый register не даёт Kick.
        let (tx_again, mut rx_again) = out_channel();
        registry.register(1, tx_again);
        assert!(rx_again.try_recv().is_err());
    }

    #[test]
    fn remove_current_connection_returns_true() {
        let registry = ConnectionRegistry::new();
        let (tx, _rx) = out_channel();
        let connection = registry.register(1, tx);

        assert!(registry.remove(1, connection.generation));
        // После удаления записи нет: следующая регистрация не вытесняет
        // и не шлёт Kick.
        let (tx_again, mut rx_again) = out_channel();
        let again = registry.register(1, tx_again);
        assert!(!again.replaced_existing);
        assert!(rx_again.try_recv().is_err());
    }

    #[test]
    fn lookup_returns_current_socket_sender() {
        let registry = ConnectionRegistry::new();
        let (tx_first, _rx_first) = out_channel();
        let (tx_second, _rx_second) = out_channel();

        assert!(
            registry.lookup(1).is_none(),
            "незарегистрированный пользователь"
        );
        let first = registry.register(1, tx_first.clone());
        assert!(registry.lookup(1).is_some());

        // Второй сокет вытесняет первый: очистка старой генерации
        // не трогает текущее соединение.
        let second = registry.register(1, tx_second);
        assert!(!registry.remove(1, first.generation));
        assert!(registry.lookup(1).is_some());

        // Текущее соединение удаляется штатно:lookup пуст.
        assert!(registry.remove(1, second.generation));
        assert!(registry.lookup(1).is_none());
    }

    #[test]
    fn generation_of_tracks_current_socket() {
        let registry = ConnectionRegistry::new();
        assert_eq!(registry.generation_of(1), None);

        let first = registry.register(1, out_channel().0);
        assert_eq!(registry.generation_of(1), Some(first.generation));

        // Новый сокет заменяет старый: поколение — новое.
        let second = registry.register(1, out_channel().0);
        assert_eq!(registry.generation_of(1), Some(second.generation));

        // Очистка старой генерации не скрывает текущее соединение.
        assert!(!registry.remove(1, first.generation));
        assert_eq!(registry.generation_of(1), Some(second.generation));

        assert!(registry.remove(1, second.generation));
        assert_eq!(registry.generation_of(1), None);
    }

    #[test]
    fn generations_differ_between_users() {
        let registry = ConnectionRegistry::new();
        let (tx, _rx) = out_channel();
        let first = registry.register(1, tx.clone());
        let second = registry.register(2, tx);
        assert_ne!(first.generation, second.generation);
    }
}
