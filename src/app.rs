//! The window's state and what a click does.

mod parts;
mod steps;
#[cfg(test)]
mod tests;
mod view;
mod work;

use std::collections::HashSet;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui;
use wiz_ui::transfer::Speed;

use crate::answer::{self, Answers};
use crate::drives::{self, Drive};
use crate::image::{self, Form, Image};
use crate::job::{self, Job};
use crate::layout::Kind;
use crate::stick::{self, Control};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    Write,
    Empty,
    Save,
    Test,
}

/// One stick that is being worked on.
struct Working {
    drive: Drive,
    control: Arc<Control>,
    asking: Arc<AtomicBool>,
    speed: Speed,
    /// How it ended, and whether the stick can be pulled out.
    result: Option<Result<bool, String>>,
}

/// The number that shows whether a download is complete.
#[derive(Default)]
struct Sum {
    control: Arc<Control>,
    /// What a file next to the image promises, or the person typed.
    wanted: String,
    found: Option<Result<String, String>>,
    running: bool,
}

enum Message {
    Opened(u64, Result<Image, String>, Option<String>),
    Summed(u64, Result<String, String>),
    Drives(Result<Vec<Drive>, String>),
    Done(usize, Result<bool, String>),
    Picked(Option<PathBuf>),
    SaveTo(Drive, bool, Option<PathBuf>),
}

pub struct Writer {
    context: egui::Context,
    send: mpsc::Sender<Message>,
    events: mpsc::Receiver<Message>,

    task: Task,
    problem: Option<String>,
    /// Counts the images that were chosen, so a late answer is dropped.
    chosen: u64,
    opening: bool,
    image: Option<Image>,
    sum: Sum,

    drives: Vec<Drive>,
    drive_problem: Option<String>,
    looked: bool,
    /// Never set by the app itself, only by the person.
    picked: HashSet<String>,
    show_large: bool,

    answers: Answers,
    region: Option<String>,
    here: bool,
    check: bool,
    kind: Kind,
    label: String,
    all: bool,
    whole: bool,

    /// The last question before something is erased.
    asking: bool,
    working: Vec<Working>,
    job: Option<Job>,
    details: bool,
    closing: bool,
    /// Tells the thread that looks for sticks to rest.
    busy: Arc<AtomicBool>,
}

impl Writer {
    pub fn start(context: egui::Context, image: Option<PathBuf>) -> Self {
        let (send, events) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut writer = Self {
            context,
            send,
            events,
            task: Task::Write,
            problem: None,
            chosen: 0,
            opening: false,
            image: None,
            sum: Sum::default(),
            drives: Vec::new(),
            drive_problem: None,
            looked: false,
            picked: HashSet::new(),
            show_large: false,
            answers: Answers::default(),
            region: answer::region(),
            here: false,
            check: true,
            kind: Kind::ExFat,
            label: String::new(),
            all: false,
            whole: false,
            asking: false,
            working: Vec::new(),
            job: None,
            details: false,
            closing: false,
            busy,
        };
        if let Some(image) = image {
            writer.open(image);
        }
        writer
    }

    /// Looks for sticks as long as the window is there.
    pub fn watch(&self) {
        let (send, context, busy) = (self.send.clone(), self.context.clone(), self.busy.clone());
        std::thread::spawn(move || {
            let mut last = None;
            loop {
                if !busy.load(Relaxed) {
                    let now = drives::list();
                    if last.as_ref() != Some(&now) {
                        if send.send(Message::Drives(now.clone())).is_err() {
                            return;
                        }
                        context.request_repaint();
                        last = Some(now);
                    }
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
    }

    fn spawn(&self, work: impl FnOnce() -> Message + Send + 'static) {
        let (send, context) = (self.send.clone(), self.context.clone());
        std::thread::spawn(move || {
            // The window can be gone by now.
            let _ = send.send(work());
            context.request_repaint();
        });
    }

    pub fn open(&mut self, path: PathBuf) {
        if self.is_working() {
            return;
        }
        // A drop or a delayed file picker can replace the source while the
        // erase dialog is open, including during another task.
        self.asking = false;
        self.task = Task::Write;
        self.working.clear();
        self.sum.control.stop.store(true, Relaxed);
        self.sum = Sum::default();
        self.chosen += 1;
        (self.opening, self.image, self.problem) = (true, None, None);
        let chosen = self.chosen;
        self.spawn(move || Message::Opened(chosen, image::open(&path), job::promised(&path)));
    }

    /// Counts the SHA-256 of the image.
    fn count(&mut self) {
        let Some(image) = self.image.as_ref().filter(|_| !self.sum.running) else {
            return;
        };
        self.sum.control = Arc::default();
        (self.sum.running, self.sum.found) = (true, None);
        let (chosen, path, control) = (self.chosen, image.path.clone(), self.sum.control.clone());
        self.spawn(move || {
            let file = File::open(path).map_err(|error| error.to_string());
            Message::Summed(chosen, file.and_then(|file| stick::sum_of(&file, &control)))
        });
    }

    /// Whether the image is what it should be. None when that is not known.
    fn matches(&self) -> Option<bool> {
        let wanted = self.sum.wanted.trim();
        let found = self.sum.found.as_ref()?.as_ref().ok()?;
        (!wanted.is_empty()).then(|| wanted.eq_ignore_ascii_case(found))
    }

    fn poll(&mut self) {
        while let Ok(message) = self.events.try_recv() {
            match message {
                Message::Opened(chosen, image, wanted) if chosen == self.chosen => {
                    self.opening = false;
                    match image {
                        Ok(image) => {
                            self.image = Some(image);
                            if let Some(wanted) = wanted {
                                self.sum.wanted = wanted;
                                self.count();
                            }
                        }
                        Err(problem) => self.problem = Some(problem),
                    }
                }
                Message::Summed(chosen, found) if chosen == self.chosen => {
                    self.sum.running = false;
                    self.sum.found = Some(found);
                }
                Message::Drives(drives) => {
                    self.looked = true;
                    match drives {
                        Ok(drives) => {
                            // A stick that came back can be another one.
                            let same = |id: &String| {
                                let find = |list: &[Drive]| {
                                    list.iter().find(|drive| drive.id == *id).cloned()
                                };
                                find(&self.drives) == find(&drives)
                            };
                            let gone: Vec<String> =
                                self.picked.iter().filter(|id| !same(id)).cloned().collect();
                            if !gone.is_empty() {
                                self.asking = false;
                            }
                            self.picked.retain(|id| !gone.contains(id));
                            (self.drives, self.drive_problem) = (drives, None);
                        }
                        Err(problem) => {
                            // The drive list is hidden on failure. Never keep
                            // a selection or confirmation from that old list.
                            self.asking = false;
                            self.picked.clear();
                            self.drives.clear();
                            self.drive_problem = Some(problem);
                        }
                    }
                }
                Message::Done(at, result) => {
                    if let Some(working) = self.working.get_mut(at) {
                        working.result = Some(result);
                    }
                    if !self.is_working() {
                        self.busy.store(false, Relaxed);
                        self.picked.clear();
                    }
                }
                Message::Picked(Some(path)) => self.open(path),
                Message::SaveTo(source, all, Some(to)) => {
                    // The native dialog can finish after the selection changed.
                    if self.task != Task::Save || self.is_working() {
                        continue;
                    }
                    if self.all == all && self.chosen_drives() == [source] {
                        self.begin(Job::Save { to, all });
                    } else {
                        self.problem = Some("The stick or copy settings changed. Check them and choose Save as again.".into());
                    }
                }
                Message::Picked(None)
                | Message::SaveTo(_, _, None)
                | Message::Opened(..)
                | Message::Summed(..) => {}
            }
        }
    }

    fn is_working(&self) -> bool {
        self.working.iter().any(|working| working.result.is_none())
    }

    /// The sticks to choose from. The one with the image on it is not one.
    fn offered(&self) -> impl Iterator<Item = &Drive> {
        self.drives
            .iter()
            .filter(|drive| self.show_large || !drive.large() || self.picked.contains(&drive.id))
    }

    fn chosen_drives(&self) -> Vec<Drive> {
        self.drives
            .iter()
            .filter(|drive| self.picked.contains(&drive.id))
            .cloned()
            .collect()
    }

    /// Why the button cannot be pressed yet.
    fn missing(&self) -> Option<String> {
        let drives = self.chosen_drives();
        if self.task == Task::Write {
            let Some(image) = &self.image else {
                return Some("Choose an image first.".into());
            };
            if self.sum.running {
                return Some("Wait until the download is checked.".into());
            }
            let wanted = self.sum.wanted.trim();
            if !wanted.is_empty() {
                if wanted.len() != 64 || !wanted.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Some(
                        "The checksum is not a whole SHA-256, which has 64 letters and digits."
                            .into(),
                    );
                }
                match self.matches() {
                    Some(true) => {}
                    Some(false) => {
                        return Some(
                            "The image is not what it should be. Download it again.".into(),
                        );
                    }
                    None => return Some("The checksum of the image is not known yet.".into()),
                }
            }
            if let Some(problem) = self
                .answers
                .problem()
                .filter(|_| matches!(image.form, Form::Windows(_)))
            {
                return Some(problem.into());
            }
            let need = job::need(image).unwrap_or(image.len);
            if let Some(small) = drives.iter().find(|drive| drive.size < need) {
                return Some(format!("{} is too small for this image.", small.called()));
            }
        }
        if drives.is_empty() {
            return Some("Choose a stick.".into());
        }
        if self.task != Task::Save
            && let Some(locked) = drives.iter().find(|drive| drive.read_only)
        {
            return Some(format!(
                "{} is locked. Look for a small switch on its side.",
                locked.called()
            ));
        }
        None
    }

    fn job(&self) -> Option<Job> {
        Some(match self.task {
            Task::Write => {
                let mut answers = self.answers.clone();
                answers.account = answers.account.trim().to_owned();
                answers.region = self
                    .region
                    .clone()
                    .filter(|_| self.here)
                    .unwrap_or_default();
                Job::Write {
                    image: Box::new(self.image.clone()?),
                    answers,
                    check: self.check,
                }
            }
            Task::Empty => Job::Empty {
                kind: self.kind,
                label: self.label.trim().to_owned(),
            },
            Task::Test => Job::Test { whole: self.whole },
            Task::Save => return None,
        })
    }

    /// The big button.
    fn go(&mut self) {
        if self.missing().is_some() || self.is_working() {
            return;
        }
        if self.task == Task::Save {
            self.pick_target()
        } else {
            self.asking = true
        }
    }

    fn begin(&mut self, job: Job) {
        let mut drives = self.chosen_drives();
        if self.is_working() || self.missing().is_some() {
            return;
        }
        if matches!(job, Job::Save { .. }) {
            drives.truncate(1);
        }
        self.asking = false;
        self.problem = None;
        self.busy.store(true, Relaxed);
        self.working = drives
            .into_iter()
            .map(|drive| Working {
                drive,
                control: Arc::default(),
                asking: Arc::default(),
                speed: Speed::default(),
                result: None,
            })
            .collect();
        for (at, working) in self.working.iter().enumerate() {
            let (job, drive) = (job.clone(), working.drive.clone());
            let (control, asking) = (working.control.clone(), working.asking.clone());
            self.spawn(move || Message::Done(at, job::run(&job, &drive, &control, &asking)));
        }
        self.job = Some(job);
    }

    fn pick(&self) {
        let endings = [
            "iso", "img", "raw", "wic", "gz", "xz", "zst", "bz2", "zip", "bin", "dd",
        ];
        let dialog = rfd::FileDialog::new()
            .add_filter("Disk images", &endings)
            .add_filter("All files", &["*"]);
        self.dialog(move || Message::Picked(dialog.pick_file()));
    }

    fn pick_target(&self) {
        let Some(source) = self.chosen_drives().into_iter().next() else {
            return;
        };
        let all = self.all;
        let name = source.called().replace(['/', '\\'], "-");
        let dialog = rfd::FileDialog::new()
            .set_file_name(format!("{name}.img.gz"))
            .add_filter("Packed image", &["gz"])
            .add_filter("Image", &["img"]);
        self.dialog(move || Message::SaveTo(source, all, dialog.save_file()));
    }

    fn dialog(&self, show: impl FnOnce() -> Message + Send + 'static) {
        // macOS only opens it from the thread of the window.
        if cfg!(target_os = "macos") {
            let _ = self.send.send(show());
        } else {
            self.spawn(show);
        }
    }

    /// A stick that is half written is of no use, so closing stops the work
    /// first and waits for it.
    fn guard_close(&mut self) {
        let asked = self
            .context
            .input(|input| input.viewport().close_requested());
        if self.is_working() {
            if asked {
                self.context
                    .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.closing = true;
            }
        } else if self.closing {
            self.context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn stop(&self) {
        for working in &self.working {
            working.control.stop.store(true, Relaxed);
        }
    }
}

impl eframe::App for Writer {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        self.guard_close();
        self.render(ui);
    }
}
