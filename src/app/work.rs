//! While sticks are written, and what came out of it.

use std::sync::atomic::Ordering::Relaxed;

use eframe::egui::{self, Ui};
use wiz_ui::transfer::{self, Amount, Transfer};
use wiz_ui::{Button, Icon, icons};

use super::{Task, Writer, parts};
use crate::job::Job;

impl Writer {
    pub(super) fn working_page(&mut self, ui: &mut Ui) {
        let running = self.is_working();
        let now = ui.input(|input| input.time);
        let task = self.task;
        for (at, working) in self.working.iter_mut().enumerate() {
            let control = &working.control;
            let name = working.drive.called();
            if let Some(result) = &working.result {
                ended(ui, task, name, result);
                continue;
            }
            let read = |number: &std::sync::atomic::AtomicU64| number.load(Relaxed);
            let (done, total) = (read(&control.done), read(&control.total));
            let checking = control.checking.load(Relaxed);
            let paused = control.pause.load(Relaxed);
            let amount = Amount {
                bytes: (done, total),
                ..Default::default()
            };
            working.speed.record(now, amount, paused);
            let title = match (task, checking) {
                _ if working.asking.load(Relaxed) => "Waiting for your permission",
                (Task::Save, _) => "Saving",
                (_, true) => "Reading it back",
                (Task::Empty, _) => "Making it empty",
                _ => "Writing",
            };
            let state = if control.stop.load(Relaxed) {
                transfer::State::Stopping
            } else if paused {
                transfer::State::Paused
            } else if total == 0 && done == 0 {
                transfer::State::Looking
            } else {
                transfer::State::Running
            };
            let places = format!("{name}, {}", transfer::size(working.drive.size));
            let view = Transfer {
                title,
                places: &places,
                current: "",
                amount,
                speed: &working.speed,
                state,
                can_pause: true,
            };
            ui.push_id(at, |ui| match view.show(ui, &mut self.details) {
                Some(transfer::Action::Pause) => control.pause.store(true, Relaxed),
                Some(transfer::Action::Resume) => control.pause.store(false, Relaxed),
                Some(transfer::Action::Stop) => control.stop.store(true, Relaxed),
                _ => {}
            });
        }
        if running {
            return ui
                .ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        ui.add_space(8.0);
        let mut again = false;
        parts::buttons(ui, "ended", |ui| {
            if let Some(Job::Save { to, .. }) = &self.job
                && let Some(folder) = to.parent()
                && ui
                    .add(Button::primary(Icon::Open, "Open the folder"))
                    .clicked()
            {
                show_folder(folder);
            }
            again = ui.add(Button::secondary(Icon::Back, "Back")).clicked();
        });
        if again {
            self.working.clear();
            self.job = None;
        }
    }
}

fn ended(ui: &mut Ui, task: Task, name: &str, result: &Result<bool, String>) {
    let palette = wiz_ui::palette(ui.ctx());
    let (icon, title, text) = match result {
        Ok(out) => {
            let text = match (task, out) {
                (Task::Write, true) => "You can pull it out now.",
                (Task::Write, false) => "Eject it in your file manager before you pull it out.",
                (Task::Empty, _) => "It is empty and ready for files.",
                (Task::Save, _) => "The file is saved.",
                (Task::Test, _) => "It keeps everything that was written, and is empty now.",
            };
            let title = match task {
                Task::Write => format!("{name} is ready"),
                Task::Test => format!("{name} is good"),
                _ => "Done".into(),
            };
            (Icon::Check, title, text.to_owned())
        }
        Err(problem) => {
            let title = if task == Task::Test {
                format!("{name} failed the test")
            } else {
                format!("{name} is not ready")
            };
            (Icon::Warning, title, problem.clone())
        }
    };
    ui.vertical_centered(|ui| {
        ui.add_space(20.0);
        icons::show(ui, icon, 40.0, palette.accent);
        ui.add_space(6.0);
        parts::heading(ui, &title);
        ui.add(egui::Label::new(parts::muted(ui, text)).wrap());
    });
}

/// Opens a folder in the file manager of the system.
fn show_folder(folder: &std::path::Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = std::process::Command::new(program).arg(folder).spawn() {
        // Nobody else waits for it to end.
        std::thread::spawn(move || child.wait());
    }
}
