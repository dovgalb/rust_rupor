//! События приложения каналов: состояние комнаты и движения участников.

use protocol::{RoomInfo, RoomMember};

use crate::apps::auth::session::SessionDeps;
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
