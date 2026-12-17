//! Перенос старых комнат в голосовые каналы — вторая часть миграции 0006
//! (см. `0006_voice_channels.sql`).
//!
//! SQL-часть миграции создаёт сообщества владельцев, членства и текстовый
//! канал «общий». Голосовые каналы создаются здесь: дедупликация имён —
//! последовательный алгоритм (комнаты обрабатываются по возрастанию id,
//! каждое имя сверяется с уже выданными), и в одном SQL-выражении его не
//! выразить. После переноса таблица `rooms` удаляется.
//!
//! Шаг идемпотентен по схеме: нет таблицы `rooms` — переносить нечего.
//! Все записи — в одной транзакции: либо созданы все каналы и таблица
//! удалена, либо не изменилось ничего.

use std::collections::{HashMap, HashSet};

use sqlx::sqlite::SqlitePool;

use super::db::DbError;

/// Старая комната из таблицы `rooms` плюс имя пользователя владельца
/// (нужно для поиска сообщества, созданного миграцией).
#[derive(sqlx::FromRow)]
struct LegacyRoom {
    owner_id: i64,
    name: String,
    username: String,
}

/// Имя, зарезервированное за текстовым каналом владельца.
const RESERVED_TEXT_NAME: &str = "общий";

/// Имена каналов для старых комнат: жадный обход, комнаты обязаны
/// следовать по возрастанию id.
///
/// База — trimmed-имя комнаты. Повтор (появление ≥ 2) и имя «общий»
/// получают суффикс « N», где N — номер появления; если желаемое имя
/// уже занято ранее обработанной комнатой, берётся ближайший свободный
/// номер. База обрезается до `CHANNEL_NAME_MAX_LEN` символов с
/// сохранением суффикса.
///
/// Возвращает имена каналов в порядке входа (по одному на комнату).
fn resolve_channel_names(rooms: &[LegacyRoom]) -> Vec<String> {
    // На владельца: номер появления базы и занятые имена.
    let mut occurrence: HashMap<(i64, &str), usize> = HashMap::new();
    let mut used: HashMap<i64, HashSet<String>> = HashMap::new();
    let mut names = Vec::with_capacity(rooms.len());

    for room in rooms {
        let base = room.name.trim();
        let counter = occurrence.entry((room.owner_id, base)).or_insert(0);
        *counter += 1;
        let appearance = *counter;
        let owner_used = used.entry(room.owner_id).or_default();

        // Желаемое имя: база для единственного появления (кроме
        // «общий»), иначе суффикс с номером появления.
        let desired = if appearance == 1 && base != RESERVED_TEXT_NAME {
            truncate_with_suffix(base, "")
        } else {
            truncate_with_suffix(base, &format!(" {appearance}"))
        };
        let name = if !owner_used.contains(&desired) {
            desired
        } else {
            // Желаемое имя занято более ранней комнатой (сгенерированным
            // суффиксом): ближайший свободный номер. Номер растёт не
            // ограниченно, занятых имён конечное число — цикл завершится.
            let mut number = 1;
            let mut candidate;
            loop {
                candidate = truncate_with_suffix(base, &format!(" {number}"));
                if !owner_used.contains(&candidate) {
                    break;
                }
                number += 1;
            }
            candidate
        };
        owner_used.insert(name.clone());
        names.push(name);
    }
    names
}

/// Обрезает базу так, чтобы имя уложилось в `CHANNEL_NAME_MAX_LEN`
/// символов, сохраняя суффикс.
fn truncate_with_suffix(base: &str, suffix: &str) -> String {
    let keep = protocol::CHANNEL_NAME_MAX_LEN.saturating_sub(suffix.chars().count());
    let mut name: String = base.chars().take(keep).collect();
    name.push_str(suffix);
    name
}

/// Переносит старые комнаты в голосовые каналы и удаляет таблицу
/// `rooms`. Вызывается из `Db::connect` после `sqlx::migrate!`: SQL-часть
/// миграции 0006 уже создала сообщества. Нет таблицы `rooms` — переносить
/// нечего.
pub(crate) async fn transfer_legacy_rooms(pool: &SqlitePool) -> Result<(), DbError> {
    let legacy_schema: Option<(i64,)> =
        sqlx::query_as("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'rooms'")
            .fetch_optional(pool)
            .await?;
    if legacy_schema.is_none() {
        return Ok(());
    }

    // Комнаты по возрастанию id — порядок обхода алгоритма имён.
    let rooms: Vec<LegacyRoom> = sqlx::query_as(
        "SELECT r.owner_id, r.name, u.username \
         FROM rooms r JOIN users u ON u.id = r.owner_id \
         ORDER BY r.id",
    )
    .fetch_all(pool)
    .await?;

    let mut tx = pool.begin().await?;
    if !rooms.is_empty() {
        let names = resolve_channel_names(&rooms);
        // Сообщество на владельца: миграция уже создала его (максимальный
        // id среди guilds с (owner_id, username)).
        let mut guild_ids: HashMap<i64, i64> = HashMap::new();
        // Позиции: «общий» (текст) — 0, голосовые — 1..N по возрастанию
        // id комнаты.
        let mut positions: HashMap<i64, i64> = HashMap::new();

        for (room, name) in rooms.iter().zip(&names) {
            let guild_id = match guild_ids.get(&room.owner_id) {
                Some(id) => *id,
                None => {
                    let (id,): (i64,) = sqlx::query_as(
                        "SELECT id FROM guilds \
                         WHERE owner_id = ? AND name = ? \
                         ORDER BY id DESC LIMIT 1",
                    )
                    .bind(room.owner_id)
                    .bind(&room.username)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(DbError::MissingGuild(room.owner_id))?;
                    guild_ids.insert(room.owner_id, id);
                    id
                }
            };
            let position = {
                let counter = positions.entry(room.owner_id).or_insert(1);
                let taken = *counter;
                *counter += 1;
                taken
            };
            sqlx::query(
                "INSERT INTO channels (guild_id, name, channel_type, position) \
                 VALUES (?, ?, 'voice', ?)",
            )
            .bind(guild_id)
            .bind(name)
            .bind(position)
            .execute(&mut *tx)
            .await?;
        }
    }
    // Старая модель комнат закрыта: коды больше не действуют.
    sqlx::query("DROP TABLE rooms").execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(owner_id: i64, name: &str) -> LegacyRoom {
        LegacyRoom {
            owner_id,
            name: name.into(),
            username: format!("user{owner_id}"),
        }
    }

    #[test]
    fn duplicates_get_occurrence_suffix() {
        let rooms = [
            legacy(1, "Гостиная"),
            legacy(1, "Лобби"),
            legacy(1, "Гостиная"),
        ];
        assert_eq!(
            resolve_channel_names(&rooms),
            vec!["Гостиная", "Лобби", "Гостиная 2"]
        );
    }

    #[test]
    fn generated_name_colliding_with_explicit_room_yields() {
        // Второй «A» желает «A 2», но комната 3 явно названа «A 2»:
        // повтор уступает — ближайший свободный номер.
        let rooms = [legacy(1, "A"), legacy(1, "A"), legacy(1, "A 2")];
        assert_eq!(resolve_channel_names(&rooms), vec!["A", "A 2", "A 2 1"]);
    }

    #[test]
    fn explicit_name_first_keeps_its_name() {
        // Явное «A 2» старше повторов: оно сохраняет имя, второй «A»
        // получает ближайший свободный номер.
        let rooms = [legacy(1, "A 2"), legacy(1, "A"), legacy(1, "A")];
        assert_eq!(resolve_channel_names(&rooms), vec!["A 2", "A", "A 1"]);
    }

    #[test]
    fn cascade_of_taken_suffixes() {
        // Явные имена занимают цепочку суффиксов: каждая следующая
        // комната берёт ближайший свободный номер.
        let rooms = [
            legacy(1, "A"),
            legacy(1, "A"),
            legacy(1, "A 2"),
            legacy(1, "A 2 1"),
        ];
        assert_eq!(
            resolve_channel_names(&rooms),
            vec!["A", "A 2", "A 2 1", "A 2 1 1"]
        );
    }

    #[test]
    fn reserved_text_name_gets_suffix() {
        let rooms = [legacy(1, "общий"), legacy(1, "общий"), legacy(1, "Холл")];
        assert_eq!(
            resolve_channel_names(&rooms),
            vec!["общий 1", "общий 2", "Холл"]
        );
    }

    #[test]
    fn owners_do_not_share_names() {
        // Разные владельцы — разные сообщества: дедупликация не
        // распространяется между владельцами.
        let rooms = [legacy(1, "A"), legacy(2, "A"), legacy(1, "A")];
        assert_eq!(resolve_channel_names(&rooms), vec!["A", "A", "A 2"]);
    }

    #[test]
    fn long_names_are_truncated_preserving_suffix() {
        let long = "я".repeat(100);
        let rooms = [legacy(1, &long), legacy(1, &long)];
        let names = resolve_channel_names(&rooms);
        assert_eq!(names[0].chars().count(), protocol::CHANNEL_NAME_MAX_LEN);
        assert_eq!(names[1], format!("{} 2", "я".repeat(62)));
        assert!(names[1].chars().count() <= protocol::CHANNEL_NAME_MAX_LEN);
    }

    #[test]
    fn whitespace_around_name_is_trimmed() {
        let rooms = [legacy(1, "  Лобби  "), legacy(1, "Лобби")];
        assert_eq!(resolve_channel_names(&rooms), vec!["Лобби", "Лобби 2"]);
    }
}
