//! Оболочка приложения: eframe-точка входа, снимок состояния и
//! маршрутизация кадра к представлениям.
//!
//! Оболочка не содержит экранной логики: она берёт снимок из
//! [`StateStore`], рисует активный экран через представление
//! приложения и отправляет сформированное намерение в сетевой поток.

use std::sync::Arc;

use eframe::egui;

use crate::apps::auth::views::AuthView;
use crate::apps::channels::views::{LobbyView, RoomView};
use crate::di::ClientContainer;
use crate::infrastructure::runtime::NetHandle;
use crate::infrastructure::state::{ClientSnapshot, Screen, StateStore, UiCommand};

pub struct RuporApp {
    state: Arc<StateStore>,
    commands: NetHandle,
    auth: AuthView,
    lobby: LobbyView,
    room: RoomView,
}

impl RuporApp {
    /// Собрать оболочку из зависимостей контейнера.
    pub fn new(container: ClientContainer) -> Self {
        Self {
            state: container.state,
            commands: container.commands,
            auth: AuthView::new(),
            lobby: LobbyView::new(),
            room: RoomView::new(),
        }
    }

    /// Нарисовать кадр активного экрана и отправить намерение,
    /// если пользователь что-то нажал.
    fn draw(&mut self, ui: &mut egui::Ui) {
        let snapshot = self.state.snapshot();
        let intent = self.draw_screen(ui, &snapshot);
        if let Some(cmd) = intent {
            self.commands.send(cmd);
        }
    }

    fn draw_screen(&mut self, ui: &mut egui::Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        match snapshot.screen {
            Screen::Auth => self.auth.draw(ui, snapshot),
            Screen::Lobby => self.lobby.draw(ui, snapshot),
            Screen::Room => self.room.draw(ui, snapshot),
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
    use protocol::{RoomInfo, RoomMember};

    /// Размер окна, совпадающий с дефолтом клиента.
    const WINDOW_WIDTH: f32 = 720.0;
    const WINDOW_HEIGHT: f32 = 640.0;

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

        // Лобби.
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
        });
        assert!(render(&mut app, &ctx), "лобби пустое");

        // Комната.
        app.state.update(|st| {
            st.room = Some(crate::infrastructure::state::ActiveRoom {
                info: RoomInfo {
                    code: "ABC123".into(),
                    name: "Комната".into(),
                },
                members: vec![RoomMember {
                    user_id: 1,
                    username: "tester".into(),
                    muted: false,
                }],
            });
        });
        assert!(render(&mut app, &ctx), "комната пустая");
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
            lobby: LobbyView::new(),
            room: RoomView::new(),
        }
    }

    #[test]
    fn room_leave_click_sends_leave() {
        let ctx = egui::Context::default();
        let (handle, mut cmd_rx) = NetHandle::channel();
        let mut app = test_app_with(handle);
        app.state.update(|st| {
            st.connected = true;
            st.identity = Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "tester".into(),
            });
            st.room = Some(crate::infrastructure::state::ActiveRoom {
                info: RoomInfo {
                    code: "ABC123".into(),
                    name: "Комната".into(),
                },
                members: vec![],
            });
        });

        // Кадр 1: «Покинуть комнату» — единственная кнопка DANGER.
        let output = ctx.run_ui(window_input(), |ui| app.draw(ui));
        let mut danger = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect_shape) = &clipped.shape {
                if rect_shape.fill == crate::ui::theme::DANGER {
                    danger = Some(rect_shape.rect.center());
                }
            }
        }
        let center = danger.expect("кнопка выхода найдена");
        output.drop_without_applying_deltas();

        let _ = ctx.run_ui(click_input(center), |ui| app.draw(ui));
        drop(ctx);

        assert!(matches!(cmd_rx.try_recv(), Ok(UiCommand::LeaveRoom)));
    }

    /// Состояние лобби с сообществом: пользователь подключён.
    fn lobby_with_guild(app: &mut RuporApp) {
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
    fn lobby_renders_guild_panel_with_empty_state() {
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
        assert!(render(&mut app, &ctx), "лобби с панелью серверов пустое");
    }

    #[test]
    fn lobby_renders_owner_guild_panel() {
        // Владелец с выбранным сервером: участники, приглашения и
        // одноразовый код рису без паники.
        let ctx = egui::Context::default();
        let mut app = test_app();
        lobby_with_guild(&mut app);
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
    fn lobby_member_leave_guild_click_sends_leave() {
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
}
