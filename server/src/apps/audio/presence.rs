//! In-memory голосовое присутствие: кто в каком голосовом канале,
//! mute-статусы, ретрансляция аудиокадров.
//!
//! Онлайн-состояние живёт только здесь: SQLite хранит только
//! персистентные данные. Проверки членства и типа канала выполняет
//! хендлер перед [`VoicePresence::join`] (данные БД); присутствие
//! отвечает за лимит, атомарность перехода и рассылку. Управление
//! соединениями — отдельная задача ([crate::infrastructure::connections]),
//! поэтому присутствие не знает о сокетсах: позднее через сокет можно
//! получать чат без входа в голос.
//!
//! Все методы синхронные и короткие: блокировка не удерживается через await.

use std::collections::HashMap;
use std::sync::Mutex;

use protocol::{ServerMessage, VoiceMember};

use crate::apps::audio::models::PresenceError;
use crate::constants::MAX_VOICE_MEMBERS;
use crate::infrastructure::connections::{OutMessage, OutSender, SocketContext};

struct MemberConn {
    user_id: u64,
    username: String,
    muted: bool,
    /// Поколение сокета участника: кадры устаревшего сокета
    /// (вытеснение, переподключение) отбрасываются.
    generation: u64,
    tx: OutSender,
}

impl MemberConn {
    fn to_member(&self) -> VoiceMember {
        VoiceMember {
            user_id: self.user_id,
            username: self.username.clone(),
            muted: self.muted,
        }
    }
}

struct VoiceChannel {
    channel_id: u64,
    guild_id: u64,
    name: String,
    /// Порядок вставки: первый вошедший — первый.
    members: Vec<MemberConn>,
}

#[derive(Default)]
struct PresenceInner {
    channels: HashMap<u64, VoiceChannel>,
    user_channel: HashMap<u64, u64>,
}

/// Голосовое присутствие: каналы, участники, mute, ретрансляция кадров.
#[derive(Default)]
pub struct VoicePresence {
    inner: Mutex<PresenceInner>,
}

impl VoicePresence {
    pub fn new() -> Self {
        Self::default()
    }

    /// Войти в голосовой канал. Атомарно покидает текущий (если есть).
    ///
    /// Возвращает `VoiceChannelState` для вошедшего; остальным
    /// участникам канала уходит `VoicePeerJoined`. Ошибка
    /// [PresenceError::VoiceChannelFull] — лимит [MAX_VOICE_MEMBERS]:
    /// место в целевом канале проверяется ДО выхода из текущего, при
    /// отказе прежнее подключение сохраняется. Повторный вход в тот же
    /// канал идемпотентен (обновляет сокет после переподключения),
    /// лимит при этом не проверяется.
    pub fn join(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
        guild_id: u64,
        name: &str,
    ) -> Result<ServerMessage, PresenceError> {
        let mut inner = self.lock();

        if inner.user_channel.get(&ctx.user_id) == Some(&channel_id) {
            // Повторный вход идемпотентен: сокет обновлён (первое
            // подключение могло отвалиться), состояние возвращено.
            let channel = inner
                .channels
                .get_mut(&channel_id)
                .expect("участник в канале");
            if let Some(member) = channel
                .members
                .iter_mut()
                .find(|m| m.user_id == ctx.user_id)
            {
                member.generation = ctx.generation;
                member.tx = ctx.out_tx.clone();
            }
            return Ok(channel_state(channel));
        }

        // Место в целевом канале проверяется до выхода из текущего:
        // при отказе прежнее подключение сохраняется.
        if let Some(channel) = inner.channels.get(&channel_id) {
            if channel.members.len() >= MAX_VOICE_MEMBERS {
                return Err(PresenceError::VoiceChannelFull);
            }
        }

        // Атомарный выход из текущего канала (он другой: повторный
        // вход обработан выше).
        self.remove_member_locked(&mut inner, ctx.user_id);

        // Канал создаётся в памяти при первом входе; данные — из БД
        // (хендлер проверил членство и тип). Имя обновляется: канал
        // мог быть переименован после первого входа.
        let channel = inner
            .channels
            .entry(channel_id)
            .or_insert_with(|| VoiceChannel {
                channel_id,
                guild_id,
                name: name.to_string(),
                members: Vec::new(),
            });
        channel.guild_id = guild_id;
        channel.name = name.to_string();
        channel.members.push(MemberConn {
            user_id: ctx.user_id,
            username: ctx.username.clone(),
            muted: false,
            generation: ctx.generation,
            tx: ctx.out_tx.clone(),
        });
        inner.user_channel.insert(ctx.user_id, channel_id);

        let state = {
            let channel = inner.channels.get(&channel_id).expect("канал создан выше");
            channel_state(channel)
        };
        let joined = {
            let channel = inner.channels.get(&channel_id).expect("канал создан выше");
            ServerMessage::VoicePeerJoined {
                channel_id,
                member: channel.members.last().expect("just pushed").to_member(),
            }
        };
        self.broadcast_locked(&inner, channel_id, ctx.user_id, &joined);

        Ok(state)
    }

    /// Покинуть текущий канал, если пользователь в нём.
    /// Остальным участникам уходит `VoicePeerLeft`.
    pub fn leave(&self, user_id: u64) {
        let mut inner = self.lock();
        self.remove_member_locked(&mut inner, user_id);
    }

    /// Удалить пользователя из его канала при закрытии или вытеснении
    /// сокета. Остальным участникам уходит `VoicePeerLeft`.
    pub fn remove_user(&self, user_id: u64) {
        let mut inner = self.lock();
        self.remove_member_locked(&mut inner, user_id);
    }

    /// Обновить mute участника; остальным участникам канала уходит
    /// `VoicePeerMuted`.
    pub fn set_muted(&self, user_id: u64, muted: bool) {
        let mut inner = self.lock();
        let Some(&channel_id) = inner.user_channel.get(&user_id) else {
            return;
        };
        let Some(channel) = inner.channels.get_mut(&channel_id) else {
            return;
        };
        if let Some(member) = channel.members.iter_mut().find(|m| m.user_id == user_id) {
            member.muted = muted;
        }
        let msg = ServerMessage::VoicePeerMuted {
            channel_id,
            user_id,
            muted,
        };
        self.broadcast_locked(&inner, channel_id, user_id, &msg);
    }

    /// Переслать бинарный кадр всем в канале отправителя, кроме него.
    ///
    /// Сервер не декодирует звук. Слишком большой кадр и кадр
    /// устаревшего сокета (generation не совпадает с поколением
    /// участника) отбрасываются.
    pub fn relay_audio(&self, sender_user_id: u64, generation: u64, frame: Vec<u8>) {
        if frame.len() > protocol::audio::MAX_AUDIO_FRAME_BYTES {
            return;
        }
        let inner = self.lock();
        let Some(&channel_id) = inner.user_channel.get(&sender_user_id) else {
            return;
        };
        let Some(channel) = inner.channels.get(&channel_id) else {
            return;
        };
        // Кадр устаревшего сокета: участник уже на другом подключении.
        let Some(member) = channel.members.iter().find(|m| m.user_id == sender_user_id) else {
            return;
        };
        if member.generation != generation {
            return;
        }
        for member in &channel.members {
            if member.user_id == sender_user_id {
                continue;
            }
            // Ограниченная очередь сокета: устаревший аудиокадр
            // при переполнении отбрасывается (это VoIP-трафик).
            let _ = member.tx.try_send(OutMessage::Binary(frame.clone()));
        }
    }

    /// Удалить канал из присутствия вместе со всеми участниками —
    /// без рассылки: клиенту об удалении говорит `ChannelDeleted`,
    /// он чистит своё состояние голоса.
    pub fn remove_channel(&self, channel_id: u64) {
        let mut inner = self.lock();
        if let Some(channel) = inner.channels.remove(&channel_id) {
            for member in &channel.members {
                inner.user_channel.remove(&member.user_id);
            }
        }
    }

    /// Удалить пользователя из голоса, если его текущий канал
    /// принадлежит указанному сообществу (выход с сервера): остальным
    /// участникам канала уходит `VoicePeerLeft`.
    pub fn remove_user_from_guild(&self, guild_id: u64, user_id: u64) {
        let mut inner = self.lock();
        let Some(&channel_id) = inner.user_channel.get(&user_id) else {
            return;
        };
        let in_guild = inner
            .channels
            .get(&channel_id)
            .is_some_and(|channel| channel.guild_id == guild_id);
        if in_guild {
            self.remove_member_locked(&mut inner, user_id);
        }
    }

    /// Снять участника из его канала и разослать `VoicePeerLeft`
    /// остальным.
    fn remove_member_locked(&self, inner: &mut PresenceInner, user_id: u64) {
        let Some(channel_id) = inner.user_channel.remove(&user_id) else {
            return;
        };
        let became_empty = {
            let Some(channel) = inner.channels.get_mut(&channel_id) else {
                return;
            };
            channel.members.retain(|m| m.user_id != user_id);
            channel.members.is_empty()
        };
        let msg = ServerMessage::VoicePeerLeft {
            channel_id,
            user_id,
        };
        self.broadcast_locked(inner, channel_id, user_id, &msg);
        if became_empty {
            inner.channels.remove(&channel_id);
        }
    }

    /// Отправить сообщение всем в канале, кроме `except_user_id`.
    fn broadcast_locked(
        &self,
        inner: &PresenceInner,
        channel_id: u64,
        except_user_id: u64,
        msg: &ServerMessage,
    ) {
        let Some(channel) = inner.channels.get(&channel_id) else {
            return;
        };
        for member in &channel.members {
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

fn channel_state(channel: &VoiceChannel) -> ServerMessage {
    ServerMessage::VoiceChannelState {
        channel_id: channel.channel_id,
        guild_id: channel.guild_id,
        name: channel.name.clone(),
        members: channel.members.iter().map(MemberConn::to_member).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::connections::{out_channel, OutMessage};

    fn ctx(
        user_id: u64,
        username: &str,
        generation: u64,
    ) -> (SocketContext, tokio::sync::mpsc::Receiver<OutMessage>) {
        let (tx, rx) = out_channel();
        let ctx = SocketContext {
            user_id,
            username: username.into(),
            generation,
            session_token: None,
            out_tx: tx,
        };
        (ctx, rx)
    }

    fn member(user_id: u64, username: &str) -> VoiceMember {
        VoiceMember {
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
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        let state = presence.join(&ctx1, 10, 100, "Гостиная").expect("join");
        match &state {
            ServerMessage::VoiceChannelState {
                channel_id,
                guild_id,
                name,
                members,
            } => {
                assert_eq!(*channel_id, 10);
                assert_eq!(*guild_id, 100);
                assert_eq!(name, "Гостиная");
                assert_eq!(members, &[member(1, "ivan")]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Второй входит: получает своё состояние, первый — voice_peer_joined.
        let state2 = presence.join(&ctx2, 10, 100, "Гостиная").expect("join");
        match &state2 {
            ServerMessage::VoiceChannelState { members, .. } => {
                assert_eq!(members.len(), 2);
            }
            other => panic!("unexpected: {other:?}"),
        }
        // voice_peer_joined(2) уходит первому, не самому вошедшему.
        assert_eq!(
            rx1.try_recv().expect("voice_peer_joined"),
            OutMessage::Server(ServerMessage::VoicePeerJoined {
                channel_id: 10,
                member: member(2, "anna")
            })
        );
        assert!(
            rx2.try_recv().is_err(),
            "вошедший не получает voice_peer_joined"
        );
    }

    #[test]
    fn leave_broadcasts_peer_left_with_channel_id() {
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        // Юзер 1 при входе юзера 2 получил voice_peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        presence.leave(1);
        // voice_peer_left(1) уходит оставшемуся юзеру 2, не ушедшему.
        assert_eq!(
            rx2.try_recv().expect("voice_peer_left"),
            OutMessage::Server(ServerMessage::VoicePeerLeft {
                channel_id: 10,
                user_id: 1
            })
        );
        assert!(
            rx1.try_recv().is_err(),
            "ушедший не получает voice_peer_left"
        );
    }

    #[test]
    fn remove_user_broadcasts_peer_left() {
        // Вытеснение/обрыв: удаление пользователя из присутствия
        // видно остальным участникам канала.
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        assert_eq!(drain(&mut rx1).len(), 1);

        presence.remove_user(1);
        assert_eq!(
            rx2.try_recv().expect("voice_peer_left"),
            OutMessage::Server(ServerMessage::VoicePeerLeft {
                channel_id: 10,
                user_id: 1
            })
        );
        assert!(
            rx1.try_recv().is_err(),
            "удалённый не получает voice_peer_left"
        );
    }

    #[test]
    fn join_other_channel_atomically_leaves_current() {
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);
        let (ctx3, mut rx3) = ctx(3, "petr", 1);

        presence.join(&ctx1, 10, 100, "n1").expect("join");
        presence.join(&ctx2, 10, 100, "n1").expect("join");
        presence.join(&ctx3, 20, 100, "n2").expect("join");
        drain(&mut rx1);
        drain(&mut rx3);

        // Юзер 1 переходит из канала 10 в канал 20.
        presence.join(&ctx1, 20, 100, "n2").expect("join");
        // Из старого канала 10 voice_peer_left(1) получает юзер 2.
        assert_eq!(
            rx2.try_recv().expect("voice_peer_left"),
            OutMessage::Server(ServerMessage::VoicePeerLeft {
                channel_id: 10,
                user_id: 1
            })
        );
        // В новый канал 20 voice_peer_joined(1) получает юзер 3.
        assert_eq!(
            rx3.try_recv().expect("voice_peer_joined"),
            OutMessage::Server(ServerMessage::VoicePeerJoined {
                channel_id: 20,
                member: member(1, "ivan")
            })
        );
    }

    #[test]
    fn full_target_keeps_current_connection() {
        // Отказ девятого: место в целевом канале проверяется до выхода
        // из текущего, прежнее подключение сохраняется.
        let presence = VoicePresence::new();
        for user_id in 1u64..=MAX_VOICE_MEMBERS as u64 {
            let (c, _rx) = ctx(user_id, "u", 1);
            presence.join(&c, 10, 100, "n").expect("join");
        }
        // Канал 20: юзера 99 и напарник 98 (для проверки звука).
        let (ctx98, mut rx98) = ctx(98, "partner", 1);
        let (ctx99, _rx99) = ctx(99, "extra", 1);
        presence.join(&ctx98, 20, 100, "n2").expect("join");
        presence.join(&ctx99, 20, 100, "n2").expect("join");
        drain(&mut rx98);

        // Попытка войти в полный канал 10 отклонена.
        let (ctx99_again, _rx_again) = ctx(99, "extra", 2);
        assert_eq!(
            presence.join(&ctx99_again, 10, 100, "n"),
            Err(PresenceError::VoiceChannelFull)
        );
        // Прежнее подключение сохранено: кадр юзера 99 (текущее
        // поколение сокета — старое, вход отклонён и не сменил его)
        // доходит до напарника в канале 20.
        presence.relay_audio(99, 1, vec![5, 5, 5]);
        assert_eq!(
            rx98.try_recv().expect("frame"),
            OutMessage::Binary(vec![5, 5, 5])
        );
    }

    #[test]
    fn channel_full_at_limit() {
        let presence = VoicePresence::new();
        for user_id in 1u64..=(MAX_VOICE_MEMBERS as u64) {
            let (c, _rx) = ctx(user_id, "u", 1);
            presence.join(&c, 10, 100, "n").expect("join");
        }
        let (ctx_extra, _rx) = ctx(99, "extra", 1);
        assert_eq!(
            presence.join(&ctx_extra, 10, 100, "n"),
            Err(PresenceError::VoiceChannelFull)
        );
    }

    #[test]
    fn rejoin_own_full_channel_is_idempotent() {
        // Регрессия: проверка лимита раньше проверки уже-в-канале
        // давала бы VoiceChannelFull участнику полной комнаты.
        let presence = VoicePresence::new();
        for user_id in 1u64..=(MAX_VOICE_MEMBERS as u64) {
            let (c, _rx) = ctx(user_id, "u", 1);
            presence.join(&c, 10, 100, "n").expect("join");
        }
        // Существующий участник: повторный вход идемпотентен.
        let (ctx_member, _rx) = ctx(1, "u", 2);
        assert!(presence.join(&ctx_member, 10, 100, "n").is_ok());
        // Посторонний: канал полон.
        let (ctx_extra, _rx) = ctx(99, "extra", 1);
        assert_eq!(
            presence.join(&ctx_extra, 10, 100, "n"),
            Err(PresenceError::VoiceChannelFull)
        );
    }

    #[test]
    fn rejoin_updates_socket() {
        // Переподключение: новый сокет того же пользователя получает
        // рассылки канала (старый tx заменён).
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, _rx2) = ctx(2, "anna", 1);
        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        drain(&mut rx1);

        // Юзер 1 переподключается новым сокетом и заново входит.
        let (ctx1_new, mut rx1_new) = ctx(1, "ivan", 2);
        presence.join(&ctx1_new, 10, 100, "n").expect("rejoin");
        // Юзер 2 меняет mute: событие уходит НОВОМУ сокету юзера 1.
        presence.set_muted(2, true);
        assert_eq!(
            rx1_new.try_recv().expect("voice_peer_muted"),
            OutMessage::Server(ServerMessage::VoicePeerMuted {
                channel_id: 10,
                user_id: 2,
                muted: true
            })
        );
        // Старый сокет юзера 1 ничего не получает.
        assert!(rx1.try_recv().is_err());
    }

    #[test]
    fn relay_audio_skips_sender() {
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        // При входе юзера 2 юзер 1 получил voice_peer_joined — вычитываем.
        assert_eq!(drain(&mut rx1).len(), 1);

        let frame = vec![1, 2, 3];
        presence.relay_audio(1, 1, frame.clone());

        // Юзер 1 не получает эхо.
        assert!(rx1.try_recv().is_err());
        // Юзер 2 получает кадр.
        assert_eq!(rx2.try_recv().expect("frame"), OutMessage::Binary(frame));
    }

    #[test]
    fn relay_audio_drops_oversized_frame() {
        let presence = VoicePresence::new();
        let (ctx1, _rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");

        let huge = vec![0u8; protocol::audio::MAX_AUDIO_FRAME_BYTES + 1];
        presence.relay_audio(1, 1, huge);
        assert!(rx2.try_recv().is_err());
    }

    #[test]
    fn relay_audio_drops_stale_generation() {
        // Кадр устаревшего сокета (вытеснение/переподключение) не
        // ретранслируется: generation отправителя не совпадает.
        let presence = VoicePresence::new();
        let (ctx1, _rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");

        // Юзер 1 переподключён сокетом generation=2 и вошёл заново.
        let (ctx1_new, _rx) = ctx(1, "ivan", 2);
        presence.join(&ctx1_new, 10, 100, "n").expect("rejoin");

        // Кадр со СТАРОГО сокета (generation=1) отбрасывается.
        presence.relay_audio(1, 1, vec![9, 9, 9]);
        assert!(rx2.try_recv().is_err());
        // Кадр нового сокета проходит.
        presence.relay_audio(1, 2, vec![7, 7, 7]);
        assert_eq!(
            rx2.try_recv().expect("frame"),
            OutMessage::Binary(vec![7, 7, 7])
        );
    }

    #[test]
    fn set_muted_broadcasts_to_peers() {
        let presence = VoicePresence::new();
        let (ctx1, _rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");

        presence.set_muted(1, true);
        assert_eq!(
            rx2.try_recv().expect("voice_peer_muted"),
            OutMessage::Server(ServerMessage::VoicePeerMuted {
                channel_id: 10,
                user_id: 1,
                muted: true
            })
        );
    }

    #[test]
    fn remove_channel_clears_members_without_broadcast() {
        // Удаление канала: участники удалены из присутствия (кадры
        // не ретранслируются), рассылки нет — клиент чистит состояние
        // по channel_deleted.
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);

        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        drain(&mut rx1);
        drain(&mut rx2);

        presence.remove_channel(10);
        assert!(rx1.try_recv().is_err());
        assert!(rx2.try_recv().is_err());
        // Кадры удалённого канала не доставляются.
        presence.relay_audio(1, 1, vec![1, 2, 3]);
        assert!(rx2.try_recv().is_err());
        // Повторный вход в тот же id создаёт канал заново: состояние
        // получает вошедший, остальные каналы не шлют.
        let (ctx3, mut rx3) = ctx(3, "petr", 1);
        let state = presence.join(&ctx3, 10, 100, "n").expect("join");
        assert_eq!(
            state,
            ServerMessage::VoiceChannelState {
                channel_id: 10,
                guild_id: 100,
                name: "n".into(),
                members: vec![member(3, "petr")],
            }
        );
        assert!(rx1.try_recv().is_err());
        assert!(rx3.try_recv().is_err());
    }

    #[test]
    fn remove_user_from_guild_only_same_guild() {
        let presence = VoicePresence::new();
        let (ctx1, mut rx1) = ctx(1, "ivan", 1);
        let (ctx2, mut rx2) = ctx(2, "anna", 1);
        let (ctx3, mut rx3) = ctx(3, "petr", 1);

        // Юзер 1 — в канале сообщества 100, юзер 2 там же.
        presence.join(&ctx1, 10, 100, "n").expect("join");
        presence.join(&ctx2, 10, 100, "n").expect("join");
        // Юзер 3 — в канале другого сообщества.
        presence.join(&ctx3, 20, 200, "n2").expect("join");
        drain(&mut rx1);
        drain(&mut rx2);
        drain(&mut rx3);

        // Выход из сообщества 200 не трогает юзера 1.
        presence.remove_user_from_guild(200, 1);
        assert!(rx1.try_recv().is_err());
        // Выход из сообщества 100 выкидывает юзера 1 из канала 10.
        presence.remove_user_from_guild(100, 1);
        assert_eq!(
            rx2.try_recv().expect("voice_peer_left"),
            OutMessage::Server(ServerMessage::VoicePeerLeft {
                channel_id: 10,
                user_id: 1
            })
        );
    }
}
