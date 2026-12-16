//! Unit of Work сценариев сообществ.
//!
//! Создание сообщества, членство владельца и стартовая пара комнат
//! (`channels`) — одна транзакция: при ошибке откатывается вся
//! операция, сообщество не остаётся в БД без владельца и комнат.
//! Вступление по приглашению (чтение кода + проверка членства +
//! запись) тоже одна транзакция: решение принимается по
//! согласованному снимку данных. События рассылаются после commit —
//! это задача хендлера.

use crate::apps::channels::models::DEFAULT_CHANNELS;
use crate::apps::channels::repositories::ChannelRepository;
use crate::apps::guilds::code::invite_code_hash;
use crate::apps::guilds::models::{GuildError, GuildRecord, JoinOutcome};
use crate::apps::guilds::repositories::{GuildRepository, InviteRepository, MembershipRepository};
use crate::infrastructure::db::Db;

#[derive(Clone)]
pub struct GuildUnitOfWork {
    db: Db,
    guilds: GuildRepository,
    memberships: MembershipRepository,
    invites: InviteRepository,
    channels: ChannelRepository,
}

impl GuildUnitOfWork {
    pub fn new(
        db: Db,
        guilds: GuildRepository,
        memberships: MembershipRepository,
        invites: InviteRepository,
        channels: ChannelRepository,
    ) -> Self {
        Self {
            db,
            guilds,
            memberships,
            invites,
            channels,
        }
    }

    /// Создать сообщество, членство владельца и стартовую пару комнат
    /// («общий» и «Гостиную», [DEFAULT_CHANNELS]) одной транзакцией.
    /// Ошибка любой из записей откатывает все: сообщество не остаётся
    /// в БД без владельца и без комнат.
    ///
    /// `BEGIN IMMEDIATE`: lock записи берётся в начале транзакции,
    /// поэтому конкурентные записи выстраиваются в очередь (busy
    /// handler), а не получают мгновенный `SQLITE_BUSY` при попытке
    /// перевести чтение в запись (особенность WAL-режима).
    pub async fn create(
        &self,
        owner_id: u64,
        name: &str,
        now_secs: i64,
    ) -> Result<GuildRecord, GuildError> {
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| GuildError::Storage(e.into()))?;

        let guild = self
            .guilds
            .insert(&mut *tx, name, owner_id)
            .await
            .map_err(GuildError::Storage)?;

        self.memberships
            .insert(&mut *tx, guild.id, owner_id, now_secs)
            .await
            .map_err(GuildError::Storage)?;

        // Стартовая пара комнат: позиции заданы явно (0 и 1), порядок
        // детерминирован. Ошибка второй вставки откатывает сообщество.
        for (channel_name, channel_type, position) in DEFAULT_CHANNELS {
            self.channels
                .insert_at(&mut *tx, guild.id, channel_name, channel_type, position)
                .await
                .map_err(GuildError::Storage)?;
        }

        tx.commit()
            .await
            .map_err(|e| GuildError::Storage(e.into()))?;
        Ok(guild)
    }

    /// Вступить по коду приглашения одной транзакцией: код читается
    /// и членство пишется согласованно. Повторное вступление
    /// действующего участника идемпотентно: дубликат не создаётся,
    /// `was_new = false`. Истёкший код — [GuildError::InviteExpired],
    /// неизвестный или отозванный — [GuildError::InviteNotFound].
    ///
    /// `BEGIN IMMEDIATE`: конкурентные вступления по одному коду
    /// выстраиваются в очередь за lock'ом записи, снимок данных
    /// согласован (см. комментарий в [GuildUnitOfWork::create]).
    pub async fn join_by_invite(
        &self,
        user_id: u64,
        code: &str,
        now_secs: i64,
    ) -> Result<JoinOutcome, GuildError> {
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| GuildError::Storage(e.into()))?;

        let code_hash = invite_code_hash(code);

        // Действующий код: код знал только владелец и передатчик,
        // поэтому различие «истёк/отозван» клиенту раскрывать можно.
        let invite = self
            .invites
            .find_active_by_code_hash(&mut *tx, &code_hash, now_secs)
            .await
            .map_err(GuildError::Storage)?;
        let Some(invite) = invite else {
            return Err(self
                .classify_missing_invite(&mut tx, &code_hash, now_secs)
                .await);
        };

        let guild_id = invite.guild_id;

        // Повторное вступление участника: дубликат не создаётся.
        if self
            .memberships
            .contains(&mut *tx, guild_id, user_id)
            .await
            .map_err(GuildError::Storage)?
        {
            let guild = self
                .guilds
                .find_by_id(&mut *tx, guild_id)
                .await
                .map_err(GuildError::Storage)?
                .ok_or(GuildError::GuildNotFound)?;
            tx.rollback()
                .await
                .map_err(|e| GuildError::Storage(e.into()))?;
            return Ok(JoinOutcome {
                guild,
                was_new: false,
            });
        }

        self.memberships
            .insert(&mut *tx, guild_id, user_id, now_secs)
            .await
            .map_err(GuildError::Storage)?;

        let guild = self
            .guilds
            .find_by_id(&mut *tx, guild_id)
            .await
            .map_err(GuildError::Storage)?
            .ok_or(GuildError::GuildNotFound)?;

        tx.commit()
            .await
            .map_err(|e| GuildError::Storage(e.into()))?;
        Ok(JoinOutcome {
            guild,
            was_new: true,
        })
    }

    /// Почему кода нет: истёкший (`expires_at <= now`) или удалённый
    /// (отозванный). Действующий код отсеян выше, поэтому наличие
    /// строки без срока означает истечение.
    async fn classify_missing_invite(
        &self,
        tx: &mut sqlx::sqlite::SqliteTransaction<'_>,
        code_hash: &str,
        now_secs: i64,
    ) -> GuildError {
        // `tx` — уже ссылка, поэтому двойной deref даёт &mut соединения.
        match self
            .invites
            .is_expired_by_code_hash(&mut **tx, code_hash, now_secs)
            .await
        {
            Ok(true) => GuildError::InviteExpired,
            // Ошибка БД трактуем как «не найден»: отказ безопасен,
            // вступление не состоялось.
            Ok(false) => GuildError::InviteNotFound,
            Err(error) => {
                tracing::error!("classify invite: {error}");
                GuildError::InviteNotFound
            }
        }
    }
}
