-- Голос на комнатах сообществ: перенос старых комнат (этап 08
-- refactor-промпта).
--
-- Каждый владелец старых комнат получает отдельное сообщество:
-- членство владельца и один текстовый канал «общий». Имя сообщества
-- сохранено: имя владельца (username уникален).
--
-- Голосовые каналы здесь НЕ создаются: дедупликация имён —
-- последовательный алгоритм (комнаты по возрастанию id, каждое имя
-- сверяется с уже выданными), в одном SQL-выражении его не выразить.
-- Голосовые каналы и удаление таблицы `rooms` выполняет Rust-шаг
-- `infrastructure/legacy_rooms.rs` сразу после этих миграций, в одной
-- транзакции.
--
-- Старый код комнаты доступа не даёт: в старой схеме нет списка
-- участников, бывшие участники приглашаются в сообщество заново
-- (инструкция — RUN_CLIENT.md). Соответствие старых и новых id не
-- сохраняется (историчность данных не нужна).
--
-- Новое сообщество владельца выбирается как максимальный id среди
-- guilds с (owner_id, username): AUTOINCREMENT гарантирует
-- монотонность, поэтому это именно вставка первого оператора.

-- 1. Сообщество на владельца: имя — username владельца.
INSERT INTO guilds (name, owner_id)
SELECT u.username, r.owner_id
FROM rooms r
JOIN users u ON u.id = r.owner_id
GROUP BY r.owner_id;

-- 2. Членство владельца в его сообществе.
INSERT INTO guild_memberships (guild_id, user_id, joined_at)
SELECT g.id, r.owner_id, CAST(strftime('%s', 'now') AS INTEGER)
FROM rooms r
JOIN guilds g
  ON g.owner_id = r.owner_id
 AND g.name = (SELECT username FROM users WHERE id = r.owner_id)
 AND g.id = (
     SELECT MAX(g2.id)
     FROM guilds g2
     WHERE g2.owner_id = r.owner_id
       AND g2.name = (SELECT username FROM users WHERE id = r.owner_id)
 )
GROUP BY r.owner_id;

-- 3. Текстовый канал «общий» (позиция 0) в сообществе владельца.
INSERT INTO channels (guild_id, name, channel_type, position)
SELECT g.id, 'общий', 'text', 0
FROM rooms r
JOIN guilds g
  ON g.owner_id = r.owner_id
 AND g.name = (SELECT username FROM users WHERE id = r.owner_id)
 AND g.id = (
     SELECT MAX(g2.id)
     FROM guilds g2
     WHERE g2.owner_id = r.owner_id
       AND g2.name = (SELECT username FROM users WHERE id = r.owner_id)
 )
GROUP BY r.owner_id;