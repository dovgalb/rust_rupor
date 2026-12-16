-- Сообщения текстовых чатов комнат сообществ (этап 06 refactor-промпта).
--
-- История привязана к комнате и удаляется вместе с ней
-- (ON DELETE CASCADE): удаление комнаты подтверждается событием
-- `channel_deleted`, содержимое чата исчезает без следов и не
-- восстанавливается.
-- request_id — идентификатор запроса клиента для идемпотентной
-- повторной отправки: UNIQUE (author_id, request_id); повтор запроса
-- с тем же ключом и тем же текстом возвращает прежнее сообщение
-- без новой записи и рассылки. Автор и время задаёт сервером:
-- в таблице нет клиентских полей доверия.

CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    author_id INTEGER NOT NULL REFERENCES users(id),
    request_id TEXT NOT NULL,
    text TEXT NOT NULL,
    sent_at INTEGER NOT NULL
);

-- Выборка истории: страница по курсору стабильного ID канала.
CREATE INDEX idx_messages_channel_id ON messages (channel_id, id);

-- Идемпотентность повторной отправки: ключ «автор + запрос».
CREATE UNIQUE INDEX idx_messages_request ON messages (author_id, request_id);