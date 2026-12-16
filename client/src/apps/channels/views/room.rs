//! Экран комнаты: участники, mute, выход.

use eframe::egui::{RichText, Ui};

use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, code_chip, column, danger_button, primary_button, speaking_dot, status_area,
};

pub struct RoomView;

impl RoomView {
    pub fn new() -> Self {
        Self
    }

    /// Нарисовать экран и вернуть намерение пользователя, если оно
    /// сформировано.
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let Some(room) = &snapshot.room else {
            return None; // теоретически недостижимо: screen() фильтрует
        };
        let mut intent = None;

        column(ui, |ui| {
            ui.add_space(12.0);
            ui.label(RichText::new(&room.info.name).size(22.0).strong());
            ui.horizontal(|ui| {
                ui.label(RichText::new("код комнаты").small().color(theme::TEXT_WEAK));
                code_chip(ui, &room.info.code);
            });
            ui.add_space(16.0);

            card(ui, |ui| {
                caption(ui, &format!("УЧАСТНИКИ — {}", room.members.len()));
                ui.add_space(4.0);
                for member in &room.members {
                    let speaking = snapshot.speaking.contains(&member.user_id);
                    let is_self = snapshot
                        .identity
                        .as_ref()
                        .is_some_and(|id| id.user_id == member.user_id);
                    ui.horizontal(|ui| {
                        speaking_dot(ui, speaking);
                        let mut text = RichText::new(&member.username);
                        if speaking {
                            text = text.color(theme::SPEAKING).strong();
                        }
                        ui.label(text);
                        let mut note = String::new();
                        if is_self {
                            note.push_str("(вы)");
                        }
                        if member.muted {
                            if !note.is_empty() {
                                note.push(' ');
                            }
                            note.push_str("микрофон выключен");
                        }
                        if !note.is_empty() {
                            ui.label(RichText::new(note).small().color(theme::TEXT_WEAK));
                        }
                    });
                }
            });

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if snapshot.muted {
                    if primary_button(ui, "Включить микрофон").clicked() {
                        intent = Some(UiCommand::SetMuted(false));
                    }
                } else if ui.button("Выключить микрофон").clicked() {
                    intent = Some(UiCommand::SetMuted(true));
                }
                if danger_button(ui, "Покинуть комнату").clicked() {
                    intent = Some(UiCommand::LeaveRoom);
                }
            });

            status_area(ui, snapshot);
        });
        intent
    }
}

impl Default for RoomView {
    fn default() -> Self {
        Self::new()
    }
}
