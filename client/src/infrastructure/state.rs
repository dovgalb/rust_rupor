//! Разделяемое состояние клиента и снимок для отрисовки.
//!
//! [`AppState`] — внутреннее состояние: его меняет сетевой поток и оно
//! содержит токен сессии. [`ClientSnapshot`] — снимок без секретов:
//! UI и представления получают только его, поэтому пароль и токен
//! физически не могут попасть в отрисовку. Токен для переподключения
//! читает сетевой поток через [`StateStore::read`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use protocol::{ChannelInfo, ChannelType, GuildInfo, GuildMember, InviteInfo, VoiceMember};
use serde::Serialize;

use crate::apps::chat::models::ChatState;

use super::clock::Clock;

/// Хук перерисовки UI: сетевой поток просит окно перерисоваться
/// после изменения состояния.
pub type RepaintHook = Arc<dyn Fn() + Send + Sync>;

/// Интервал «говорит» для подсветки в UI: мс с момента последнего кадра.
pub const SPEAKING_WINDOW_MS: u64 = 1_000;

/// Активный голосовой звонок: канал сообщества и его участники.
/// Собирается из состояния протокола (`voice_channel_state`); живёт
/// отдельно от выбранного сервера и открытой текстовой комнаты:
/// навигация по серверу звонок не завершает.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActiveCall {
    pub channel_id: u64,
    pub guild_id: u64,
    pub name: String,
    pub members: Vec<VoiceMember>,
}

/// Команда из UI в сетевой поток.
#[derive(Debug)]
pub enum UiCommand {
    /// Подключиться и аутентифицироваться паролем. `remember` —
    /// сохранить учётные данные для автовхода на этом компьютере
    /// (флаг «Запомнить пароль» экрана входа).
    Connect {
        server: String,
        username: String,
        password: String,
        register: bool,
        remember: bool,
    },
    /// Переподключиться по токену сессии. Токен и адрес берутся
    /// из внутреннего состояния: UI их не знает.
    Reconnect,
    /// Переключить mute (клиент перестаёт передавать).
    SetMuted(bool),
    /// Войти в голосовой канал сообщества (проверка членства и типа
    /// канала выполняется сервером).
    JoinVoiceChannel {
        channel_id: u64,
    },
    /// Покинуть текущий голосовой канал: состояние чистится
    /// оптимистично (сервер на подтверждение не отвечает).
    LeaveVoiceChannel,
    /// Запросить список своих серверов-сообществ.
    ListGuilds,
    /// Создать сервер-сообщество.
    CreateGuild {
        name: String,
    },
    /// Вступить в сервер по коду приглашения.
    JoinGuild {
        code: String,
    },
    /// Выбрать сервер в списке: `Some` — показать его каналы,
    /// участников и (для владельца) приглашения, `None` — снять выбор.
    /// Голосовое подключение не затрагивает: навигация не завершает звонок.
    SelectGuild {
        guild_id: Option<u64>,
    },
    /// Переименовать сервер (только владелец).
    RenameGuild {
        guild_id: u64,
        name: String,
    },
    /// Покинуть сервер (не владелец).
    LeaveGuild {
        guild_id: u64,
    },
    /// Создать приглашение на сервер (только владелец).
    CreateInvite {
        guild_id: u64,
    },
    /// Отозвать приглашение (только владелец).
    RevokeInvite {
        invite_id: u64,
    },
    /// Открыть текстовую комнату выбранного сервера: `Some` —
    /// показать её содержимое в центре, `None` — пустое состояние.
    SelectChannel {
        channel_id: Option<u64>,
    },
    /// Создать комнату сервера (только владелец).
    CreateChannel {
        guild_id: u64,
        name: String,
        channel_type: ChannelType,
    },
    /// Переименовать комнату (только владелец).
    RenameChannel {
        channel_id: u64,
        name: String,
    },
    /// Удалить комнату (только владелец; UI подтверждает удаление).
    DeleteChannel {
        channel_id: u64,
    },
    /// Отправить сообщение в открытую комнату или повторить
    /// неудавшуюся отправку: `request_id` — ключ идемпотентности
    /// (повтор использует тот же ключ и текст).
    SendChatMessage {
        channel_id: u64,
        request_id: String,
        text: String,
    },
    /// Черновик комнаты обновлён вводом пользователя: текст
    /// сохраняется в состоянии (отдельно для каждой комнаты).
    UpdateDraft {
        channel_id: u64,
        text: String,
    },
    /// Догрузить старую страницу истории открытой комнаты
    /// (прокрутка вверх или кнопка «Загрузить старше»).
    LoadOlderMessages,
    /// Сменить пароль: сервер проверяет текущий пароль, отзывает все
    /// сессии и отвечает `PasswordChanged` — требуется повторный вход.
    ChangePassword {
        current_password: String,
        new_password: String,
    },
    Logout,
}

/// Кто вошёл.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    pub user_id: u64,
    pub username: String,
}

/// Внутреннее состояние. Меняет сетевой поток, UI читает только
/// через [`ClientSnapshot`].
#[derive(Debug, Clone, Default)]
pub struct AppState {
    /// Соединение установлено и аутентифицировано.
    pub connected: bool,
    pub identity: Option<Identity>,
    /// Адрес сервера, выдавшего текущую сессию (для переподключения).
    /// Обновляется только при `ready`: смена адреса не переносит
    /// токен прежнего сервера на новый.
    pub server: String,
    /// Токен текущей сессии (для переподключения после обрыва).
    /// Внутреннее поле: в снимок не попадает.
    pub token: Option<String>,
    /// Идёт попытка подключения/аутентификации: экран входа блокирует
    /// повторную отправку формы (защита от повторного нажатия).
    pub connecting: bool,
    /// Активный голосовой звонок: канал сообщества, его участники и
    /// идентификаторы канала/сервера. Отдельно от выбранного сервера
    /// и открытой текстовой комнаты: навигация звонок не завершает.
    pub call: Option<ActiveCall>,
    pub muted: bool,
    /// Список своих серверов-сообществ (членства текущего пользователя).
    pub guilds: Vec<GuildInfo>,
    /// Выбранный сервер в списке: его каналы, участники и (для
    /// владельца) приглашения показываются на основном экране.
    pub selected_guild: Option<u64>,
    /// Участники выбранного сервера.
    pub guild_members: Vec<GuildMember>,
    /// Действующие приглашения выбранного сервера (без кодов).
    pub guild_invites: Vec<InviteInfo>,
    /// Код приглашения, показанный один раз при создании: хранится
    /// до следующего создания/сброса, в БД не попадает (там хэш).
    pub last_invite_code: Option<String>,
    /// Комнаты выбранного сервера (этап 05): порядок «позиция, id».
    pub channels: Vec<ChannelInfo>,
    /// Открытая текстовая комната выбранного сервера: её содержимое
    /// показывается в центре экрана. Голосовые комнаты звонком не
    /// открывают до этапа 08.
    pub selected_channel: Option<u64>,
    /// Состояние чата открытой комнаты: история, неотправленные
    /// сообщения, черновики. Привязано к аккаунту: при выходе
    /// очищается полностью.
    pub chat: ChatState,
    /// Статусная строка для пользователя.
    pub status: String,
    /// Последняя ошибка сервера (человекочитаемо).
    pub error: Option<String>,
    /// Когда каждый участник говорил недавно (мс из [`Clock`]),
    /// для подсветки «кто говорит».
    pub speaking: HashMap<u64, u64>,
}

impl AppState {
    /// Экран, который должен показать UI. Основной экран сообщества
    /// показывается после входа; старый экран комнаты заменён им
    /// (голосовое подключение — часть основного экрана).
    pub fn screen(&self) -> Screen {
        if self.identity.is_none() {
            Screen::Auth
        } else {
            Screen::Main
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum Screen {
    #[default]
    Auth,
    Main,
}

/// Снимок состояния для отрисовки кадра: без пароля и токена.
/// Serialize — только для тестов и отладки. Default — пустой снимок
/// (тесты представления собирают состояние по полям).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct ClientSnapshot {
    pub screen: Screen,
    pub connected: bool,
    /// Можно ли показать «Переподключиться»: есть личность и токен,
    /// соединения нет.
    pub can_reconnect: bool,
    /// Идёт попытка подключения (форма входа заблокирована).
    pub connecting: bool,
    pub identity: Option<Identity>,
    /// Активный голосовой звонок: канал сообщества и его участники.
    pub call: Option<ActiveCall>,
    pub muted: bool,
    /// Список своих серверов-сообществ.
    pub guilds: Vec<GuildInfo>,
    /// Выбранный сервер (основной экран сообщества).
    pub selected_guild: Option<u64>,
    /// Участники выбранного сервера.
    pub guild_members: Vec<GuildMember>,
    /// Действующие приглашения выбранного сервера (без кодов).
    pub guild_invites: Vec<InviteInfo>,
    /// Код приглашения, показанный один раз при создании.
    pub last_invite_code: Option<String>,
    /// Текущий пользователь — владелец выбранного сервера (панель
    /// владельца: переименование, приглашения, управление комнатами).
    pub selected_guild_is_owner: bool,
    /// Комнаты выбранного сервера (порядок «позиция, id»).
    pub channels: Vec<ChannelInfo>,
    /// Открытая текстовая комната выбранного сервера.
    pub selected_channel: Option<u64>,
    /// Состояние чата открытой комнаты: история, неотправленные
    /// сообщения, черновики каналов.
    pub chat: ChatState,
    pub status: String,
    pub error: Option<String>,
    /// Участников, которые говорят прямо сейчас (окно подсветки).
    pub speaking: HashSet<u64>,
}

/// Разделяемое состояние с хук перерисовки и часами.
///
/// Сетевой поток меняет состояние через [`update`](StateStore::update)
/// (перерисовка запрашивается автоматически), UI читает снимок через
/// [`snapshot`](StateStore::snapshot).
pub struct StateStore {
    inner: Arc<Mutex<AppState>>,
    clock: Arc<dyn Clock>,
    repaint: RepaintHook,
}

impl StateStore {
    pub fn new(app: AppState, clock: Arc<dyn Clock>, repaint: RepaintHook) -> Self {
        Self {
            inner: Arc::new(Mutex::new(app)),
            clock,
            repaint,
        }
    }

    /// Прочитать внутреннее состояние (в том числе токен — только
    /// для сетевого потока).
    pub fn read<T>(&self, f: impl FnOnce(&AppState) -> T) -> T {
        let st = self.inner.lock().expect("state lock");
        f(&st)
    }

    /// Текущее время источника клиента (мс): метки «говорит».
    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Изменить внутреннее состояние и запросить перерисовку.
    /// Блокировка не удерживается во время хука перерисовки.
    pub fn update(&self, f: impl FnOnce(&mut AppState)) {
        {
            let mut st = self.inner.lock().expect("state lock");
            f(&mut st);
        }
        (self.repaint)();
    }

    /// Снимок для отрисовки: без пароля и токена, подсветка «говорит»
    /// отфильтрована по текущему времени.
    pub fn snapshot(&self) -> ClientSnapshot {
        let st = self.inner.lock().expect("state lock");
        let now = self.clock.now_ms();
        // Владелец выбранного сервера: owner_id совпадает с личностью.
        let selected_guild_is_owner =
            st.selected_guild
                .zip(st.identity.as_ref())
                .is_some_and(|(guild_id, identity)| {
                    st.guilds
                        .iter()
                        .any(|g| g.id == guild_id && g.owner_id == identity.user_id)
                });
        ClientSnapshot {
            screen: st.screen(),
            connected: st.connected,
            can_reconnect: st.identity.is_some() && !st.connected && st.token.is_some(),
            connecting: st.connecting,
            identity: st.identity.clone(),
            call: st.call.clone(),
            muted: st.muted,
            guilds: st.guilds.clone(),
            selected_guild: st.selected_guild,
            guild_members: st.guild_members.clone(),
            guild_invites: st.guild_invites.clone(),
            last_invite_code: st.last_invite_code.clone(),
            selected_guild_is_owner,
            channels: st.channels.clone(),
            selected_channel: st.selected_channel,
            chat: st.chat.clone(),
            status: st.status.clone(),
            error: st.error.clone(),
            speaking: st
                .speaking
                .iter()
                .filter(|(_, ts)| now.saturating_sub(**ts) < SPEAKING_WINDOW_MS)
                .map(|(id, _)| *id)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Часы с управляемым временем.
    struct FakeClock(AtomicU64);

    impl FakeClock {
        fn new(start: u64) -> Self {
            Self(AtomicU64::new(start))
        }
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::Relaxed);
        }
    }

    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn store(clock: Arc<dyn Clock>) -> (Arc<StateStore>, Arc<AtomicU64>) {
        let repaints = Arc::new(AtomicU64::new(0));
        let hook: RepaintHook = {
            let repaints = Arc::clone(&repaints);
            Arc::new(move || {
                repaints.fetch_add(1, Ordering::Relaxed);
            })
        };
        (
            Arc::new(StateStore::new(AppState::default(), clock, hook)),
            repaints,
        )
    }

    #[test]
    fn update_requests_repaint() {
        let (store, repaints) = store(Arc::new(FakeClock::new(0)));
        store.update(|st| st.status = "изменение".into());
        assert_eq!(repaints.load(Ordering::Relaxed), 1);
        assert_eq!(store.read(|st| st.status.clone()), "изменение");
    }

    #[test]
    fn snapshot_has_no_secrets() {
        let (store, _) = store(Arc::new(FakeClock::new(0)));
        store.update(|st| {
            st.token = Some("секретный-токен".into());
            st.identity = Some(Identity {
                user_id: 1,
                username: "anya".into(),
            });
            st.connected = false;
        });
        let snapshot = store.snapshot();
        // Токен есть внутри, но в снимке его нет; кнопка переподключения
        // доступна по флагу.
        assert!(snapshot.can_reconnect);
        assert_eq!(
            snapshot.identity.as_ref().map(|id| id.username.as_str()),
            Some("anya")
        );
        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.contains("секретный-токен"));
    }

    #[test]
    fn screen_follows_identity_only() {
        let (store, _) = store(Arc::new(FakeClock::new(0)));
        assert_eq!(store.snapshot().screen, Screen::Auth);
        store.update(|st| {
            st.identity = Some(Identity {
                user_id: 1,
                username: "anya".into(),
            });
        });
        // Основной экран сообщества — сразу после входа.
        assert_eq!(store.snapshot().screen, Screen::Main);
        // Голосовой звонок экран не меняет: навигация и звонок
        // сосуществуют на основном экране.
        store.update(|st| {
            st.call = Some(ActiveCall {
                channel_id: 7,
                guild_id: 3,
                name: "Гостиная".into(),
                members: vec![],
            });
        });
        assert_eq!(store.snapshot().screen, Screen::Main);
    }

    #[test]
    fn speaking_window_uses_clock() {
        let fake = Arc::new(FakeClock::new(1_000));
        let clock: Arc<dyn Clock> = fake.clone();
        let (store, _) = store(clock);
        store.update(|st| {
            st.speaking.insert(1, 500);
            st.speaking.insert(2, 1_500);
        });

        // now = 2000: до метки 500 прошло 1500 мс — участник 1 выпал
        // из окна; до более свежей метки 1500 — 500 мс, участник 2 в окне.
        fake.set(2_000);
        let snapshot = store.snapshot();
        assert!(snapshot.speaking.contains(&2));
        assert!(!snapshot.speaking.contains(&1));

        // now = 1400: обе метки свежее окна.
        fake.set(1_400);
        let snapshot = store.snapshot();
        assert!(snapshot.speaking.contains(&1));
        assert!(snapshot.speaking.contains(&2));
    }
}
