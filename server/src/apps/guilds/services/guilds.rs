//! Сценарии сообществ: создание, список, участники, переименование,
//! выход, вступление по приглашению, приглашения (создание, список,
//! отзыв). Права проверяются здесь для каждой операции: действующий
//! пользователь берётся из сессии вызывающим кодом (транспорт),
//! сервис проверяет членство и владение.

use std::sync::Arc;

use crate::apps::guilds::code::{generate_invite_code, invite_code_hash};
use crate::apps::guilds::models::{
    GuildError, GuildMemberRecord, GuildRecord, InviteRecord, JoinOutcome,
};
use crate::apps::guilds::repositories::{GuildRepository, InviteRepository, MembershipRepository};
use crate::apps::guilds::uow::GuildUnitOfWork;
use crate::constants::{DEFAULT_INVITE_TTL, INVITE_CODE_MAX_ATTEMPTS};
use crate::infrastructure::clock::Clock;
use crate::infrastructure::db::{is_unique_violation, Db};

pub struct GuildService {
    db: Db,
    guilds: GuildRepository,
    memberships: MembershipRepository,
    invites: InviteRepository,
    uow: GuildUnitOfWork,
    clock: Arc<dyn Clock>,
}

impl GuildService {
    pub fn new(
        db: Db,
        guilds: GuildRepository,
        memberships: MembershipRepository,
        invites: InviteRepository,
        uow: GuildUnitOfWork,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            db,
            guilds,
            memberships,
            invites,
            uow,
            clock,
        }
    }

    /// Список своих серверов: сообщества, где пользователь состоит.
    pub async fn list_my_guilds(&self, user_id: u64) -> Result<Vec<GuildRecord>, GuildError> {
        self.guilds
            .list_for_user(self.db.pool(), user_id)
            .await
            .map_err(GuildError::Storage)
    }

    /// Создать сервер: валидация имени, сообщество и членство
    /// владельца — одна транзакция (Unit of Work).
    pub async fn create(&self, owner_id: u64, name: &str) -> Result<GuildRecord, GuildError> {
        protocol::validate_guild_name(name).map_err(|_| GuildError::InvalidGuildName)?;
        self.uow
            .create(owner_id, name.trim(), self.clock.now_secs())
            .await
    }

    /// Участники сервера: только для участников сообщества.
    pub async fn members(
        &self,
        user_id: u64,
        guild_id: u64,
    ) -> Result<Vec<GuildMemberRecord>, GuildError> {
        self.ensure_member(user_id, guild_id).await?;
        self.memberships
            .list_members(self.db.pool(), guild_id)
            .await
            .map_err(GuildError::Storage)
    }

    /// Идентификаторы участников: нужен хендлеру для рассылок
    /// (события уходят только участникам сообщества).
    pub async fn member_user_ids(&self, guild_id: u64) -> Result<Vec<u64>, GuildError> {
        let members = self
            .memberships
            .list_members(self.db.pool(), guild_id)
            .await
            .map_err(GuildError::Storage)?;
        Ok(members.into_iter().map(|m| m.user_id).collect())
    }

    /// Переименовать сервер: только владелец.
    pub async fn rename(
        &self,
        user_id: u64,
        guild_id: u64,
        name: &str,
    ) -> Result<GuildRecord, GuildError> {
        protocol::validate_guild_name(name).map_err(|_| GuildError::InvalidGuildName)?;
        let guild = self.ensure_owner(user_id, guild_id).await?;
        let updated = self
            .guilds
            .update_name(self.db.pool(), guild_id, name.trim())
            .await
            .map_err(GuildError::Storage)?;
        if updated == 0 {
            // Сообщество исчезло между проверкой и записью.
            return Err(GuildError::GuildNotFound);
        }
        Ok(GuildRecord {
            name: name.trim().to_string(),
            ..guild
        })
    }

    /// Покинуть сервер: только участник, не владелец. Владелец
    /// покинуть свой сервер не может (передача владения и удаление
    /// вне рамок этапа).
    pub async fn leave(&self, user_id: u64, guild_id: u64) -> Result<(), GuildError> {
        let guild = self.ensure_member(user_id, guild_id).await?;
        if guild.owner_id == user_id {
            return Err(GuildError::OwnerCannotLeave);
        }
        self.memberships
            .delete(self.db.pool(), guild_id, user_id)
            .await
            .map_err(GuildError::Storage)?;
        Ok(())
    }

    /// Вступить по коду приглашения. Код нормализуется
    /// (trim + верхний регистр, как коды комнат). Повторное вступление
    /// действующего участника идемпотентно.
    pub async fn join(&self, user_id: u64, code: &str) -> Result<JoinOutcome, GuildError> {
        let code = code.trim().to_ascii_uppercase();
        self.uow
            .join_by_invite(user_id, &code, self.clock.now_secs())
            .await
    }

    /// Создать приглашение: только владелец. Полный код возвращается
    /// вызывающему коду один раз; в БД пишется только хэш. Коллизия
    /// хэша практически невозможна, но обрабатывается повтором.
    pub async fn create_invite(
        &self,
        owner_id: u64,
        guild_id: u64,
    ) -> Result<(InviteRecord, String), GuildError> {
        self.ensure_owner(owner_id, guild_id).await?;
        let expires_at = self.clock.now_secs() + DEFAULT_INVITE_TTL.as_secs() as i64;

        for _ in 0..INVITE_CODE_MAX_ATTEMPTS {
            let code = generate_invite_code();
            let code_hash = invite_code_hash(&code);
            match self
                .invites
                .insert(self.db.pool(), guild_id, &code_hash, expires_at)
                .await
            {
                Ok(invite) => return Ok((invite, code)),
                // Гонка двух владельцев/попыток: UNIQUE-индекс отклонил
                // дубликат хэша — генерируем новый код.
                Err(error) if is_unique_violation(&error) => continue,
                Err(error) => return Err(GuildError::Storage(error)),
            }
        }
        // Коллизии кодов длины 10 и алфавита 32 символа практически
        // невозможны; здесь это баг генератора, а не состояние БД.
        panic!("failed to generate unique invite code")
    }

    /// Действующие приглашения сервера: только владелец.
    /// Коды не возвращаются (в БД только хэши).
    pub async fn list_invites(
        &self,
        owner_id: u64,
        guild_id: u64,
    ) -> Result<Vec<InviteRecord>, GuildError> {
        self.ensure_owner(owner_id, guild_id).await?;
        self.invites
            .list_active(self.db.pool(), guild_id, self.clock.now_secs())
            .await
            .map_err(GuildError::Storage)
    }

    /// Отозвать приглашение: только владелец. Уже вступившие
    /// участники остаются в сообществе (членства не трогаются).
    pub async fn revoke_invite(&self, owner_id: u64, invite_id: u64) -> Result<(), GuildError> {
        let invite = self
            .invites
            .find_by_id(self.db.pool(), invite_id)
            .await
            .map_err(GuildError::Storage)?
            .ok_or(GuildError::InviteNotFound)?;
        self.ensure_owner(owner_id, invite.guild_id).await?;
        self.invites
            .delete(self.db.pool(), invite_id)
            .await
            .map_err(GuildError::Storage)?;
        Ok(())
    }

    /// Пользователь — участник сообщества; иначе [GuildError::GuildNotFound]
    /// (наличие чужого сообщества не раскрывается).
    async fn ensure_member(&self, user_id: u64, guild_id: u64) -> Result<GuildRecord, GuildError> {
        self.guilds
            .find_for_member(self.db.pool(), guild_id, user_id)
            .await
            .map_err(GuildError::Storage)?
            .ok_or(GuildError::GuildNotFound)
    }

    /// Пользователь — владелец сообщества.
    async fn ensure_owner(&self, user_id: u64, guild_id: u64) -> Result<GuildRecord, GuildError> {
        let guild = self.ensure_member(user_id, guild_id).await?;
        if guild.owner_id != user_id {
            return Err(GuildError::NotGuildOwner);
        }
        Ok(guild)
    }
}
