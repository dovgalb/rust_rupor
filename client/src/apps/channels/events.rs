//! События приложения каналов: состояние старой комнаты и движения
//! её участников, комнаты серверов-сообществ (этап 05).
//!
//! События списка и удаления комнат могут сменить открытую комнату
//! (соседняя вместо удалённой): выбор чата перестраивается приложением
//! чата (отписка от прежней комнаты, подписка и история новой).

use protocol::{ChannelInfo, ChannelType, RoomInfo, RoomMember};

use crate::apps::auth::session::SessionDeps;
use crate::apps::chat::handlers::commands as chat_commands;
use crate::infrastructure::session::NetSession;
use crate::infrastructure::state::ActiveRoom;

/// Полное состояние комнаты: показать состав и (ре)запустить звук.
///
/// Звук запускается один раз на вход в комнату; повторное состояние
/// (смена комнаты при живом звуке) сбрасывает микшер. Ошибка звука
/// не рвёт протокол: пользователь увидит статус.
pub fn on_room_state(
    session: &mut NetSession,
    room: RoomInfo,
    members: Vec<RoomMember>,
    deps: &SessionDeps,
) {
    deps.state.update(|st| {
        st.room = Some(ActiveRoom {
            info: room,
            members,
        });
        st.error = None;
    });

    let user_id = deps
        .state
        .read(|st| st.identity.as_ref().map(|id| id.user_id));
    let Some(user_id) = user_id else {
        return; // без личности звук не запустить (недостижимо после ready)
    };
    if deps.audio.is_running() {
        deps.audio.reset();
    } else if let Err(e) = deps.audio.start(user_id, session.frames_sender()) {
        // Аудио недоступно (нет устройств): текстовый протокол
        // продолжает работать, пользователь увидит статус.
        eprintln!("аудиосессия не запущена: {e}");
        deps.state
            .update(|st| st.status = format!("Аудио недоступно: {e}"));
    }
}

/// В комнату пришёл участник: добавить в состав, если ещё нет.
pub fn on_peer_joined(deps: &SessionDeps, member: RoomMember) {
    deps.state.update(|st| {
        if let Some(room) = &mut st.room {
            if !room.members.iter().any(|m| m.user_id == member.user_id) {
                room.members.push(member);
            }
        }
    });
}

/// Участник покинул комнату: выбросить из состава и из подсветки,
/// удалить его слот в микшере.
pub fn on_peer_left(deps: &SessionDeps, user_id: u64) {
    deps.audio.peer_left(user_id);
    deps.state.update(|st| {
        if let Some(room) = &mut st.room {
            room.members.retain(|m| m.user_id != user_id);
        }
        st.speaking.remove(&user_id);
    });
}

/// Изменился mute участника: обновить в составе.
pub fn on_peer_muted(deps: &SessionDeps, user_id: u64, muted: bool) {
    deps.state.update(|st| {
        if let Some(room) = &mut st.room {
            if let Some(member) = room.members.iter_mut().find(|m| m.user_id == user_id) {
                member.muted = muted;
            }
        }
    });
}

/// Список комнат выбранного сервера: заменить состав (полное
/// обновление). Если открытая комната исчезла из списка — выбрать
/// соседнюю или показать пустое состояние; смена открытой комнаты
/// перестраивает чат (подписка, история). События чужого сервера
/// игнорируются: данные не смешиваются.
pub async fn on_channel_list(
    session: &mut NetSession,
    deps: &SessionDeps,
    guild_id: u64,
    channels: Vec<ChannelInfo>,
) {
    let mut previous = None;
    let mut current = None;
    deps.state.update(|st| {
        if st.selected_guild != Some(guild_id) {
            return;
        }
        previous = st.selected_channel;
        // Позиция исчезнувшей открытой комнаты (до замены списка).
        let removed_position = st
            .selected_channel
            .and_then(|id| st.channels.iter().find(|c| c.id == id).map(|c| c.position));
        st.channels = channels;
        sort_channels(&mut st.channels);
        st.error = None;
        if st
            .selected_channel
            .is_some_and(|id| !st.channels.iter().any(|c| c.id == id))
        {
            st.selected_channel = replacement_channel(&st.channels, removed_position);
        }
        current = st.selected_channel;
    });
    // Список обновлён без смены выбора: чат не трогаем (подписка
    // живёт, данные сохранены).
    if previous != current {
        chat_commands::resubscribe_on_selection_change(session, deps, previous, current).await;
    }
}

/// Комната создана: добавить в список выбранного сервера (дубликат
/// по id не создаётся, порядок детерминированный).
pub fn on_channel_created(deps: &SessionDeps, channel: ChannelInfo) {
    deps.state.update(|st| {
        if st.selected_guild != Some(channel.guild_id) {
            return;
        }
        st.channels.retain(|c| c.id != channel.id);
        st.channels.push(channel);
        sort_channels(&mut st.channels);
        st.error = None;
    });
}

/// Комната переименована: обновить имя в списке выбранного сервера.
pub fn on_channel_renamed(deps: &SessionDeps, guild_id: u64, channel_id: u64, name: String) {
    deps.state.update(|st| {
        if st.selected_guild != Some(guild_id) {
            return;
        }
        if let Some(channel) = st.channels.iter_mut().find(|c| c.id == channel_id) {
            channel.name = name;
        }
    });
}

/// Комната удалена: убрать из списка. Если удалена открытая текстовая
/// комната — выбрать доступную соседнюю или показать пустое состояние;
/// смена открытой комнаты перестраивает чат (подписка, история).
pub async fn on_channel_deleted(
    session: &mut NetSession,
    deps: &SessionDeps,
    guild_id: u64,
    channel_id: u64,
) {
    let mut previous = None;
    let mut current = None;
    deps.state.update(|st| {
        if st.selected_guild != Some(guild_id) {
            return;
        }
        previous = st.selected_channel;
        let removed_position = st
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.position);
        st.channels.retain(|c| c.id != channel_id);
        if st.selected_channel == Some(channel_id) {
            st.selected_channel = replacement_channel(&st.channels, removed_position);
        }
        current = st.selected_channel;
    });
    if previous != current {
        chat_commands::resubscribe_on_selection_change(session, deps, previous, current).await;
    }
}

/// Порядок списка комнат: «позиция, затем id» — как на сервере.
fn sort_channels(channels: &mut [ChannelInfo]) {
    channels.sort_by_key(|c| (c.position, c.id));
}

/// Соседняя комната после исчезновения открытой (по позиции удалённой):
/// ближайшая текстовая комната — сначала следующая по позиции, затем
/// предыдущая; если текстовых комнат нет — `None` (пустое состояние).
/// Открыта всегда текстовая комната: голосовые звонком не открываются
/// до этапа 08.
fn replacement_channel(channels: &[ChannelInfo], removed_position: Option<i64>) -> Option<u64> {
    let text: Vec<&ChannelInfo> = channels
        .iter()
        .filter(|c| c.channel_type == ChannelType::Text)
        .collect();
    match removed_position {
        Some(position) => {
            // Следующая: минимальная позиция строго больше удалённой.
            if let Some(next) = text.iter().find(|c| c.position > position) {
                return Some(next.id);
            }
            // Предыдущая: максимальная позиция строго меньше.
            text.iter()
                .filter(|c| c.position < position)
                .map(|c| c.id)
                .max()
                .or_else(|| text.first().map(|c| c.id))
        }
        // Позиция неизвестна (комната уже отсутствовала в списке):
        // первая доступная текстовая.
        None => text.first().map(|c| c.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(id: u64, name: &str, channel_type: ChannelType, position: i64) -> ChannelInfo {
        ChannelInfo {
            id,
            guild_id: 1,
            name: name.into(),
            channel_type,
            position,
        }
    }

    #[test]
    fn channels_sorted_by_position_then_id() {
        let mut channels = vec![
            channel(3, "c", ChannelType::Text, 1),
            channel(1, "a", ChannelType::Text, 0),
            channel(2, "b", ChannelType::Voice, 1),
        ];
        sort_channels(&mut channels);
        // «Позиция, затем id»: (0,1) → 1; (1,2) → 2; (1,3) → 3.
        assert_eq!(
            channels.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn replacement_is_nearest_text_channel() {
        // Удалённая на позиции 1: следующая текстовая — позиция 2.
        let channels = vec![
            channel(1, "общий", ChannelType::Text, 0),
            channel(3, "чат-2", ChannelType::Text, 2),
            channel(4, "Гостиная", ChannelType::Voice, 3),
        ];
        assert_eq!(replacement_channel(&channels, Some(1)), Some(3));

        // Следующих нет: предыдущая (максимальная позиция меньше).
        let channels = vec![
            channel(1, "общий", ChannelType::Text, 0),
            channel(5, "чат-до", ChannelType::Text, 4),
        ];
        assert_eq!(replacement_channel(&channels, Some(6)), Some(5));

        // Голосовая комната первой не подходит: открыта только текстовая.
        let channels = vec![
            channel(1, "Гостиная", ChannelType::Voice, 0),
            channel(2, "общий", ChannelType::Text, 1),
        ];
        assert_eq!(replacement_channel(&channels, Some(0)), Some(2));

        // Текстовых комнат нет и список пуст — пустое состояние.
        let only_voice = vec![channel(1, "Гостиная", ChannelType::Voice, 0)];
        assert_eq!(replacement_channel(&only_voice, Some(1)), None);
        assert_eq!(replacement_channel(&[], Some(1)), None);
        // Позиция неизвестна: первая доступная текстовая.
        assert_eq!(replacement_channel(&channels, None), Some(2));
    }
}
