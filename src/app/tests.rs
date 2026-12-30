use super::*;
use eframe::egui::{RawInput, pos2, vec2};
use std::fs;
use std::time::Instant;

struct Window {
    context: egui::Context,
    writer: Writer,
    folder: tempfile::TempDir,
}

/// These are not plugged in, so nothing can be opened by accident.
fn stick(id: &str, size: u64) -> Drive {
    let (name, serial) = (format!("Stick {id}"), id.to_owned());
    Drive {
        id: format!("/none/{id}"),
        name,
        serial,
        session: String::new(),
        size,
        holds: vec!["Photos".into()],
        read_only: false,
    }
}

fn window(image: &[u8]) -> Window {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("disk.img");
    fs::write(&path, image).unwrap();
    let context = egui::Context::default();
    wiz_ui::configure_product_local(&context, crate::PRODUCT);
    let writer = Writer::start(context.clone(), Some(path));
    let mut window = Window {
        context,
        writer,
        folder,
    };
    window.drives(vec![
        stick("a", 8 << 30),
        stick("b", 1 << 20),
        stick("c", 900_000_000_000),
    ]);
    window.until("the image", |writer| !writer.opening);
    window
}

fn disk() -> Vec<u8> {
    let mut image = vec![7; 4 << 20];
    image[..512].fill(0);
    image[450] = 0x0C;
    image[454] = 1;
    image[458] = 9;
    image[510..512].copy_from_slice(&[0x55, 0xAA]);
    image
}

impl Window {
    fn frame(&mut self, width: f32) {
        let screen_rect = Some(egui::Rect::from_min_size(
            pos2(0.0, 0.0),
            vec2(width, 680.0),
        ));
        self.writer.poll();
        let _ = self.context.run_ui(
            RawInput {
                screen_rect,
                ..Default::default()
            },
            |ui| self.writer.render(ui),
        );
    }

    fn both(&mut self) {
        self.frame(760.0);
        self.frame(460.0);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Writer) -> bool) {
        let start = Instant::now();
        while !done(&self.writer) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "waited too long: {what}"
            );
            self.both();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.both();
    }

    fn drives(&mut self, drives: Vec<Drive>) {
        self.writer.send.send(Message::Drives(Ok(drives))).unwrap();
        self.both();
    }
}

#[test]
fn nothing_is_chosen_or_erased_by_itself() {
    let mut window = window(&disk());
    let writer = &window.writer;
    assert!(writer.image.is_some(), "{:?}", writer.problem);
    // One that is likely a backup is not even shown.
    assert_eq!(writer.offered().count(), 2);
    assert!(writer.picked.is_empty() && writer.missing().is_some());

    window.writer.picked.insert("/none/b".into());
    assert_eq!(
        window.writer.missing().unwrap(),
        "Stick b is too small for this image."
    );
    window.writer.picked = HashSet::from(["/none/a".into()]);
    assert_eq!(window.writer.missing(), None);
    window.writer.go();
    window.both();
    assert!(window.writer.asking && window.writer.working.is_empty());

    // Another stick came in its place while the question was there.
    window.drives(vec![Drive {
        serial: "other".into(),
        ..stick("a", 8 << 30)
    }]);
    assert!(!window.writer.asking && window.writer.picked.is_empty());
}

#[test]
fn an_inventory_error_cancels_confirmation_and_requires_a_new_selection() {
    let mut window = window(&disk());
    let drives = window.writer.drives.clone();
    window.writer.picked.insert("/none/a".into());
    window.writer.go();
    assert!(window.writer.asking);

    window
        .writer
        .send
        .send(Message::Drives(Err("Drive service unavailable".into())))
        .unwrap();
    window.both();
    assert!(!window.writer.asking);
    assert!(window.writer.picked.is_empty());
    assert!(window.writer.chosen_drives().is_empty());
    assert!(window.writer.drive_problem.is_some());
    window.writer.go();
    assert!(!window.writer.asking && window.writer.working.is_empty());

    // Even the same drive list cannot tell us what happened during the outage.
    window.drives(drives);
    assert!(window.writer.drive_problem.is_none());
    assert!(window.writer.missing().is_some());
    window.writer.picked.insert("/none/a".into());
    window.writer.go();
    assert!(window.writer.asking && window.writer.working.is_empty());
}

#[test]
fn dropping_an_image_cannot_reuse_an_erase_confirmation() {
    let mut window = window(&disk());
    window.writer.task = Task::Empty;
    window.writer.picked.insert("/none/a".into());
    window.writer.go();
    assert!(window.writer.asking);

    let replacement = window.folder.path().join("replacement.img");
    fs::write(&replacement, disk()).unwrap();
    window.writer.open(replacement);
    assert!(!window.writer.asking);
    window.until("the replacement", |writer| !writer.opening);
    assert_eq!(window.writer.task, Task::Write);
    assert!(window.writer.image.is_some());
    assert!(!window.writer.asking && window.writer.working.is_empty());
    window.writer.go();
    assert!(window.writer.asking && window.writer.working.is_empty());
}

#[test]
fn a_late_save_dialog_cannot_copy_a_different_stick_or_more_bytes() {
    let mut window = window(&disk());
    let source = stick("a", 8 << 30);
    let output = window.folder.path().join("copy.img");
    for (task, id, all) in [
        (Task::Save, "/none/b", false),
        (Task::Save, "/none/a", true),
        (Task::Write, "/none/a", false),
    ] {
        window.writer.task = task;
        window.writer.picked = HashSet::from([id.into()]);
        window.writer.all = all;
        window
            .writer
            .send
            .send(Message::SaveTo(source.clone(), false, Some(output.clone())))
            .unwrap();
        window.both();
        assert!(window.writer.working.is_empty());
        assert!(!output.exists());
    }
}

#[test]
fn a_wrong_checksum_stops_it() {
    let mut window = window(&disk());
    window.writer.picked.insert("/none/a".into());
    window.writer.sum.wanted = "0".repeat(64);
    window.writer.count();
    window.until("the sum", |writer| writer.sum.found.is_some());
    assert_eq!(window.writer.matches(), Some(false));
    assert!(window.writer.missing().is_some());
    window.writer.go();
    assert!(!window.writer.asking);
    let found = window.writer.sum.found.clone().unwrap().unwrap();
    // The file next to the image has the right one.
    fs::write(
        window.folder.path().join("disk.img.sha256"),
        format!("{found}  disk.img\n"),
    )
    .unwrap();
    window.writer.open(window.folder.path().join("disk.img"));
    window.until("the sum again", |writer| writer.matches().is_some());
    assert_eq!(window.writer.matches(), Some(true));
}

#[test]
fn nothing_is_written_before_the_checksum_is_right() {
    let mut window = window(&disk());
    let writer = &mut window.writer;
    writer.picked.insert("/none/a".into());
    // Other kinds of checksums, half of one, and one with words around it.
    let half = "a".repeat(63);
    let words = format!("sha256:{}", "a".repeat(64));
    for wrong in ["a".repeat(128), "a".repeat(40), half, words, "ä".repeat(32)] {
        writer.sum.wanted = wrong;
        assert!(writer.missing().unwrap().contains("not a whole SHA-256"));
    }
    writer.sum.wanted = "a".repeat(64);
    assert!(writer.missing().unwrap().contains("not known yet"));
    writer.sum.running = true;
    assert!(writer.missing().unwrap().contains("Wait"));
    writer.go();
    assert!(!writer.asking);
    writer.sum.running = false;
    writer.sum.found = Some(Ok("A".repeat(64)));
    assert_eq!(writer.missing(), None);
    // Without a checksum there is nothing to compare.
    (writer.sum.wanted, writer.sum.found) = (String::new(), None);
    assert_eq!(writer.missing(), None);
}

#[test]
fn a_stick_that_is_gone_is_told() {
    // Build servers have no list of drives, so this test brings one.
    #[cfg(target_os = "linux")]
    let _system = drives::stand_in::System::start(vec![]);
    let mut window = window(&disk());
    window.writer.picked.insert("/none/a".into());
    let job = window.writer.job().unwrap();
    window.writer.begin(job);
    assert!(window.writer.is_working());
    window.until("the end", |writer| !writer.is_working());
    let result = window.writer.working[0].result.clone().unwrap();
    assert!(result.unwrap_err().contains("gone"));
}

/// Asks the window to close and says whether it did.
fn closes(window: &mut Window) -> bool {
    let mut input = RawInput::default();
    let viewport = input.viewports.entry(input.viewport_id).or_default();
    viewport.events.push(egui::ViewportEvent::Close);
    let mut commands = Vec::new();
    for input in [input, RawInput::default()] {
        window.writer.poll();
        let output = window
            .context
            .run_ui(input, |_| window.writer.guard_close());
        commands.extend(
            output
                .viewport_output
                .into_values()
                .flat_map(|view| view.commands),
        );
    }
    // Nothing has to be sent when the system may close it at once.
    commands.contains(&egui::ViewportCommand::Close) || commands.is_empty()
}

#[test]
fn after_an_error_the_window_closes() {
    let mut window = window(&disk());
    window.writer.working = vec![Working {
        drive: stick("a", 8 << 30),
        control: Arc::default(),
        asking: Arc::default(),
        speed: Speed::default(),
        result: None,
    }];
    assert!(!closes(&mut window));
    let failed = Message::Done(0, Err("It is loose.".into()));
    window.writer.send.send(failed).unwrap();
    // The question from before is answered by the end of the work.
    assert!(closes(&mut window));
    window.writer.closing = false;
    assert!(closes(&mut window));
}

#[test]
fn every_page_can_be_drawn() {
    let mut window = window(&[]);
    for task in [Task::Write, Task::Empty, Task::Save, Task::Test] {
        window.writer.task = task;
        window.both();
        window.writer.picked.insert("/none/a".into());
        window.both();
        for result in [Ok(true), Ok(false), Err("No.".to_owned())] {
            let working = Working {
                drive: stick("a", 1 << 30),
                control: Arc::default(),
                asking: Arc::default(),
                speed: Speed::default(),
                result: None,
            };
            window.writer.working = vec![working];
            window.both();
            window.writer.working[0].result = Some(result);
            window.both();
        }
        window.writer.working.clear();
    }
    let about = crate::wim::About {
        names: vec!["Windows 11 Home".into()],
        arch: "amd64".into(),
        build: 26200,
        language: "sv-SE".into(),
    };
    let windows = image::Windows {
        tree: Default::default(),
        label: "CCCOMA".into(),
        about,
    };
    window.writer.task = Task::Write;
    window.writer.image = Some(Image {
        path: "/none/windows.iso".into(),
        form: Form::Windows(Box::new(windows)),
        pack: None,
        len: 1 << 30,
        size: Some(1 << 30),
        title: None,
    });
    window.both();
    window.writer.answers.account = "a/b".into();
    window.both();
    assert!(window.writer.missing().is_some());
}
