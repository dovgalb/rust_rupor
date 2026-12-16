-- Срок действия сессий (этап 03 refactor-промпта).
-- expires_at — unix-секунды; сессия действима, пока expires_at > now.
-- Все прежние сессии были бессрочными: явно завершаем их при обновлении.
-- Пользователи и их данные сохраняются.
ALTER TABLE sessions ADD COLUMN expires_at INTEGER NOT NULL DEFAULT 0;
DELETE FROM sessions;
