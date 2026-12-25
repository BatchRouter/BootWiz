//! The frame of the window: the header, the page and the last question.

use eframe::egui::{self, Align, Frame, Key, Layout, Margin, Modifiers, Ui, vec2};
use wiz_ui::{Button, Header, Icon, motion};

use super::{Task, Writer, parts};

const WIDTH: f32 = 620.0;

impl Writer {
    pub fn render(&mut self, ui: &mut Ui) {
        self.keyboard(ui.ctx());
        let palette = wiz_ui::palette(ui.ctx());
        let working = !self.working.is_empty();
        Header::new(crate::PRODUCT)
            .window()
            .title(crate::NAME)
            .show_inside(ui, |bar| {
                bar.trailing(|ui| {
                    let narrow = ui.ctx().content_rect().width() < 640.0;
                    for (task, icon, label) in [
                        (Task::Test, Icon::Test, "Test"),
                        (Task::Save, Icon::Copy, "Save"),
                        (Task::Empty, Icon::Cleaner, "Empty"),
                        (Task::Write, Icon::Drive, "Write"),
                    ] {
                        let button = Button::tab(self.task == task, icon, label);
                        let button = if narrow { button.icon_only() } else { button };
                        if ui.add_enabled(!self.is_working(), button).clicked() {
                            self.task = task;
                            self.working.clear();
                            self.problem = None;
                            if task == Task::Save {
                                self.picked.clear();
                            }
                        }
                    }
                });
            });
        let frame = |fill, margin| Frame::new().fill(fill).inner_margin(Margin::same(margin));
        if !working {
            egui::Panel::bottom("bootwiz-go")
                .frame(frame(palette.bg, 12))
                .show_inside(ui, |ui| self.bottom(ui));
        }
        egui::CentralPanel::default()
            .frame(frame(palette.panel, 0))
            .show_inside(ui, |ui| {
                let progress = motion::enter(ui.ctx(), "bootwiz-page", (self.task, working));
                motion::show(ui, progress, vec2(0.0, 6.0), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt((self.task, working))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let side = ((ui.available_width() - WIDTH) / 2.0).max(16.0) as i8;
                            let margin = Margin {
                                left: side,
                                right: side,
                                top: 18,
                                bottom: 18,
                            };
                            Frame::new().inner_margin(margin).show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 8.0;
                                if let Some(problem) = &self.problem {
                                    parts::warning(ui, problem);
                                }
                                if working {
                                    self.working_page(ui)
                                } else {
                                    self.steps(ui)
                                }
                            });
                        });
                });
            });
        if self.asking {
            self.question(ui.ctx());
        }
        self.closing_question(ui.ctx());
    }

    fn keyboard(&mut self, context: &egui::Context) {
        let dropped = context.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        });
        if let Some(path) = dropped {
            self.open(path);
        }
        if context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::O))
            && !self.is_working()
        {
            self.pick();
        }
    }

    fn bottom(&mut self, ui: &mut Ui) {
        let missing = self.missing();
        let count = self.picked.len();
        let sticks = if count > 1 {
            format!(" to {count} sticks")
        } else {
            String::new()
        };
        let (icon, label) = match self.task {
            Task::Write => (Icon::Extract, format!("Write{sticks}")),
            Task::Empty => (Icon::Cleaner, "Make empty".to_owned()),
            Task::Save => (Icon::Copy, "Save as".to_owned()),
            Task::Test => (Icon::Test, "Start the test".to_owned()),
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(missing.is_none(), Button::primary(icon, &label))
                .clicked()
            {
                self.go();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let text = match (missing, self.task) {
                    (Some(missing), _) => missing,
                    (None, Task::Save) => "Nothing on the stick changes.".into(),
                    (None, _) => "Everything on the stick will be gone.".into(),
                };
                parts::one_line(ui, parts::muted(ui, text));
            });
        });
    }

    /// Says by name what will be gone.
    fn question(&mut self, context: &egui::Context) {
        let drives = self.chosen_drives();
        let (mut yes, mut no) = (false, false);
        let modal = dialog(context, "bootwiz-erase").show(context, |ui| {
            ui.set_width(400.0);
            let title = match drives.as_slice() {
                [one] => format!("Erase {}?", one.name),
                many => format!("Erase {} sticks?", many.len()),
            };
            parts::heading(ui, &title);
            ui.add_space(6.0);
            for drive in &drives {
                let size = wiz_ui::transfer::size(drive.size);
                let holds = if drive.holds.is_empty() {
                    "nothing that can be seen".into()
                } else {
                    drive.holds.join(", ")
                };
                let text = format!("{}, {size}. On it now: {holds}.", drive.name);
                ui.add(egui::Label::new(text).wrap());
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(parts::muted(ui, "This cannot be undone.")).wrap());
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                yes = ui
                    .add(Button::primary(Icon::Trash, "Erase and go on"))
                    .clicked();
                no = ui.add(Button::secondary(Icon::Close, "Cancel")).clicked();
            });
        });
        if yes {
            if let Some(job) = self.job() {
                self.begin(job);
            }
        } else if no || modal.should_close() {
            self.asking = false;
        }
    }

    fn closing_question(&mut self, context: &egui::Context) {
        if !self.closing || !self.is_working() {
            return;
        }
        let modal = dialog(context, "bootwiz-close").show(context, |ui| {
            ui.set_width(380.0);
            parts::heading(ui, "Stop and close?");
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(parts::muted(
                    ui,
                    "The stick is not finished yet and will be empty.",
                ))
                .wrap(),
            );
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::primary(Icon::Stop, "Stop")).clicked() {
                    self.stop();
                }
                ui.add(Button::secondary(Icon::Play, "Go on")).clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.closing = false;
        }
    }
}

fn dialog(context: &egui::Context, id: &'static str) -> egui::Modal {
    egui::Modal::new(id.into())
        .frame(egui::Frame::popup(&context.global_style()).inner_margin(egui::Margin::same(18)))
}
