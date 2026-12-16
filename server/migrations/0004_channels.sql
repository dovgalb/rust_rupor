-- Комнаты серверов-сообществ (этап 05 refactor-промпта).
--
-- Комната принадлежит ровно одному сообществу; тип ограничен
-- значениями text/voice (CHECK) и неизменен после создания.
-- position — порядок отображения внутри сервера.
-- Старая таблица rooms сохраняется до переноса на этапе 08.

CREATE TABLE channels (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL REFERENCES guilds(id),
    name TEXT NOT NULL,
    channel_type TEXT NOT NULL CHECK (channel_type IN ('text', 'voice')),
    position INTEGER NOT NULL DEFAULT 0
);

-- Дубликаты имён в пределах одного сервера запрещены; сравнение
-- чувствительно к регистру (коллация BINARY по умолчанию).
-- Индекс для списка комнат сервера (по сообществу).
CREATE UNIQUE INDEX idx_channels_guild_name ON channels (guild_id, name);
CREATE INDEX idx_channels_guild ON channels (guild_id);

-- Однократный бэкфилл: существующим серверам без комнат добавляется
-- стартовая пара (совпадает с DEFAULT_CHANNELS в приложениях сервера
-- и клиента; SQL не может импортировать константы Rust).
-- WHERE NOT EXISTS проверяется по снимку таблицы до начала оператора
-- (проверено на SQLite), поэтому оба канала пары вставляются одним
-- оператором. Повторный запуск миграции невозможен (таблица
-- _sqlx_migrations), а удалённые комнаты не восстанавливаются:
-- бэкфилл срабатывает только для серверов, где нет НИ ОДНОЙ комнаты.
INSERT INTO channels (guild_id, name, channel_type, position)
SELECT g.id, s.name, s.channel_type, s.position
FROM guilds g
JOIN (
    SELECT 'общий' AS name, 'text' AS channel_type, 0 AS position
    UNION ALL
    SELECT 'Гостиная', 'voice', 1
) s
WHERE NOT EXISTS (
    SELECT 1 FROM channels c WHERE c.guild_id = g.id
);
