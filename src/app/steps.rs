//! The steps from top to bottom: the image, the stick, the choices.

use std::sync::atomic::Ordering::Relaxed;

use eframe::egui::{
    self, Align, CornerRadius, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
    WidgetType, pos2, vec2,
};
use wiz_ui::settings::settings_card;
use wiz_ui::{Button, Icon, checkbox, icons, radio_value, transfer};

use super::{Task, Writer, parts};
use crate::drives::Drive;
use crate::image::{Form, Image};
use crate::job;
use crate::layout::Kind;

const ROW: f32 = 66.0;

impl Writer {
    pub(super) fn steps(&mut self, ui: &mut Ui) {
        match self.task {
            Task::Write => self.image_card(ui),
            Task::Empty => self.empty_card(ui),
            Task::Save => self.save_card(ui),
            Task::Test => self.test_card(ui),
        }
        // Nothing to choose a stick for before there is an image.
        if self.task != Task::Write || self.image.is_some() {
            ui.add_space(8.0);
            self.sticks(ui);
        }
        if self.task == Task::Write && self.image.is_some() {
            ui.add_space(8.0);
            self.choices(ui);
        }
    }

    fn image_card(&mut self, ui: &mut Ui) {
        let Some(image) = &self.image else {
            return self.no_image(ui);
        };
        let palette = wiz_ui::palette(ui.ctx());
        let (title, about) = describe(image);
        let warning = match image.form {
            Form::Disc => Some(
                "This is a DVD image that sticks may not start from. Look for a USB version on the same page.",
            ),
            Form::Unknown => Some("This does not look like a disk image. It is written as it is."),
            _ => None,
        };
        let file = image
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut other = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, Icon::File, 28.0, palette.accent);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    other = ui.add(Button::quiet(Icon::Folder, "Other image")).clicked();
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        parts::one_line(ui, parts::strong(ui, &title)).on_hover_text(file);
                        parts::one_line(ui, parts::muted(ui, about));
                    });
                });
            });
            if let Some(warning) = warning {
                parts::warning(ui, warning);
            }
            self.sum_line(ui);
        });
        if other {
            self.pick();
        }
    }

    /// Whether the download is complete, in one line.
    fn sum_line(&mut self, ui: &mut Ui) {
        let palette = wiz_ui::palette(ui.ctx());
        if self.sum.running {
            let (done, total) = (
                self.sum.control.done.load(Relaxed),
                self.sum.control.total.load(Relaxed),
            );
            ui.label(parts::muted(ui, "Checking the download"));
            transfer::bar(ui, done as f32 / total.max(1) as f32, true);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        match (self.matches(), &self.sum.found) {
            (Some(true), _) => {
                ui.horizontal(|ui| {
                    icons::show(ui, Icon::Check, 14.0, palette.accent);
                    ui.label("The download is complete and unchanged.");
                });
            }
            (Some(false), _) => {
                parts::warning(
                    ui,
                    "The checksum is different. The download is damaged or somebody changed it.",
                );
            }
            (None, Some(Err(problem))) => parts::warning(ui, problem),
            _ => {}
        }
    }

    fn no_image(&mut self, ui: &mut Ui) {
        let palette = wiz_ui::palette(ui.ctx());
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 230.0), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Choose an image"));
        let over = response.hovered() || response.has_focus();
        let line = Stroke::new(1.5_f32, if over { palette.accent } else { palette.line });
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            palette.surface,
            line,
            StrokeKind::Inside,
        );
        let mut inside = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink(20.0))
                .layout(Layout::top_down(Align::Center)),
        );
        inside.style_mut().interaction.selectable_labels = false;
        inside.add_space(18.0);
        if self.opening {
            inside.spinner();
            inside.add_space(10.0);
            inside.label("Looking at the image");
            return;
        }
        icons::show(&mut inside, Icon::Drive, 40.0, palette.accent);
        inside.add_space(10.0);
        parts::heading(&mut inside, "Drop an image here");
        inside.add_space(2.0);
        let text =
            "Windows, Linux, Raspberry Pi or a copy of another stick. Packed files are fine.";
        inside.add(egui::Label::new(parts::muted(&inside, text)).wrap());
        inside.add_space(12.0);
        if inside
            .add(Button::primary(Icon::Folder, "Choose an image"))
            .clicked()
            || response.clicked()
        {
            self.pick();
        }
    }

    fn sticks(&mut self, ui: &mut Ui) {
        let title = match self.task {
            Task::Save => "Which stick do you want to save?",
            _ => "Which stick?",
        };
        ui.label(parts::strong(ui, title));
        if let Some(problem) = &self.drive_problem {
            return parts::warning(ui, problem);
        }
        let offered: Vec<Drive> = self.offered().cloned().collect();
        if offered.is_empty() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    if !self.looked {
                        ui.spinner();
                    }
                    let text = if self.looked {
                        "Plug in a USB stick or a memory card."
                    } else {
                        "Looking for sticks"
                    };
                    ui.label(parts::muted(ui, text));
                });
            });
        }
        let need = (self.task == Task::Write)
            .then(|| self.image.as_ref().and_then(job::need))
            .flatten();
        for drive in offered {
            let picked = self.picked.contains(&drive.id);
            if stick(ui, &drive, picked, need) {
                if picked {
                    self.picked.remove(&drive.id);
                } else {
                    // Saving makes one file, so it takes one stick.
                    if self.task == Task::Save {
                        self.picked.clear();
                    }
                    self.picked.insert(drive.id);
                }
            }
        }
        if self.drives.iter().any(Drive::large) {
            checkbox(
                ui,
                &mut self.show_large,
                "Show large disks too. They are often backups.",
            );
        }
    }

    fn choices(&mut self, ui: &mut Ui) {
        let windows = matches!(
            self.image.as_ref().map(|image| &image.form),
            Some(Form::Windows(_))
        );
        if windows {
            let answers = &mut self.answers;
            settings_card(
                ui,
                "Windows setup",
                Some("Answers questions for you. Leave all off for the normal setup."),
                |ui| {
                    checkbox(
                        ui,
                        &mut answers.old_computers,
                        "Allow computers without TPM 2.0, Secure Boot or 4 GB of memory",
                    );
                    if answers.old_computers {
                        let text = "This also accepts Microsoft's license terms.";
                        ui.label(parts::muted(ui, text).small());
                    }
                    checkbox(ui, &mut answers.quiet, "Say no to the privacy questions");
                    checkbox(
                        ui,
                        &mut answers.no_encryption,
                        "Do not encrypt the disk by itself",
                    );
                    if let Some(region) = &self.region {
                        checkbox(
                            ui,
                            &mut self.here,
                            &format!("Same language and keyboard as here ({region})"),
                        );
                    }
                    ui.add_space(6.0);
                    ui.label("Account without Microsoft");
                    let field = wiz_ui::text_edit(ui, &mut answers.account)
                        .hint_text("Name, or empty to be asked")
                        .desired_width(280.0);
                    let field = ui.add(field);
                    field.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::TextEdit, true, "Name of the account")
                    });
                    if let Some(problem) = answers.problem() {
                        parts::warning(ui, problem);
                    } else if !answers.account.trim().is_empty() {
                        ui.label(
                            parts::muted(ui, "Windows asks for a password at the first start.")
                                .small(),
                        );
                    }
                },
            );
            let text = "Starts computers with UEFI, which is nearly all since 2012.";
            ui.label(parts::muted(ui, text).small());
        }
        ui.collapsing("More options", |ui| {
            checkbox(ui, &mut self.check, "Read everything back and compare it");
            ui.add_space(6.0);
            ui.label("Checksum from the download page (SHA-256)");
            let field = wiz_ui::text_edit(ui, &mut self.sum.wanted)
                .hint_text("Paste it here")
                .desired_width(f32::INFINITY);
            let field = ui.add(field);
            field.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::TextEdit,
                    true,
                    "Checksum from the download page",
                )
            });
            if field.changed() && self.sum.wanted.trim().len() == 64 && self.sum.found.is_none() {
                self.count();
            }
            match &self.sum.found {
                Some(Ok(found)) => {
                    ui.label(parts::muted(ui, format!("This file has {found}")).small());
                }
                _ if self.sum.running => {}
                _ => {
                    if ui
                        .add(Button::quiet(Icon::Check, "Show the checksum of this file"))
                        .clicked()
                    {
                        self.count();
                    }
                }
            }
        });
    }

    fn empty_card(&mut self, ui: &mut Ui) {
        settings_card(ui, "Make a stick empty and ready for files", None, |ui| {
            radio_value(
                ui,
                &mut self.kind,
                Kind::ExFat,
                "For all computers and large files (exFAT)",
            );
            radio_value(
                ui,
                &mut self.kind,
                Kind::Fat32,
                "For old devices, files up to 4 GB (FAT32)",
            );
            ui.add_space(6.0);
            ui.label("Name");
            let field = wiz_ui::text_edit(ui, &mut self.label)
                .hint_text("Such as Holiday")
                .char_limit(11)
                .desired_width(220.0);
            ui.add(field).widget_info(|| {
                WidgetInfo::labeled(WidgetType::TextEdit, true, "Name of the stick")
            });
        });
    }

    fn save_card(&mut self, ui: &mut Ui) {
        let about =
            "Makes one file of a stick. Write it to another stick later to get the same one again.";
        settings_card(ui, "Save a stick to a file", Some(about), |ui| {
            radio_value(ui, &mut self.all, false, "Only the part with partitions");
            radio_value(ui, &mut self.all, true, "Every byte of the stick");
        });
    }

    fn test_card(&mut self, ui: &mut Ui) {
        let about = "Finds fake sticks that say they are larger than they are, and worn out ones. The stick is empty afterwards.";
        settings_card(ui, "Test a stick", Some(about), |ui| {
            radio_value(ui, &mut self.whole, false, "Quick, a few minutes");
            radio_value(ui, &mut self.whole, true, "Every part, can take hours");
        });
    }
}

fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let palette = wiz_ui::palette(ui.ctx());
    egui::Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0_f32, palette.line))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

/// What an image is, in words.
fn describe(image: &Image) -> (String, String) {
    let name = image
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let size = match job::need(image) {
        Some(need) => transfer::size(need),
        None => format!("{} packed", transfer::size(image.len)),
    };
    match &image.form {
        Form::Windows(windows) => {
            let about = &windows.about;
            let names = about
                .names
                .iter()
                .map(|name| name.split(' ').take(2).collect::<Vec<_>>().join(" "));
            let title = names.max().unwrap_or_else(|| "Windows".into());
            let arch = match about.arch.as_str() {
                "arm64" => "ARM",
                "x86" => "32-bit",
                _ => "64-bit",
            };
            let parts = [
                about.language.as_str(),
                arch,
                &format!("build {}", about.build),
                &size,
            ];
            let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
            (title, parts.join(" · "))
        }
        _ => match &image.title {
            Some(title) => (title.clone(), format!("{name} · {size}")),
            None => (name, size),
        },
    }
}

/// A stick to choose. It is drawn as one, filled as far as the image goes.
fn stick(ui: &mut Ui, drive: &Drive, picked: bool, need: Option<u64>) -> bool {
    let palette = wiz_ui::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let size = transfer::size(drive.size);
    let small = need.is_some_and(|need| need > drive.size);
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            true,
            picked,
            format!("{} {size}", drive.name),
        )
    });
    let painter = ui.painter();
    let line = match picked {
        true => Stroke::new(2.0_f32, palette.accent),
        false => Stroke::new(1.0_f32, palette.line),
    };
    let fill = if response.hovered() || response.has_focus() {
        palette.hover
    } else {
        palette.surface
    };
    painter.rect(rect, CornerRadius::same(9), fill, line, StrokeKind::Inside);

    // The plug on the left, and the body that fills up.
    let middle = rect.center().y;
    let body = Rect::from_min_max(
        pos2(rect.left() + 32.0, middle - 13.0),
        pos2(rect.left() + 118.0, middle + 13.0),
    );
    let plug = Rect::from_min_max(
        pos2(body.left() - 14.0, middle - 8.0),
        pos2(body.left(), middle + 8.0),
    );
    let edge = Stroke::new(
        1.5_f32,
        if picked {
            palette.accent
        } else {
            palette.muted
        },
    );
    painter.rect(plug, CornerRadius::same(2), fill, edge, StrokeKind::Inside);
    for up in [-3.0, 3.0] {
        let hole = Rect::from_center_size(pos2(plug.center().x - 1.0, middle + up), vec2(4.0, 2.5));
        painter.rect_filled(hole, CornerRadius::ZERO, edge.color);
    }
    painter.rect(
        body,
        CornerRadius::same(6),
        palette.bg,
        edge,
        StrokeKind::Inside,
    );
    if let Some(need) = need {
        let inside = body.shrink(4.0);
        let part = (need as f32 / drive.size.max(1) as f32).clamp(0.04, 1.0);
        let part = wiz_ui::motion::number(
            ui.ctx(),
            response.id.with("part"),
            part,
            wiz_ui::motion::Speed::Large,
        );
        let color = if small { palette.muted } else { palette.accent };
        let mut full = inside;
        full.set_width(inside.width() * part);
        ui.painter().rect_filled(full, CornerRadius::same(3), color);
    }

    let area = Rect::from_min_max(
        pos2(body.right() + 16.0, rect.top() + 12.0),
        pos2(rect.right() - 40.0, rect.bottom()),
    );
    let mut lines = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .layout(Layout::top_down(Align::Min)),
    );
    lines.style_mut().interaction.selectable_labels = false;
    lines.spacing_mut().item_spacing.y = 2.0;
    let name = if drive.name.is_empty() {
        "Stick"
    } else {
        &drive.name
    };
    parts::one_line(&mut lines, parts::strong(ui, &format!("{name}, {size}")));
    let now = if small {
        "Too small for this image".into()
    } else if drive.read_only {
        "Locked".into()
    } else if drive.holds.is_empty() {
        "Nothing on it that can be seen".into()
    } else {
        format!("On it now: {}", drive.holds.join(", "))
    };
    parts::one_line(&mut lines, parts::muted(ui, now));
    if picked {
        let mark = Rect::from_center_size(pos2(rect.right() - 24.0, middle), vec2(18.0, 18.0));
        icons::paint(
            ui.painter(),
            mark,
            Icon::Check,
            palette.accent,
            palette.accent,
        );
    }
    response.clicked()
}
