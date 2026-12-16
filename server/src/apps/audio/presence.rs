//! In-memory голосовое присутствие: кто в какой комнате, mute-статусы,
//! ретрансляция аудиокадров.
//!
//! Онлайн-состояние живёт только здесь: SQLite хранит только
//! персистентные данные. Управление соединениями — отдельная задача
//! ([crate::infrastructure::connections]), поэтому присутствие не знает
//! о сокетах: позднее через сокет можно получать чат без входа в голос.
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::sync::Mutex;

use protocol::{RoomInfo, RoomMember, ServerMessage};

use crate::apps::audio::models::PresenceError;
use crate::constants::MAX_ROOM_MEMBERS;
use crate::infrastructure::connections::OutSender;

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

#[derive(Default)]
struct PresenceInner {
    rooms: HashMap<u64, Room>,
    user_room: HashMap<u64, u64>,
}

/// Голосовое присутствие: комнаты, участники, mute, ретрансляция кадров.
#[derive(Default)]
pub struct VoicePresence {
    inner: Mutex<PresenceInner>,
}

impl VoicePresence {
    pub fn new() -> Self {
        Self::default()
    }

    /// Войти в комнату. Атомарно покидает текущую (если она есть).
    ///
    /// Возвращает `RoomState` для вошедшего; остальным участникам уходит
    /// `peer_joined`. Ошибка [PresenceError::RoomFull] — лимит
    /// [MAX_ROOM_MEMBERS]; при ошибке текущая комната НЕ покидается.
    /// Повторный вход в ту же комнату идемпотентен, даже если комната полна.
    pub fn join(
        &self,
        user_id: u64,
        username: &str,
        room_id: u64,
        code: &str,
        name: &str,
        tx: OutSender,
    ) -> Result<ServerMessage, PresenceError> {
        let mut inner = self.lock();

        let already_in = inner.user_room.get(&user_id) == Some(&room_id);
        if already_in {
            // Повторный вход в ту же комнату идемпотентен: возвращаем
            // текущее состояние, лимит при этом не проверяется.
            let room = inner.rooms.get(&room_id).expect("участник в комнате");
            return Ok(ServerMessage::RoomState {
                room: RoomInfo {
                    code: room.code.clone(),
                    name: room.name.clone(),
                },
                members: room.members.iter().map(MemberConn::to_member).collect(),
            });
        }

        if let Some(room) = inner.rooms.get(&room_id) {
            if room.members.len() >= MAX_ROOM_MEMBERS {
                return Err(PresenceError::RoomFull);
            }
        }
        // Комната создаётся в памяти при первом входе; данные — из БД.
        inner.rooms.entry(room_id).or_insert_with(|| Room {
            code: code.to_string(),
            name: name.to_string(),
            members: Vec::new(),
        });

        // Атомарный выход из текущей комнаты (она другая: already_in выше).
        self.remove_member_locked(&mut inner, user_id);

        {
            let room = inner.rooms.get_mut(&room_id).expect("комната создана выше");
            room.members.push(MemberConn {
                user_id,
                username: username.to_string(),
                muted: false,
                tx: tx.clone(),
            });
        }
        inner.user_room.insert(user_id, room_id);

        let state = {
            let room = inner.rooms.get(&room_id).expect("комната создана выше");
            ServerMessage::RoomState {
                room: RoomInfo {
                    code: room.code.clone(),
                    name: room.name.clone(),
                },
                members: room.members.iter().map(MemberConn::to_member).collect(),
            }
        };
        let joined = {
            let room = inner.rooms.get(&room_id).expect("комната создана выше");
            ServerMessage::PeerJoined {
                member: room.members.last().expect("just pushed").to_member(),
            }
        };
        self.broadcast_locked(&inner, room_id, user_id, &joined);

        Ok(state)
    }

    /// Покинуть текущую комнату, если пользователь в ней.
    /// Остальным уходит `peer_left`.
    pub fn leave(&self, user_id: u64) {
        let mut inner = self.lock();
        self.remove_member_locked(&mut inner, user_id);
    }

    /// Удалить пользователя из его комнаты при закрытии или вытеснении
    /// сокета. Остальным уходит `peer_left`.
    pub fn remove_user(&self, user_id: u64) {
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
            // Ограниченная очередь сокета: устаревший аудиокадр
            // при переполнении отбрасывается (это VoIP-трафик).
            let _ = member
                .tx
                .try_send(crate::infrastructure::connections::OutMessage::Binary(
                    frame.clone(),
                ));
        }
    }

    /// Снять участника из его комнаты и разослать `peer_left` остальным.
    fn remove_member_locked(&self, inner: &mut PresenceInner, user_id: u64) {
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
    fn broadcast_locked(
        &self,
        inner: &PresenceInner,
        room_id: u64,
        except_user_id: u64,
        msg: &ServerMessage,
    ) {
        let Some(room) = inner.rooms.get(&room_id) else {
            return;
        };
        for member in &room.members {
            if member.user_id == except_user_id {
                continue;
            }
            // Ограниченная очередь сокета: при переполнении событие
            // отбрасывается, состояние восстановится переподключением.
            let _ = member
                .tx
                .try_send(crate::infrastructure::connections::OutMessage::Server(
                    msg.clone(),
                ));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PresenceInner> {
        // Блокировка короткая и без await; паника при отравлении — баг
        // программиста, а не штатная ситуация.
        self.inner.lock().expect("presence mutex poisoned")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::connections::{out_channel, OutMessage};

    fn member(user_id: u64, username: &str) -> RoomMember {
        RoomMember {
            user_id,
            username: username.into(),
            muted: false,
        }
    }

    /// Вычитать все сообщения из приёмника (в порядке доставки).
    fn drain(rx: &mut tokio::sync::mpsc::Receiver<OutMessage>) -> Vec<OutMessage> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
        out
    }

    #[test]
    fn join_returns_state_and_notifies_peers() {
        let presence = VoicePresence::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        let state = presence
            .join(1, "ivan", 10, "ABC123", "lobby", tx1)
            .expect("join");
        match &state {
            ServerMessage::RoomState { room, members } => {
                assert_eq!(room.code, "ABC123");
                assert_eq!(members, &[member(1, "ivan")]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Второй входит: получает своё состояние, первый — peer_joined.
        let state2 = presence
            .join(2, "anna", 10, "ABC123", "lobby", tx2)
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
        let presence = VoicePresence::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        presence
            .join(1, "ivan", 10, "C1", "n", tx1.clone())
            .expect("join");
        presence
            .join(2, "anna", 10, "C1", "n", tx2.clone())
            .expect("join");
        // Юзер 1 при входе юзера 2 получил peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        presence.leave(1);
        // peer_left(1) уходит оставшемуся юзеру 2, не ушедшему.
        assert_eq!(
            rx2.try_recv().expect("peer_left"),
            OutMessage::Server(ServerMessage::PeerLeft { user_id: 1 })
        );
        assert!(rx1.try_recv().is_err(), "ушедший не получает peer_left");
    }

    #[test]
    fn remove_user_broadcasts_peer_left() {
        // Смысл старого hub-теста про вытеснение: удаление пользователя
        // из присутствия видно остальным участникам комнаты.
        let presence = VoicePresence::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        presence
            .join(1, "ivan", 10, "C1", "n", tx1.clone())
            .expect("join");
        presence
            .join(2, "anna", 10, "C1", "n", tx2.clone())
            .expect("join");
        assert_eq!(drain(&mut rx1).len(), 1);

        presence.remove_user(1);
        assert_eq!(
            rx2.try_recv().expect("peer_left"),
            OutMessage::Server(ServerMessage::PeerLeft { user_id: 1 })
        );
        assert!(rx1.try_recv().is_err(), "удалённый не получает peer_left");
    }

    #[test]
    fn join_other_room_atomically_leaves_current() {
        let presence = VoicePresence::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();
        let (tx3, mut rx3) = out_channel();

        presence
            .join(1, "ivan", 10, "C1", "n1", tx1.clone())
            .expect("join");
        presence
            .join(2, "anna", 10, "C1", "n1", tx2.clone())
            .expect("join");
        presence
            .join(3, "petr", 20, "C2", "n2", tx3.clone())
            .expect("join");

        // Юзер 1 переходит из комнаты 10 в комнату 20.
        presence.join(1, "ivan", 20, "C2", "n2", tx1).expect("join");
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
        let presence = VoicePresence::new();
        let mut receivers = Vec::new();
        for user_id in 1u64..=(MAX_ROOM_MEMBERS as u64) {
            let (tx, rx) = out_channel();
            presence
                .join(user_id, "u", 10, "C1", "n", tx)
                .expect("join");
            receivers.push(rx);
        }
        let (tx_extra, _rx) = out_channel();
        assert_eq!(
            presence.join(99, "extra", 10, "C1", "n", tx_extra),
            Err(PresenceError::RoomFull)
        );
        // При RoomFull текущая комната не покидается: юзер 1 остаётся
        // участником — его кадр доходит до юзера 2.
        // Вычитываем peer_joined, накопившиеся при входе гостей.
        drain(&mut receivers[1]);
        presence.relay_audio(1, vec![7, 7, 7]);
        assert_eq!(
            receivers[1].try_recv().expect("frame"),
            OutMessage::Binary(vec![7, 7, 7])
        );
    }

    #[test]
    fn rejoin_own_full_room_is_idempotent() {
        // Регрессия:เดิม проверка лимита шла раньше проверки уже-в-комнате,
        // и участник полной комнаты получал RoomFull при повторном входе.
        let presence = VoicePresence::new();
        for user_id in 1u64..=MAX_ROOM_MEMBERS as u64 {
            let (tx, _rx) = out_channel();
            presence
                .join(user_id, "u", 10, "C1", "n", tx)
                .expect("join");
        }
        // Существующий участник: повторный вход идемпотентен.
        let (tx_member, _rx) = out_channel();
        assert!(presence.join(1, "u", 10, "C1", "n", tx_member).is_ok());
        // Посторонний: комната полна.
        let (tx_extra, _rx) = out_channel();
        assert_eq!(
            presence.join(99, "extra", 10, "C1", "n", tx_extra),
            Err(PresenceError::RoomFull)
        );
    }

    #[test]
    fn relay_audio_skips_sender() {
        let presence = VoicePresence::new();
        let (tx1, mut rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        presence
            .join(1, "ivan", 10, "C1", "n", tx1.clone())
            .expect("join");
        presence
            .join(2, "anna", 10, "C1", "n", tx2.clone())
            .expect("join");
        // При входе юзера 2 юзер 1 получил peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        let frame = vec![1, 2, 3];
        presence.relay_audio(1, frame.clone());

        // Юзер 1 не получает эхо.
        assert!(rx1.try_recv().is_err());
        // Юзер 2 получает кадр.
        assert_eq!(rx2.try_recv().expect("frame"), OutMessage::Binary(frame));
    }

    #[test]
    fn relay_audio_drops_oversized_frame() {
        let presence = VoicePresence::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        presence.join(1, "ivan", 10, "C1", "n", tx1).expect("join");
        presence.join(2, "anna", 10, "C1", "n", tx2).expect("join");

        let huge = vec![0u8; protocol::audio::MAX_AUDIO_FRAME_BYTES + 1];
        presence.relay_audio(1, huge);
        assert!(rx2.try_recv().is_err());
    }

    #[test]
    fn set_muted_broadcasts_to_peers() {
        let presence = VoicePresence::new();
        let (tx1, _rx1) = out_channel();
        let (tx2, mut rx2) = out_channel();

        presence.join(1, "ivan", 10, "C1", "n", tx1).expect("join");
        presence.join(2, "anna", 10, "C1", "n", tx2).expect("join");

        presence.set_muted(1, true);
        assert_eq!(
            rx2.try_recv().expect("peer_muted"),
            OutMessage::Server(ServerMessage::PeerMuted {
                user_id: 1,
                muted: true
            })
        );
    }
}
