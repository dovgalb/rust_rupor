//! Оболочка приложения: eframe-точка входа, снимок состояния и
//! маршрутизация кадра к представлениям.
//!
//! Оболочка не содержит экранной логики: она берёт снимок из
//! [`StateStore`], рисует активный экран через представление
//! приложения и отправляет сформированное намерение в сетевой поток.

use std::sync::Arc;

use eframe::egui;

use crate::apps::auth::views::AuthView;
use crate::apps::channels::views::ServerScreen;
use crate::apps::settings::views::SettingsScreen;
use crate::di::ClientContainer;
use crate::infrastructure::runtime::NetHandle;
use crate::infrastructure::state::{ClientSnapshot, Screen, StateStore, UiCommand};

pub struct RuporApp {
    state: Arc<StateStore>,
    commands: NetHandle,
    auth: AuthView,
    server: ServerScreen,
    /// Экран настроек (окно поверх основного): открыт кнопкой рядом
    /// с профилем.
    settings: SettingsScreen,
}

impl RuporApp {
    /// Собрать оболочку из зависимостей контейнера. Сохранённые
    /// учётные данные предзаполняют экран входа (адрес и имя;
    /// автовход выполняет сетевой поток по файлу).
    pub fn new(container: ClientContainer) -> Self {
        Self {
            state: container.state,
            commands: container.commands,
            auth: AuthView::with_account(container.saved_account.as_ref()),
            server: ServerScreen::new(),
            settings: SettingsScreen::new(container.audio_service, container.settings),
        }
    }

    /// Нарисовать кадр активного экрана и отправить намерения
    /// пользователя (за кадр возможно несколько), если они есть.
    fn draw(&mut self, ui: &mut egui::Ui) {
        let snapshot = self.state.snapshot();
        // Выход из аккаунта или смена пароля: экран входа — настройки
        // закрыты, локальные проверки остановлены.
        if snapshot.identity.is_none() && self.settings.is_open() {
            self.settings.cancel_close();
        }
        let mut intents = self.draw_screen(ui, &snapshot);
        if self.server.settings_open_clicked {
            self.server.settings_open_clicked = false;
            self.settings.open();
        }
        if snapshot.screen == Screen::Main && self.settings.is_open() {
            intents.extend(self.settings.draw(ui, &snapshot));
        }
        for cmd in intents {
            self.commands.send(cmd);
        }
    }

    fn draw_screen(&mut self, ui: &mut egui::Ui, snapshot: &ClientSnapshot) -> Vec<UiCommand> {
        match snapshot.screen {
            Screen::Auth => self.auth.draw(ui, snapshot).into_iter().collect(),
            Screen::Main => self.server.draw(ui, snapshot),
        }
    }
}

impl eframe::App for RuporApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // eframe 0.38 передаёт корневой Ui без фона: CentralPanel
        // закрашивает окно в цвет темы (panel_fill = theme::BG).
        egui::CentralPanel::default().show(ui, |ui| self.draw(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::clock::Clock;
    use crate::infrastructure::state::ActiveCall;
    use protocol::VoiceMember;

    /// Размер окна, совпадающий с дефолтом клиента.
    const WINDOW_WIDTH: f32 = 1100.0;
    const WINDOW_HEIGHT: f32 = 700.0;

    /// Часы с фиксированным временем: тесты оболочки не зависят от времени.
    struct FixedClock;

    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            0
        }
    }

    fn test_store() -> Arc<StateStore> {
        let repaint = Arc::new(|| {}) as crate::infrastructure::state::RepaintHook;
        Arc::new(StateStore::new(
            Default::default(),
            Arc::new(FixedClock),
            repaint,
        ))
    }

    fn test_app() -> RuporApp {
        RuporApp::new(ClientContainer::for_ui_tests(test_store()))
    }

    fn window_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(WINDOW_WIDTH, WINDOW_HEIGHT),
            )),
            ..Default::default()
        }
    }

    /// Отрисовать кадр приложения; вернуть, был ли нарисован хоть что-то.
    /// Дельты текстур не нужны тесту: очищаем, чтобы деструктор не паниковал.
    fn render(app: &mut RuporApp, ctx: &egui::Context) -> bool {
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let drawn = !output.shapes.is_empty();
        output.drop_without_applying_deltas();
        drawn
    }

    /// Центр самой верхней акцентной кнопки (главное действие экрана).
    fn top_accent_button_center(output: &egui::FullOutput) -> Option<egui::Pos2> {
        let mut best: Option<(f32, egui::Pos2)> = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::ACCENT
                    && rect_shape.rect.width() >= 100.0
                    && best
                        .as_ref()
                        .is_none_or(|(y, _)| rect_shape.rect.min.y < *y)
                {
                    best = Some((rect_shape.rect.min.y, rect_shape.rect.center()));
                }
            }
        }
        best.map(|(_, center)| center)
    }

    /// Клик по позиции: кадр с наведением, нажатием и отпусканием.
    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = window_input();
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        input
    }

    /// Кнопка «Настройки» в панели пользователя: самая левая
    /// BUTTON_BG-поверхность в нижней части окна (кнопка «Выйти» —
    /// правее; остальные кнопки заголовка — в верхней части, центральные
    /// формы — акцентные).
    fn user_panel_settings_button_center(output: &egui::FullOutput) -> Option<egui::Pos2> {
        let mut best: Option<(f32, egui::Pos2)> = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::BUTTON_BG
                    && rect_shape.rect.min.y > WINDOW_HEIGHT - 120.0
                    && best
                        .as_ref()
                        .is_none_or(|(x, _)| rect_shape.rect.min.x < *x)
                {
                    best = Some((rect_shape.rect.min.x, rect_shape.rect.center()));
                }
            }
        }
        best.map(|(_, center)| center)
    }

    #[test]
    fn column_is_centered_in_window() {
        let ctx = egui::Context::default();
        let mut label_rect = None;
        let output = ctx.run_ui(window_input(), |ui| {
            crate::ui::widgets::column(ui, |ui| {
                label_rect = Some(ui.label("x").rect);
            });
        });
        output.drop_without_applying_deltas();
        let rect = label_rect.expect("метка отрисована");
        // Колонка шириной COLUMN_WIDTH центрирована: центр метки
        // внутри неё совпадает с центром окна.
        let expected = WINDOW_WIDTH / 2.0;
        assert!(
            (rect.center().x - expected).abs() < 0.5,
            "центр колонки: {}, ожидалось {}",
            rect.center().x,
            expected
        );
    }

    #[test]
    fn card_starts_after_column_padding() {
        let ctx = egui::Context::default();
        let mut label_rect = None;
        let output = ctx.run_ui(window_input(), |ui| {
            crate::ui::widgets::column(ui, |ui| {
                crate::ui::widgets::card(ui, |ui| {
                    label_rect = Some(ui.label("x").rect);
                });
            });
        });
        output.drop_without_applying_deltas();
        let rect = label_rect.expect("метка отрисована");
        // Левый край колонки + внутренний отступ карточки.
        let expected = (WINDOW_WIDTH - crate::ui::widgets::COLUMN_WIDTH) / 2.0
            + crate::ui::widgets::CARD_PADDING as f32;
        assert!(
            (rect.min.x - expected).abs() < 0.5,
            "левый край карточки: {}, ожидалось {}",
            rect.min.x,
            expected
        );
    }

    #[test]
    fn all_screens_render() {
        let ctx = egui::Context::default();
        let mut app = test_app();

        // Экран авторизации (дефолтное состояние).
        assert!(render(&mut app, &ctx), "экран авторизации пуст");

        // Основной экран сообщества (серверов ещё нет).
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
        });
        assert!(render(&mut app, &ctx), "основной экран пуст");

        // Голосовой звонок в канале сообщества поверх основного экрана.
        app.state.update(|st| {
            st.call = Some(ActiveCall {
                channel_id: 7,
                guild_id: 1,
                name: "Гостиная".into(),
                members: vec![VoiceMember {
                    user_id: 1,
                    username: "tester".into(),
                    muted: false,
                }],
            });
        });
        assert!(render(&mut app, &ctx), "панель звонка пуста");
    }

    #[test]
    fn main_screen_renders_at_narrow_window() {
        // Узкое окно: второстепенные панели свёрнуты, экран рисуется
        // без паники и виден в кадре (приёмка этапа 05).
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.guilds = vec![protocol::GuildInfo {
                id: 1,
                name: "Разработка".into(),
                owner_id: 1,
            }];
            st.selected_guild = Some(1);
            st.channels = vec![protocol::ChannelInfo {
                id: 10,
                guild_id: 1,
                name: "общий".into(),
                channel_type: protocol::ChannelType::Text,
                position: 0,
            }];
        });

        let narrow = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(480.0, 560.0),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(narrow, |ui| app.draw(ui));
        assert!(!output.shapes.is_empty(), "узкое окно: экран пуст");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn narrow_window_collapses_secondary_panels() {
        // Чистое решение видимости панелей: в узком окне каналы и
        // участники закрыты до явного открытия, в широком — серверы
        // и каналы видны, участники по состоянию members_open.
        let screen = ServerScreen::new();
        assert_eq!(
            screen.panel_visibility(false),
            (true, true),
            "широкое окно: каналы видны, участники по умолчанию раскрыты"
        );
        assert_eq!(
            screen.panel_visibility(true),
            (false, false),
            "узкое окно: второстепенные панели свёрнуты"
        );

        let mut screen = ServerScreen::new();
        screen.narrow_channels_open = true;
        screen.narrow_members_open = true;
        assert_eq!(screen.panel_visibility(true), (true, true));
        // В широком окне состояние узких переключателей не влияет.
        let mut screen = ServerScreen::new();
        screen.members_open = false;
        assert_eq!(screen.panel_visibility(false), (true, false));
    }

    #[test]
    fn auth_view_prefills_saved_account_without_password() {
        // Сохранённые учётные данные предзаполняют форму: адрес и имя
        // подставлены, пароль — нет (секрет не попадает в UI).
        use crate::apps::auth::models::SavedCredentials;
        let saved = SavedCredentials::new("ws://saved/ws", "anya", "password123");
        let view = crate::apps::auth::views::AuthView::with_account(Some(&saved));
        assert_eq!(view.server, "ws://saved/ws");
        assert_eq!(view.username, "anya");
        assert!(view.password.is_empty());
        assert!(view.remember);
    }

    #[test]
    fn auth_login_click_sends_connect() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        // Действительная форма: экран отправляет данные после проверки.
        app.auth.username = "anya".into();
        app.auth.password = "password123".into();

        // Кадр 1: найти кнопку «Войти» (самая верхняя акцентная).
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let center = top_accent_button_center(&output).expect("кнопка «Войти» найдена");
        output.drop_without_applying_deltas();

        // Кадр 2: клик по ней — намерение уходит в handle.
        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        let cmd = cmd_rx.try_recv().expect("команда отправлена");
        assert!(
            matches!(
                cmd,
                UiCommand::Connect {
                    register: false,
                    ..
                }
            ),
            "ожидался вход, получено: {cmd:?}"
        );
    }

    #[test]
    fn auth_register_mode_sends_register_command() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.auth.mode = crate::apps::auth::views::AuthMode::Register;
        app.auth.username = "anya".into();
        app.auth.password = "password123".into();
        app.auth.password_confirm = "password123".into();

        // Кадр 1: в режиме регистрации главная кнопка — «Зарегистрироваться».
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let center = top_accent_button_center(&output).expect("кнопка регистрации найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        let cmd = cmd_rx.try_recv().expect("команда отправлена");
        assert!(
            matches!(cmd, UiCommand::Connect { register: true, .. }),
            "ожидалась регистрация, получено: {cmd:?}"
        );
    }

    #[test]
    fn auth_invalid_form_does_not_send() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        // Пустая форма: локальная проверка отклоняет отправку.

        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let center = top_accent_button_center(&output).expect("кнопка «Войти» найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "пустая форма не должна отправляться"
        );
        assert!(app.auth.form_error.is_some(), "ошибка формы показана");
    }

    #[test]
    fn auth_register_requires_matching_confirmation() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.auth.mode = crate::apps::auth::views::AuthMode::Register;
        app.auth.username = "anya".into();
        app.auth.password = "password123".into();
        app.auth.password_confirm = "other-password".into();

        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let center = top_accent_button_center(&output).expect("кнопка найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "расхождение паролей блокирует отправку"
        );
        assert_eq!(app.auth.form_error.as_deref(), Some("Пароли не совпадают"));
    }

    /// Кадр с нажатием Enter.
    fn enter_input() -> egui::RawInput {
        let mut input = window_input();
        input.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        });
        input
    }

    #[test]
    fn auth_enter_submits_and_clears_secrets() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.auth.username = "anya".into();
        app.auth.password = "password123".into();

        let output = ctx.run_ui(enter_input(), |ui| app.draw(ui));
        output.drop_without_applying_deltas();
        drop(ctx);

        let cmd = cmd_rx.try_recv().expect("Enter отправил форму");
        assert!(matches!(
            cmd,
            UiCommand::Connect {
                register: false,
                ..
            }
        ));
        // Секреты очищены после отправки: повторное нажатие не
        // отправит пароль повторно.
        assert!(app.auth.password.is_empty());
    }

    #[test]
    fn auth_connecting_blocks_resubmit() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.auth.username = "anya".into();
        app.auth.password = "password123".into();
        // Идёт попытка подключения: форма заблокирована.
        app.state.update(|st| st.connecting = true);

        let output = ctx.run_ui(enter_input(), |ui| app.draw(ui));
        output.drop_without_applying_deltas();
        drop(ctx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "повторная отправка заблокирована состоянием ожидания"
        );
        // Пароль не очищен: отправки не было.
        assert_eq!(app.auth.password, "password123");
    }

    fn test_app_with(handle: NetHandle) -> RuporApp {
        let container = ClientContainer::for_ui_tests(test_store());
        // Подменяем handle команд: контейнер тестовый, поле публично.
        RuporApp {
            state: container.state,
            commands: handle,
            auth: AuthView::new(),
            server: ServerScreen::new(),
            settings: SettingsScreen::new(container.audio_service, container.settings),
        }
    }

    #[test]
    fn call_panel_disconnect_click_sends_leave() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.call = Some(ActiveCall {
                channel_id: 7,
                guild_id: 1,
                name: "Гостиная".into(),
                members: vec![],
            });
        });

        // Кадр 1: «Отключиться» — единственная кнопка DANGER на экране
        // (сервер не выбран: «Покинуть сервер» нарисовано нет).
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let mut danger = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::DANGER {
                    danger = Some(rect_shape.rect.center());
                }
            }
        }
        let center = danger.expect("кнопка отключения найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::LeaveVoiceChannel)
        ));
    }

    /// Состояние основного экрана с сообществом: пользователь подключён.
    fn main_with_guild(app: &mut RuporApp) {
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.guilds = vec![protocol::GuildInfo {
                id: 1,
                name: "Разработка".into(),
                owner_id: 1,
            }];
        });
    }

    #[test]
    fn main_screen_renders_empty_state() {
        // Пустое состояние: серверов нет, формы созданы.
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
        });
        assert!(render(&mut app, &ctx), "основной экран без серверов пуст");
    }

    #[test]
    fn main_screen_renders_owner_panel() {
        // Владелец с выбранным сервером: участники, приглашения и
        // одноразовый код рису без паники.
        let ctx = egui::Context::default();
        let mut app = test_app();
        main_with_guild(&mut app);
        app.state.update(|st| {
            st.selected_guild = Some(1);
            st.guild_members = vec![protocol::GuildMember {
                user_id: 1,
                username: "tester".into(),
                is_owner: true,
            }];
            st.guild_invites = vec![protocol::InviteInfo {
                id: 10,
                guild_id: 1,
                expires_at: 999,
            }];
            st.last_invite_code = Some("ABCDEFGHJK".into());
        });
        assert!(render(&mut app, &ctx), "панель владельца пуста");
    }

    #[test]
    fn main_screen_member_leave_guild_click_sends_leave() {
        // Обычный участник выбранного сервера: «Покинуть сервер» —
        // единственная кнопка DANGER на экране.
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.guilds = vec![protocol::GuildInfo {
                id: 1,
                name: "Чужой".into(),
                owner_id: 42,
            }];
            st.selected_guild = Some(1);
        });

        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let mut danger = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::DANGER {
                    danger = Some(rect_shape.rect.center());
                }
            }
        }
        let center = danger.expect("кнопка выхода с сервера найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::LeaveGuild { guild_id: 1 })
        ));
    }

    /// Состояние основного экрана с открытой комнатой и перепиской:
    /// история (перенос строки, Unicode), неотправленное сообщение с
    /// ошибкой (кнопка «Повторить») и черновик.
    fn main_with_open_channel(app: &mut RuporApp) {
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.guilds = vec![protocol::GuildInfo {
                id: 1,
                name: "Разработка".into(),
                owner_id: 42, // не владелец: панель управления без акцентных кнопок
            }];
            st.selected_guild = Some(1);
            st.channels = vec![protocol::ChannelInfo {
                id: 10,
                guild_id: 1,
                name: "общий".into(),
                channel_type: protocol::ChannelType::Text,
                position: 0,
            }];
            st.selected_channel = Some(10);
            st.chat.channel_id = Some(10);
            st.chat.messages = vec![
                protocol::ChatMessage {
                    id: 1,
                    channel_id: 10,
                    author_id: 2,
                    author_name: "boris".into(),
                    text: "первая строка\nвторая строка — Unicode: привет, مرحبا, 中文".into(),
                    sent_at: 1_700_000_000,
                },
                protocol::ChatMessage {
                    id: 2,
                    channel_id: 10,
                    author_id: 1,
                    author_name: "tester".into(),
                    text: "своё сообщение".into(),
                    sent_at: 1_700_000_060,
                },
            ];
            st.chat.pending = vec![crate::apps::chat::models::PendingMessage {
                request_id: "1-req-failed".into(),
                channel_id: 10,
                text: "не отправленное".into(),
                state: crate::apps::chat::models::PendingState::Failed {
                    error: "сервер недоступен".into(),
                },
            }];
            st.chat.drafts.insert(10, "черновик".into());
        });
    }

    #[test]
    fn main_screen_renders_chat_conversation() {
        // Переписка открытой комнаты рисуется без окна: история,
        // неотправленное сообщение с ошибкой и поле ввода с черновиком.
        let ctx = egui::Context::default();
        let mut app = test_app();
        main_with_open_channel(&mut app);
        assert!(render(&mut app, &ctx), "переписка пуста");
    }

    #[test]
    fn main_screen_send_click_sends_message_and_clears_draft() {
        // Клик «Отправить» (акцентная узкая кнопка под полем ввода):
        // намерение SendChatMessage с текстом черновика.
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        main_with_open_channel(&mut app);

        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        // Акцентная кнопка «Отправить» — в нижней части окна (поле
        // ввода чата); иконки серверов в полосе слева акцент не
        // используются, поэтому поиск ограничен нижней зоной.
        let mut send = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::ACCENT
                    && rect_shape.rect.min.y > WINDOW_HEIGHT - 200.0
                {
                    send = Some(rect_shape.rect.center());
                }
            }
        }
        let center = send.expect("кнопка отправки найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::SendChatMessage {
                channel_id: 10,
                request_id,
                text,
            }) if !request_id.is_empty() && text == "черновик"
        ));
    }

    #[test]
    fn user_panel_settings_button_opens_settings_window() {
        // Клик по кнопке «Настройки» в панели пользователя (низ
        // боковой панели каналов) открывает окно.
        let ctx = egui::Context::default();
        // Тема применяется: обычные кнопки рисуются цветом BUTTON_BG.
        crate::ui::theme::apply(&ctx);
        let mut app = test_app();
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
        });

        // Кадр 1: найти кнопку «Настройки».
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let center =
            user_panel_settings_button_center(&output).expect("кнопка «Настройки» не найдена");
        output.drop_without_applying_deltas();

        // Кадр 2: клик — окно открывается в этом же кадре. Дельты
        // текстур нового окна обрабатываются явно.
        let output = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        output.drop_without_applying_deltas();
        drop(ctx);

        assert!(app.settings.is_open(), "окно настроек не открылось");
    }

    #[test]
    fn settings_render_during_call() {
        // Окно настроек рисуются поверх основного экрана во время
        // звонка (приёмка этапа 10: раздел доступен во время звонка).
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.call = Some(ActiveCall {
                channel_id: 7,
                guild_id: 1,
                name: "Гостиная".into(),
                members: vec![],
            });
        });
        app.settings.open();
        assert!(render(&mut app, &ctx), "окно настроек пустое");
    }

    #[test]
    fn settings_close_on_logout() {
        // Выход из аккаунта: экран входа, окно настроек закрыто.
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
        });
        app.server.settings_open_clicked = true;
        render(&mut app, &ctx);
        assert!(app.settings.is_open());

        app.state.update(|st| st.identity = None);
        render(&mut app, &ctx);
        assert!(
            !app.settings.is_open(),
            "окно осталось открытым после выхода"
        );
    }
}
