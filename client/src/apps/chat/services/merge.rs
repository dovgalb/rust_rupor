//! Слияние истории чата: дедупликация и детерминированный порядок.
//!
//! Сообщения приходят страницами истории, рассылкой и подтверждениями
//! в любом порядке: слияние по ID делает результат одинаковым
//! независимо от порядка событий.

use protocol::ChatMessage;

/// Слить входящие сообщения в загруженную историю: дедупликация по ID,
/// порядок по возрастанию ID. Сообщения с одинаковым ID канонически
/// идентичны (сервер возвращает одно и то же сообщение), поэтому
/// дубликат отбрасывается.
pub fn merge_messages(messages: &mut Vec<ChatMessage>, incoming: Vec<ChatMessage>) {
    messages.extend(incoming);
    messages.sort_by_key(|m| m.id);
    messages.dedup_by_key(|m| m.id);
}

/// Ограничить объём истории в памяти: удалить самые старые сообщения
/// сверх `limit` (остаются самые свежие). Курсоры пагинации строятся
/// по ID оставшихся сообщений, поэтому повторная загрузка старого
/// работает и после обрезки.
pub fn trim_history(messages: &mut Vec<ChatMessage>, limit: usize) {
    if messages.len() > limit {
        let excess = messages.len() - limit;
        messages.drain(..excess);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: u64, text: &str) -> ChatMessage {
        ChatMessage {
            id,
            channel_id: 1,
            author_id: 2,
            author_name: "anya".into(),
            text: text.into(),
            sent_at: 1_700_000_000 + id as i64,
        }
    }

    #[test]
    fn merge_sorts_by_id_ascending() {
        let mut messages = vec![message(10, "с"), message(5, "б")];
        merge_messages(&mut messages, vec![message(7, "а"), message(15, "г")]);
        assert_eq!(
            messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![5, 7, 10, 15]
        );
    }

    #[test]
    fn merge_deduplicates_by_id() {
        // Повтор страницы истории и рассылка того же сообщения.
        let mut messages = vec![message(5, "б"), message(6, "в")];
        merge_messages(&mut messages, vec![message(6, "в"), message(7, "г")]);
        assert_eq!(
            messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![5, 6, 7]
        );
    }

    #[test]
    fn merge_is_order_independent() {
        // Разный порядок поступления тех же сообщений — один результат.
        let mut a = Vec::new();
        merge_messages(
            &mut a,
            vec![message(3, "в"), message(1, "а"), message(2, "б")],
        );
        let mut b = Vec::new();
        merge_messages(&mut b, vec![message(2, "б"), message(3, "в")]);
        merge_messages(&mut b, vec![message(1, "а")]);
        assert_eq!(a, b);
    }

    #[test]
    fn trim_keeps_newest_messages() {
        // Обрезка удаляет старые сообщения, свежие остаются по порядку.
        let mut messages: Vec<ChatMessage> = (1..=10).map(|id| message(id, "т")).collect();
        trim_history(&mut messages, 4);
        assert_eq!(
            messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![7, 8, 9, 10]
        );
        // Меньше предела — без изменений.
        trim_history(&mut messages, 10);
        assert_eq!(messages.len(), 4);
    }
}
