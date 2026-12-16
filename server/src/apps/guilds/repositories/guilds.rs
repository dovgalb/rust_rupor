//! Запросы к таблицам сообществ: `guilds`, `guild_memberships`,
//! `guild_invites`. Три репозитория одной предметной области живут
//! в одном файле: таблицы принадлежат одному агрегату.

use sqlx::sqlite::Sqlite;
use sqlx::Executor;

use crate::apps::guilds::models::{GuildMemberRecord, GuildRecord, InviteRecord};
use crate::infrastructure::db::DbError;

#[derive(sqlx::FromRow)]
struct GuildRow {
    id: i64,
    name: String,
    owner_id: i64,
}

impl GuildRow {
    fn into_record(self) -> GuildRecord {
        GuildRecord {
            id: self.id as u64,
            name: self.name,
            owner_id: self.owner_id as u64,
        }
    }
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    user_id: i64,
    username: String,
    owner_id: i64,
}

#[derive(sqlx::FromRow)]
struct InviteRow {
    id: i64,
    guild_id: i64,
    expires_at: i64,
}

/// Репозиторий серверов-сообществ (таблица `guilds`).
/// Stateless: executor передаётся вызывающим кодом.
#[derive(Clone, Copy)]
pub struct GuildRepository;

impl GuildRepository {
    /// Создать сообщество. Уникальность и валидность обеспечивает
    /// вызывающий код (сценарий и транзакция — в Unit of Work).
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        name: &str,
        owner_id: u64,
    ) -> Result<GuildRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let id = sqlx::query("INSERT INTO guilds (name, owner_id) VALUES (?, ?)")
            .bind(name)
            .bind(owner_id as i64)
            .execute(executor)
            .await?
            .last_insert_rowid();
        Ok(GuildRecord {
            id: id as u64,
            name: name.to_string(),
            owner_id,
        })
    }

    pub async fn find_by_id<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
    ) -> Result<Option<GuildRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row =
            sqlx::query_as::<_, GuildRow>("SELECT id, name, owner_id FROM guilds WHERE id = ?")
                .bind(guild_id as i64)
                .fetch_optional(executor)
                .await?;
        Ok(row.map(GuildRow::into_record))
    }

    /// Сообщество для участника: `None`, если сообщества нет или
    /// пользователь в него не входит (единый ответ — наличие чужого
    /// сообщества не раскрывается).
    pub async fn find_for_member<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        user_id: u64,
    ) -> Result<Option<GuildRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, GuildRow>(
            "SELECT g.id, g.name, g.owner_id FROM guilds g \
             JOIN guild_memberships m ON m.guild_id = g.id \
             WHERE g.id = ? AND m.user_id = ?",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(GuildRow::into_record))
    }

    /// Список своих серверов: сообщества, где пользователь состоит.
    /// Порядок по id — детерминированный и стабильный.
    pub async fn list_for_user<'e, E>(
        &self,
        executor: E,
        user_id: u64,
    ) -> Result<Vec<GuildRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let rows = sqlx::query_as::<_, GuildRow>(
            "SELECT g.id, g.name, g.owner_id FROM guilds g \
             JOIN guild_memberships m ON m.guild_id = g.id \
             WHERE m.user_id = ? ORDER BY g.id",
        )
        .bind(user_id as i64)
        .fetch_all(executor)
        .await?;
        Ok(rows.into_iter().map(GuildRow::into_record).collect())
    }

    /// Обновить название. Возвращает число изменённых строк:
    /// 0 — сообщество исчезло между проверкой и записью.
    pub async fn update_name<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        name: &str,
    ) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result = sqlx::query("UPDATE guilds SET name = ? WHERE id = ?")
            .bind(name)
            .bind(guild_id as i64)
            .execute(executor)
            .await?;
        Ok(result.rows_affected())
    }
}

/// Репозиторий членств (таблица `guild_memberships`).
#[derive(Clone, Copy)]
pub struct MembershipRepository;

impl MembershipRepository {
    /// Создать членство. Уникальность пары «сообщество и пользователь»
    /// гарантирует первичный ключ: дубликат — ошибка хранения.
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        user_id: u64,
        joined_at: i64,
    ) -> Result<(), DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "INSERT INTO guild_memberships (guild_id, user_id, joined_at) VALUES (?, ?, ?)",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .bind(joined_at)
        .execute(executor)
        .await?;
        Ok(())
    }

    pub async fn contains<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        user_id: u64,
    ) -> Result<bool, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM guild_memberships WHERE guild_id = ? AND user_id = ?",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .fetch_optional(executor)
        .await?;
        Ok(exists.is_some())
    }

    /// Удалить членство. Возвращает число удалённых строк.
    pub async fn delete<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        user_id: u64,
    ) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result =
            sqlx::query("DELETE FROM guild_memberships WHERE guild_id = ? AND user_id = ?")
                .bind(guild_id as i64)
                .bind(user_id as i64)
                .execute(executor)
                .await?;
        Ok(result.rows_affected())
    }

    /// Список участников: порядок «время вступления, затем id» —
    /// детерминированный. Владелец определяется сравнением с owner_id.
    pub async fn list_members<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
    ) -> Result<Vec<GuildMemberRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let rows = sqlx::query_as::<_, MemberRow>(
            "SELECT m.user_id AS user_id, u.username AS username, g.owner_id AS owner_id \
             FROM guild_memberships m \
             JOIN users u ON u.id = m.user_id \
             JOIN guilds g ON g.id = m.guild_id \
             WHERE m.guild_id = ? ORDER BY m.joined_at, m.user_id",
        )
        .bind(guild_id as i64)
        .fetch_all(executor)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| GuildMemberRecord {
                user_id: row.user_id as u64,
                username: row.username,
                is_owner: row.owner_id == row.user_id,
            })
            .collect())
    }
}

/// Репозиторий приглашений (таблица `guild_invites`).
/// Коды не хранятся: только SHA-256 хэши.
#[derive(Clone, Copy)]
pub struct InviteRepository;

impl InviteRepository {
    /// Создать приглашение. Коллизия хэшей практически невозможна,
    /// но UNIQUE-индекс — последняя линия: повтор пытается вызывающий
    /// код (новый код).
    pub async fn insert<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        code_hash: &str,
        expires_at: i64,
    ) -> Result<InviteRecord, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let id = sqlx::query(
            "INSERT INTO guild_invites (guild_id, code_hash, expires_at) VALUES (?, ?, ?)",
        )
        .bind(guild_id as i64)
        .bind(code_hash)
        .bind(expires_at)
        .execute(executor)
        .await?
        .last_insert_rowid();
        Ok(InviteRecord {
            id: id as u64,
            guild_id,
            expires_at,
        })
    }

    /// Действующее приглашение по хэшу кода: `None`, если кода нет,
    /// он отозван или истёк (`expires_at <= now`).
    pub async fn find_active_by_code_hash<'e, E>(
        &self,
        executor: E,
        code_hash: &str,
        now_secs: i64,
    ) -> Result<Option<InviteRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, InviteRow>(
            "SELECT id, guild_id, expires_at FROM guild_invites \
             WHERE code_hash = ? AND expires_at > ?",
        )
        .bind(code_hash)
        .bind(now_secs)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(|row| InviteRecord {
            id: row.id as u64,
            guild_id: row.guild_id as u64,
            expires_at: row.expires_at,
        }))
    }

    pub async fn find_by_id<'e, E>(
        &self,
        executor: E,
        invite_id: u64,
    ) -> Result<Option<InviteRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let row = sqlx::query_as::<_, InviteRow>(
            "SELECT id, guild_id, expires_at FROM guild_invites WHERE id = ?",
        )
        .bind(invite_id as i64)
        .fetch_optional(executor)
        .await?;
        Ok(row.map(|row| InviteRecord {
            id: row.id as u64,
            guild_id: row.guild_id as u64,
            expires_at: row.expires_at,
        }))
    }

    /// Действующие приглашения сообщества (без истёкших).
    pub async fn list_active<'e, E>(
        &self,
        executor: E,
        guild_id: u64,
        now_secs: i64,
    ) -> Result<Vec<InviteRecord>, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let rows = sqlx::query_as::<_, InviteRow>(
            "SELECT id, guild_id, expires_at FROM guild_invites \
             WHERE guild_id = ? AND expires_at > ? ORDER BY id",
        )
        .bind(guild_id as i64)
        .bind(now_secs)
        .fetch_all(executor)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| InviteRecord {
                id: row.id as u64,
                guild_id: row.guild_id as u64,
                expires_at: row.expires_at,
            })
            .collect())
    }

    /// Есть ли приглашение с этим хэшем кода, но истёкшее
    /// (`expires_at <= now_secs`): используется для отличия
    /// истёкшего кода от отозванного или неизвестного.
    pub async fn is_expired_by_code_hash<'e, E>(
        &self,
        executor: E,
        code_hash: &str,
        now_secs: i64,
    ) -> Result<bool, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM guild_invites WHERE code_hash = ? AND expires_at <= ?",
        )
        .bind(code_hash)
        .bind(now_secs)
        .fetch_optional(executor)
        .await?;
        Ok(exists.is_some())
    }

    /// Отозвать приглашение. Возвращает число удалённых строк.
    pub async fn delete<'e, E>(&self, executor: E, invite_id: u64) -> Result<u64, DbError>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let result = sqlx::query("DELETE FROM guild_invites WHERE id = ?")
            .bind(invite_id as i64)
            .execute(executor)
            .await?;
        Ok(result.rows_affected())
    }
}
