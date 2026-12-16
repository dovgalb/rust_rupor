//! Сценарии комнат серверов-сообществ (`channels`): список, создание,
//! переименование, удаление. Права проверяются здесь: действующий
//! пользователь берётся из сессии вызывающим кодом (транспорт),
//! сервис проверяет членство и владение. Сообщество для операций
//! по `channel_id` вычисляется по записи комнаты в БД.

use protocol::ChannelType;

use crate::apps::channels::models::{ChannelError, ChannelRecord};
use crate::apps::channels::repositories::ChannelRepository;
use crate::apps::guilds::models::GuildRecord;
use crate::apps::guilds::repositories::{GuildRepository, MembershipRepository};
use crate::infrastructure::db::{is_unique_violation, Db};

pub struct ChannelsService {
    db: Db,
    guilds: GuildRepository,
    memberships: MembershipRepository,
    channels: ChannelRepository,
}

impl ChannelsService {
    pub fn new(
        db: Db,
        guilds: GuildRepository,
        memberships: MembershipRepository,
        channels: ChannelRepository,
    ) -> Self {
        Self {
            db,
            guilds,
            memberships,
            channels,
        }
    }

    /// Список комнат сервера: только участники сообщества.
    pub async fn list(
        &self,
        user_id: u64,
        guild_id: u64,
    ) -> Result<Vec<ChannelRecord>, ChannelError> {
        self.ensure_member(user_id, guild_id).await?;
        self.channels
            .list_for_guild(self.db.pool(), guild_id)
            .await
            .map_err(ChannelError::Storage)
    }

    /// Создать комнату: только владелец. Имя проходит валидацию и
    /// нормализуется (trim); дубликат в пределах сервера отклоняет
    /// UNIQUE-индекс БД. Тип неизменен после создания.
    pub async fn create(
        &self,
        user_id: u64,
        guild_id: u64,
        name: &str,
        channel_type: ChannelType,
    ) -> Result<ChannelRecord, ChannelError> {
        protocol::validate_channel_name(name).map_err(|_| ChannelError::InvalidChannelName)?;
        self.ensure_owner(user_id, guild_id).await?;
        match self
            .channels
            .insert(self.db.pool(), guild_id, name.trim(), channel_type)
            .await
        {
            Ok(channel) => Ok(channel),
            // Гонка двух owners: UNIQUE-индекс отклонил дубликат имени.
            Err(error) if is_unique_violation(&error) => Err(ChannelError::ChannelNameTaken),
            Err(error) => Err(ChannelError::Storage(error)),
        }
    }

    /// Переименовать комнату: только владелец. Возвращает
    /// `(guild_id, имя)` для рассылки события. Тип не меняется.
    pub async fn rename(
        &self,
        user_id: u64,
        channel_id: u64,
        name: &str,
    ) -> Result<(u64, String), ChannelError> {
        protocol::validate_channel_name(name).map_err(|_| ChannelError::InvalidChannelName)?;
        let channel = self.find_channel(channel_id).await?;
        self.ensure_owner(user_id, channel.guild_id).await?;

        let name = name.trim();
        match self
            .channels
            .update_name(self.db.pool(), channel_id, name)
            .await
        {
            Ok(0) => {
                // Комната исчезла между проверкой и записью.
                Err(ChannelError::ChannelNotFound)
            }
            Ok(_) => Ok((channel.guild_id, name.to_string())),
            Err(error) if is_unique_violation(&error) => Err(ChannelError::ChannelNameTaken),
            Err(error) => Err(ChannelError::Storage(error)),
        }
    }

    /// Удалить комнату: только владелец. Возвращает `guild_id`
    /// для рассылки события; клиент обновляет выбор, если комната
    /// была открыта.
    pub async fn delete(&self, user_id: u64, channel_id: u64) -> Result<u64, ChannelError> {
        let channel = self.find_channel(channel_id).await?;
        self.ensure_owner(user_id, channel.guild_id).await?;
        match self.channels.delete(self.db.pool(), channel_id).await {
            Ok(0) => Err(ChannelError::ChannelNotFound),
            Ok(_) => Ok(channel.guild_id),
            Err(error) => Err(ChannelError::Storage(error)),
        }
    }

    /// Идентификаторы участников сообщества: нужен хендлеру для
    /// рассылок (события уходят только участникам сообщества).
    pub async fn member_user_ids(&self, guild_id: u64) -> Result<Vec<u64>, ChannelError> {
        let members = self
            .memberships
            .list_members(self.db.pool(), guild_id)
            .await
            .map_err(ChannelError::Storage)?;
        Ok(members.into_iter().map(|m| m.user_id).collect())
    }

    /// Комната по идентификатору; `None` трактуем как [ChannelError::ChannelNotFound]
    /// (наличие чужой комнаты не раскрывается).
    async fn find_channel(&self, channel_id: u64) -> Result<ChannelRecord, ChannelError> {
        self.channels
            .find_by_id(self.db.pool(), channel_id)
            .await
            .map_err(ChannelError::Storage)?
            .ok_or(ChannelError::ChannelNotFound)
    }

    /// Пользователь — участник сообщества; иначе [ChannelError::GuildNotFound]
    /// (наличие чужого сообщества не раскрывается).
    async fn ensure_member(
        &self,
        user_id: u64,
        guild_id: u64,
    ) -> Result<GuildRecord, ChannelError> {
        self.guilds
            .find_for_member(self.db.pool(), guild_id, user_id)
            .await
            .map_err(ChannelError::Storage)?
            .ok_or(ChannelError::GuildNotFound)
    }

    /// Пользователь — владелец сообщества.
    async fn ensure_owner(&self, user_id: u64, guild_id: u64) -> Result<GuildRecord, ChannelError> {
        let guild = self.ensure_member(user_id, guild_id).await?;
        if guild.owner_id != user_id {
            return Err(ChannelError::NotGuildOwner);
        }
        Ok(guild)
    }
}
