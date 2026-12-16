-- Серверы-сообщества, членства и приглашения (этап 04 refactor-промпта).
--
-- Владелец сообщества однозначен: `guilds.owner_id`. Отдельной роли
-- в членстве нет — «владелец» выводится из сравнения с owner_id.

CREATE TABLE guilds (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    owner_id INTEGER NOT NULL REFERENCES users(id)
);

-- Членства: уникальность пары «сообщество и пользователь»
-- (первичный ключ) и индекс для списка моих серверов (по пользователю).
-- joined_at — unix-секунды: детерминированный порядок участников.
CREATE TABLE guild_memberships (
    guild_id INTEGER NOT NULL REFERENCES guilds(id),
    user_id INTEGER NOT NULL REFERENCES users(id),
    joined_at INTEGER NOT NULL,
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX idx_guild_memberships_user ON guild_memberships (user_id);

-- Приглашения: код хранится только как SHA-256 хэш (уникальный),
-- полный код показывается один раз при создании. expires_at —
-- unix-секунды; приглашение действует, пока expires_at > now.
CREATE TABLE guild_invites (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL REFERENCES guilds(id),
    code_hash TEXT NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL
);

CREATE INDEX idx_guild_invites_guild ON guild_invites (guild_id);
