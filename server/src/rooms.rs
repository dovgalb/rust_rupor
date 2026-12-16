//! In-memory реестр комнат и соединений.
//!
//! Онлайн-состояние живёт только здесь: кто в какой комнате, mute-статусы,
//! каналы для отправки сообщений соединениям. SQLite хранит только
//! персистентные данные (пользователи, сессии, метаданные комнат).
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use protocol::{RoomInfo, RoomMember, ServerMessage};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::constants::MAX_ROOM_MEMBERS;

/// Сообщение от hub'а к задаче соединения.
#[derive(Debug, PartialEq)]
pub enum OutMessage {
    /// Текстовое сообщение протокола.
    Server(ServerMessage),
    /// Бинарный аудиокадр для пересылки участнику.
    Binary(Vec<u8>),
    /// Принудительное закрытие: вошёл новый сокет того же пользователя.
    Kick,
}

pub type OutSender = UnboundedSender<OutMessage>;

/// Создать канал для соединения.
pub fn out_channel() -> (OutSender, tokio::sync::mpsc::UnboundedReceiver<OutMessage>) {
    unbounded_channel()
}

struct MemberConn {
    user_id: u64,
    username: String,
    muted: bool,
    tx: OutSender,
}

impl MemberConn {
    fn to_member(&self) -> RoomMember {
        RoomMember {
            user_id: self.user_id,
            username: self.username.clone(),
            muted: self.muted,
        }
    }
}

struct Room {
    code: String,
    name: String,
    /// Порядок вставки: создатель — первый.
    members: Vec<MemberConn>,
}

struct ConnHandle {
    tx: OutSender,
    generation: u64,
}

#[derive(Default)]
struct HubInner {
    rooms: HashMap<u64, Room>,
    user_room: HashMap<u64, u64>,
    connections: HashMap<u64, ConnHandle>,
}

#[derive(Default)]
pub struct Hub {
    inner: Mutex<HubInner>,
    /// счётчик поколений соединений: защищает очистку от гонки с kick.
    next_generation: AtomicU64,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Зарегистрировать соединение пользователя. Возвращает generation
    /// соединения — его задача обязана передать его при очистке.
    ///
    /// Если у пользователя уже есть соединение — старый сокет закрывается
    /// (Kick), а из комнаты он снимается с рассылкой `peer_left` остальным.
    pub fn register_connection(&self, user_id: u64, tx: OutSender) -> u64 {
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let mut inner = self.lock();
        if let Some(old) = inner.connections.insert(
            user_id,
            ConnHandle {
                tx: tx.clone(),
                generation,
            },
        ) {
            self.remove_member_locked(&mut inner, user_id);
            let _ = old.tx.send(OutMessage::Kick);
        }
        generation
    }

    /// Войти в комнату. Атомарно покидает текущую (если она есть).
    ///
    /// Возвращает `RoomState` для вошедшего; остальным участникам уходит
    /// `peer_joined`. Ошибка `RoomFull` — лимит [MAX_ROOM_MEMBERS];
    /// при ошибке текущая комната НЕ покидается. Повторный вход в ту же
    /// комнату идемпотентен.
    pub fn join_room(
        &self,
        user_id: u64,
        username: &str,
        room_id: u64,
        code: &str,
        name: &str,
        tx: OutSender,
    ) -> Result<ServerMessage, protocol::ErrorCode> {
        let mut inner = self.lock();

        let already_in = inner.user_room.get(&user_id) == Some(&room_id);
        if let Some(room) = inner.rooms.get(&room_id) {
            if room.members.len() >= MAX_ROOM_MEMBERS {
                return Err(protocol::ErrorCode::RoomFull);
            }
        }
        // Комната создаётся в памяти при первом входе; данные — из БД.
        inner
            .rooms
            .entry(room_id)
            .or_insert_with(|| Room {
                code: code.to_string(),
                name: name.to_string(),
                members: Vec::new(),
            });

        if already_in {
            let room = inner
                .rooms
                .get(&room_id)
                .ok_or(protocol::ErrorCode::RoomNotFound)?;
            return Ok(ServerMessage::RoomState {
                room: RoomInfo {
                    code: room.code.clone(),
                    name: room.name.clone(),
                },
                members: room.members.iter().map(MemberConn::to_member).collect(),
            });
        }

        // Атомарный выход из текущей комнаты.
        self.remove_member_locked(&mut inner, user_id);

        {
            let room = inner
                .rooms
                .get_mut(&room_id)
                .ok_or(protocol::ErrorCode::RoomNotFound)?;
            room.members.push(MemberConn {
                user_id,
                username: username.to_string(),
                muted: false,
                tx: tx.clone(),
            });
        }
        inner.user_room.insert(user_id, room_id);

        let state = {
            let room = inner
                .rooms
                .get(&room_id)
                .ok_or(protocol::ErrorCode::RoomNotFound)?;
            ServerMessage::RoomState {
                room: RoomInfo {
                    code: room.code.clone(),
                    name: room.name.clone(),
                },
                members: room.members.iter().map(MemberConn::to_member).collect(),
            }
        };
        let joined = {
            let room = inner
                .rooms
                .get(&room_id)
                .ok_or(protocol::ErrorCode::RoomNotFound)?;
            ServerMessage::PeerJoined {
                member: room.members.last().expect("just pushed").to_member(),
            }
        };
        self.broadcast_locked(&inner, room_id, user_id, &joined);

        Ok(state)
    }

    /// Покинуть текущую комнату, если пользователь в ней.
    /// Остальным уходит `peer_left`.
    pub fn leave_room(&self, user_id: u64) {
        let mut inner = self.lock();
        self.remove_member_locked(&mut inner, user_id);
    }

    /// Обновить mute участника; остальным уходит `peer_muted`.
    pub fn set_muted(&self, user_id: u64, muted: bool) {
        let mut inner = self.lock();
        let Some(&room_id) = inner.user_room.get(&user_id) else {
            return;
        };
        let Some(room) = inner.rooms.get_mut(&room_id) else {
            return;
        };
        if let Some(member) = room.members.iter_mut().find(|m| m.user_id == user_id) {
            member.muted = muted;
        }
        let msg = ServerMessage::PeerMuted { user_id, muted };
        self.broadcast_locked(&inner, room_id, user_id, &msg);
    }

    /// Переслать бинарный кадр всем в комнате, кроме отправителя.
    ///
    /// Сервер не декодирует звук. Слишком большой кадр отбрасывается.
    pub fn relay_audio(&self, sender_user_id: u64, frame: Vec<u8>) {
        if frame.len() > protocol::audio::MAX_AUDIO_FRAME_BYTES {
            return;
        }
        let inner = self.lock();
        let Some(&room_id) = inner.user_room.get(&sender_user_id) else {
            return;
        };
        let Some(room) = inner.rooms.get(&room_id) else {
            return;
        };
        for member in &room.members {
            if member.user_id == sender_user_id {
                continue;
            }
            let _ = member.tx.send(OutMessage::Binary(frame.clone()));
        }
    }

    /// Удалить соединение при закрытии сокета.
    ///
    /// `generation` защищает от гонки: если пользователя уже "подхватил"
    /// новый сокет (Kick), стартовая задача не должна удалить новое
    /// соединение.
    pub fn remove_connection(&self, user_id: u64, generation: u64) {
        let mut inner = self.lock();
        let handle_matches = inner
            .connections
            .get(&user_id)
            .is_none_or(|handle| handle.generation == generation);
        if !handle_matches {
            return;
        }
        inner.connections.remove(&user_id);
        self.remove_member_locked(&mut inner, user_id);
    }

    /// Снять участника из его комнаты и разослать `peer_left` остальным.
    fn remove_member_locked(&self, inner: &mut HubInner, user_id: u64) {
        let Some(room_id) = inner.user_room.remove(&user_id) else {
            return;
        };
        let became_empty = {
            let Some(room) = inner.rooms.get_mut(&room_id) else {
                return;
            };
            room.members.retain(|m| m.user_id != user_id);
            room.members.is_empty()
        };
        let msg = ServerMessage::PeerLeft { user_id };
        self.broadcast_locked(inner, room_id, user_id, &msg);
        if became_empty {
            inner.rooms.remove(&room_id);
        }
    }

    /// Отправить сообщение всем в комнате, кроме `except_user_id`.
    fn broadcast_locked(&self, inner: &HubInner, room_id: u64, except_user_id: u64, msg: &ServerMessage) {
        let Some(room) = inner.rooms.get(&room_id) else {
            return;
        };
        for member in &room.members {
            if member.user_id == except_user_id {
                continue;
            }
            let _ = member.tx.send(OutMessage::Server(msg.clone()));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HubInner> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner.lock().expect("hub mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(user_id: u64, username: &str) -> RoomMember {
        RoomMember {
            user_id,
            username: username.into(),
            muted: false,
        }
    }

    /// Вычитать все сообщения из приёмника (в порядке доставки).
    fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<OutMessage>) -> Vec<OutMessage> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
        out
    }

    #[test]
    fn join_returns_state_and_notifies_peers() {
        let hub = Hub::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());

        let state = hub
            .join_room(1, "ivan", 10, "ABC123", "lobby", tx1)
            .expect("join");
        match &state {
            ServerMessage::RoomState { room, members } => {
                assert_eq!(room.code, "ABC123");
                assert_eq!(members, &[member(1, "ivan")]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Второй входит: получает своё состояние, первый — peer_joined.
        let state2 = hub
            .join_room(2, "anna", 10, "ABC123", "lobby", tx2)
            .expect("join");
        match &state2 {
            ServerMessage::RoomState { members, .. } => {
                assert_eq!(members.len(), 2);
            }
            other => panic!("unexpected: {other:?}"),
        }
        // peer_joined(2) уходит первому, не самому вошедшему.
        assert_eq!(
            rx1.try_recv().expect("peer_joined"),
            OutMessage::Server(ServerMessage::PeerJoined {
                member: member(2, "anna")
            })
        );
        assert!(rx2.try_recv().is_err(), "вошедший не получает peer_joined");
    }

    #[test]
    fn leave_broadcasts_peer_left() {
        let hub = Hub::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());
        hub.join_room(1, "ivan", 10, "C1", "n", tx1.clone()).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n", tx2.clone()).expect("join");
        // Юзер 1 при входе юзера 2 получил peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        hub.leave_room(1);
        // peer_left(1) уходит оставшемуся юзеру 2, не ушедшему.
        assert_eq!(
            rx2.try_recv().expect("peer_left"),
            OutMessage::Server(ServerMessage::PeerLeft { user_id: 1 })
        );
        assert!(rx1.try_recv().is_err(), "ушедший не получает peer_left");
    }

    #[test]
    fn join_other_room_atomically_leaves_current() {
        let hub = Hub::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();
        let (tx3, mut rx3) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());
        hub.register_connection(3, tx3.clone());

        hub.join_room(1, "ivan", 10, "C1", "n1", tx1.clone()).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n1", tx2.clone()).expect("join");
        hub.join_room(3, "petr", 20, "C2", "n2", tx3.clone()).expect("join");

        // Юзер 1 переходит из комнаты 10 в комнату 20.
        hub.join_room(1, "ivan", 20, "C2", "n2", tx1).expect("join");
        // Из старой комнаты 10 peer_left(1) получает юзер 2.
        assert_eq!(
            rx2.try_recv().expect("peer_left"),
            OutMessage::Server(ServerMessage::PeerLeft { user_id: 1 })
        );
        // В новую комнату 20 peer_joined(1) получает юзер 3.
        assert_eq!(
            rx3.try_recv().expect("peer_joined"),
            OutMessage::Server(ServerMessage::PeerJoined {
                member: member(1, "ivan")
            })
        );
    }

    #[test]
    fn room_full_at_limit() {
        let hub = Hub::new();
        let mut receivers = Vec::new();
        for user_id in 1u64..=(MAX_ROOM_MEMBERS as u64) {
            let (tx, rx) = out_channel();
            hub.register_connection(user_id, tx.clone());
            hub.join_room(user_id, "u", 10, "C1", "n", tx).expect("join");
            receivers.push(rx);
        }
        let (tx_extra, _rx) = out_channel();
        hub.register_connection(99, tx_extra.clone());
        assert_eq!(
            hub.join_room(99, "extra", 10, "C1", "n", tx_extra),
            Err(protocol::ErrorCode::RoomFull)
        );
        // При RoomFull текущая комната не покидается: юзер 1 всё ещё в комнате.
        let (tx1_again, _rx1) = out_channel();
        hub.register_connection(1, tx1_again.clone());
        // Повторный вход в ту же комнату successful (leave+join атомарны).
        assert!(hub
            .join_room(1, "ivan", 10, "C1", "n", tx1_again)
            .is_ok());
    }

    #[test]
    fn second_socket_kicks_first_and_removes_from_room() {
        let hub = Hub::new();
        let (tx_old, mut rx_old) = out_channel();
        let (tx_peer, mut rx_peer) = out_channel();

        hub.register_connection(1, tx_old.clone());
        hub.register_connection(2, tx_peer.clone());
        hub.join_room(1, "ivan", 10, "C1", "n", tx_old.clone()).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n", tx_peer).expect("join");
        // При входе юзера 2 старый сокет юзера 1 получил peer_joined.
        assert_eq!(drain(&mut rx_old).len(), 1);

        // Новый сокет того же пользователя.
        let (tx_new, _rx_new) = out_channel();
        hub.register_connection(1, tx_new);

        // Старый сокет получил Kick.
        assert_eq!(rx_old.try_recv().expect("kick"), OutMessage::Kick);
        // Комната получила peer_left от юзера 1.
        assert_eq!(
            rx_peer.try_recv().expect("peer_left"),
            OutMessage::Server(ServerMessage::PeerLeft { user_id: 1 })
        );
    }

    #[test]
    fn remove_connection_does_not_touch_new_socket() {
        let hub = Hub::new();
        let (tx_old, _rx_old) = out_channel();
        let (tx_new, _rx_new) = out_channel();

        let old_generation = hub.register_connection(1, tx_old.clone());
        hub.register_connection(1, tx_new);

        // Стартовая задача завершилась и пытается удалить соединение.
        hub.remove_connection(1, old_generation);
        // Новое соединение не тронуто: новый register не даёт Kick.
        let (tx_again, mut rx_again) = out_channel();
        hub.register_connection(1, tx_again.clone());
        assert!(rx_again.try_recv().is_err());
    }

    #[test]
    fn relay_audio_skips_sender() {
        let hub = Hub::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());
        hub.join_room(1, "ivan", 10, "C1", "n", tx1.clone()).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n", tx2.clone()).expect("join");
        // При входе юзера 2 юзер 1 получил peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        let frame = vec![1, 2, 3];
        hub.relay_audio(1, frame.clone());

        // Юзер 1 не получает эхо.
        assert!(rx1.try_recv().is_err());
        // Юзер 2 получает кадр.
        assert_eq!(rx2.try_recv().expect("frame"), OutMessage::Binary(frame));
    }

    #[test]
    fn relay_audio_drops_oversized_frame() {
        let hub = Hub::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());
        hub.join_room(1, "ivan", 10, "C1", "n", tx1).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n", tx2).expect("join");

        let huge = vec![0u8; protocol::audio::MAX_AUDIO_FRAME_BYTES + 1];
        hub.relay_audio(1, huge);
        assert!(rx2.try_recv().is_err());
    }

    #[test]
    fn set_muted_broadcasts_to_peers() {
        let hub = Hub::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        hub.register_connection(1, tx1.clone());
        hub.register_connection(2, tx2.clone());
        hub.join_room(1, "ivan", 10, "C1", "n", tx1).expect("join");
        hub.join_room(2, "anna", 10, "C1", "n", tx2).expect("join");

        hub.set_muted(1, true);
        assert_eq!(
            rx2.try_recv().expect("peer_muted"),
            OutMessage::Server(ServerMessage::PeerMuted {
                user_id: 1,
                muted: true
            })
        );
    }
}