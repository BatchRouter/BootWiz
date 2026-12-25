//! What can be done with a stick, from the choices in the window to the bytes.

use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::answer::Answers;
use crate::drives::{self, Drive};
use crate::image::{Form, Image, Windows, unpack};
use crate::layout::{Content, Kind, new_id, room, table};
use crate::stick::{Control, STOPPED, Stick};
use crate::{exfat, fat, wim};

#[derive(Clone, Debug)]
pub enum Job {
    Write {
        image: Box<Image>,
        answers: Answers,
        check: bool,
    },
    Empty {
        kind: Kind,
        label: String,
    },
    /// Copies the stick to a new file.
    Save {
        to: PathBuf,
        all: bool,
    },
    Test {
        whole: bool,
    },
}

/// Room for a part of Windows. FAT32 can hold a little more.
const PART: u64 = 3800 << 20;

/// How much of a stick an image needs.
pub fn need(image: &Image) -> Option<u64> {
    match &image.form {
        Form::Windows(windows) => Some(windows.tree.size() + (64 << 20)),
        _ => image.size,
    }
}

fn installer(
    windows: &Windows,
    answers: &Answers,
    size: u64,
    image: &File,
) -> Result<Content, String> {
    let mut tree = windows.tree.clone();
    let sources = tree
        .folders
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case("sources"));
    if let Some((_, sources)) = sources
        && let Some(at) = sources.files.iter().position(|(name, file)| {
            name.eq_ignore_ascii_case("install.wim") && file.len() > fat::MOST
        })
    {
        let (_, install) = sources.files.remove(at);
        for (number, part) in wim::split(&install, image, PART)?.into_iter().enumerate() {
            let name = if number == 0 {
                "install.swm".into()
            } else {
                format!("install{}.swm", number + 1)
            };
            sources.files.push((name, part));
        }
    }
    if let Some(text) = answers.file(&windows.about.arch) {
        tree.files
            .retain(|(name, _)| !name.eq_ignore_ascii_case("autounattend.xml"));
        tree.files
            .push(("autounattend.xml".into(), text.into_bytes().into()));
    }
    let (len, id) = (room(size), new_id());
    if fat::need(&tree, len) > len {
        return Err("The stick is too small for this Windows.".into());
    }
    let mut all = table(Kind::Fat32, len, id);
    all.append(fat::make(&tree, &windows.label, len, id)?);
    Ok(all)
}

fn empty(kind: Kind, label: &str, size: u64) -> Result<Content, String> {
    let (len, id) = (room(size), new_id());
    let mut all = table(kind, len, id);
    all.append(match kind {
        Kind::Fat32 => fat::make(&Default::default(), label, len, id)?,
        Kind::ExFat => exfat::make(label, len, id)?,
    });
    Ok(all)
}

fn put(
    content: Content,
    image: File,
    stick: &Stick,
    check: bool,
    control: &Control,
) -> Result<(), String> {
    let len = content.len();
    stick.write(Box::new(content.reader(image)), Some(len), check, control)
}

/// Does it to an open stick.
pub fn work(job: &Job, stick: &Stick, control: &Control) -> Result<(), String> {
    let none = || {
        File::open(std::env::current_exe().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())
    };
    match job {
        Job::Write {
            image,
            answers,
            check,
        } => {
            let file = File::open(&image.path)
                .map_err(|error| format!("The image cannot be opened ({error})."))?;
            match &image.form {
                Form::Windows(windows) => put(
                    installer(windows, answers, stick.size, &file)?,
                    file,
                    stick,
                    *check,
                    control,
                ),
                _ => stick.write(unpack(&file, image.pack)?, image.size, *check, control),
            }
        }
        Job::Empty { kind, label } => put(
            empty(*kind, label, stick.size)?,
            none()?,
            stick,
            true,
            control,
        ),
        Job::Test { whole } => {
            stick.test(*whole, control)?;
            put(
                empty(Kind::ExFat, "", stick.size)?,
                none()?,
                stick,
                true,
                control,
            )
        }
        Job::Save { to, all } => {
            let len = if *all { stick.size } else { stick.used()? };
            let packed = to
                .extension()
                .is_some_and(|ending| ending.eq_ignore_ascii_case("gz"));
            // It gets its name when it is complete.
            let part = to.with_added_extension("part");
            let file = File::create_new(&part).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => format!(
                    "There is already a file called {}. Move it away or choose another name.",
                    part.display()
                ),
                _ => unwritten(error),
            })?;
            let result = save(stick, len, packed, file, control)
                .and_then(|()| fs::rename(&part, to).map_err(unwritten));
            if result.is_err() {
                let _ = fs::remove_file(&part);
            }
            result
        }
    }
}

fn unwritten(error: std::io::Error) -> String {
    format!("The file could not be written ({error}).")
}

fn save(
    stick: &Stick,
    len: u64,
    packed: bool,
    file: File,
    control: &Control,
) -> Result<(), String> {
    let mut file = BufWriter::new(file);
    if packed {
        let mut packed = flate2::write::GzEncoder::new(&mut file, flate2::Compression::fast());
        stick.save(len, &mut packed, control)?;
        packed.finish().map_err(unwritten)?;
    } else {
        stick.save(len, &mut file, control)?;
    }
    file.flush()
        .and_then(|()| file.get_ref().sync_all())
        .map_err(unwritten)
}

/// The system asks for permission for one stick at a time.
static ASKING: Mutex<()> = Mutex::new(());

/// Does it from start to end. Says whether the stick can be pulled out.
pub fn run(
    job: &Job,
    drive: &Drive,
    control: &Control,
    asking: &AtomicBool,
) -> Result<bool, String> {
    let writes = !matches!(job, Job::Save { .. });
    let stick = {
        // From here on, another stick in its place is noticed.
        let found = drives::find(drive, writes)?;
        let _one = ASKING.lock();
        if control.stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        asking.store(true, Relaxed);
        let stick = drives::open(&found, writes);
        asking.store(false, Relaxed);
        stick?
    };
    work(job, &stick, control)?;
    drop(stick);
    #[cfg(windows)]
    if writes && !drives::look_again(drive) {
        // It was pulled out after the last byte.
        return Ok(matches!(job, Job::Write { .. }));
    }
    // An empty stick stays, because it is for using now.
    Ok(matches!(job, Job::Write { .. }) && drives::finish(drive))
}

/// The SHA-256 that a file next to the image says it has.
pub fn promised(image: &Path) -> Option<String> {
    let name = image.file_name()?.to_str()?;
    let hex = |word: &str| {
        (word.len() == 64 && word.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| word.to_lowercase())
    };
    let entries = fs::read_dir(image.parent()?).ok()?.flatten();
    entries
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            (name.contains("sha256") || name.contains("checksum"))
                && entry
                    .metadata()
                    .is_ok_and(|about| about.is_file() && about.len() < 1 << 20)
        })
        .find_map(|entry| {
            let mut text = String::new();
            File::open(entry.path())
                .ok()?
                .read_to_string(&mut text)
                .ok()?;
            let words = |line: &str| {
                line.split_whitespace()
                    .map(|word| {
                        word.trim_matches(['*', '(', ')', '='].as_slice())
                            .to_owned()
                    })
                    .collect::<Vec<_>>()
            };
            let named = text.lines().map(words).find(|line| {
                line.iter()
                    .any(|word| word == name || word.strip_prefix("./") == Some(name))
            });
            // A file that is only for this image does not need its name.
            let alone = || {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|own| own.starts_with(name))
                    .then(|| words(&text))
            };
            named.or_else(alone)?.iter().find_map(|word| hex(word))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{MIB, START};
    use crate::tools::{have, run as tool};

    fn stick(size: u64) -> (tempfile::NamedTempFile, Stick) {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(size).unwrap();
        let open = file.reopen().unwrap();
        (
            file,
            Stick {
                file: open,
                size,
                _hold: vec![],
            },
        )
    }

    /// A disc image like the ones from Microsoft, with a tiny Windows in it.
    fn windows(folder: &Path) -> PathBuf {
        let files = folder.join("files");
        fs::create_dir_all(files.join("sources")).unwrap();
        fs::create_dir_all(files.join("efi/boot")).unwrap();
        fs::write(files.join("bootmgr"), "b").unwrap();
        fs::write(files.join("efi/boot/bootx64.efi"), "efi").unwrap();
        fs::write(
            files.join("sources/install.wim"),
            wim::tests::wim(&[(&[1; 3000], 0), (&[2; 90], 2)]),
        )
        .unwrap();
        let iso = folder.join("windows.iso");
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        tool(
            "genisoimage",
            &[
                "-quiet",
                "-udf",
                "-V",
                "CCCOMA",
                "-o",
                &text(&iso),
                &text(&files),
            ],
        );
        iso
    }

    #[test]
    fn a_windows_image_becomes_a_stick_that_starts() {
        if !have(&["genisoimage", "mdir", "mcopy", "fsck.fat"]) {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let image = crate::image::open(&windows(folder.path())).unwrap();
        let Form::Windows(about) = &image.form else {
            panic!("{:?}", image.form)
        };
        assert_eq!(about.about.build, 26200);
        assert!(need(&image).unwrap() > 64 * MIB);
        let answers = Answers {
            account: "Eva".into(),
            ..Default::default()
        };
        let (file, stick) = stick(600 * MIB);
        let control = Control::default();
        work(
            &Job::Write {
                image: Box::new(image),
                answers,
                check: true,
            },
            &stick,
            &control,
        )
        .unwrap();
        let part = format!("{}@@1M", file.path().display());
        let listed = tool("mdir", &["-/", "-b", "-i", &part, "::"]);
        for name in [
            "bootmgr",
            "efi/boot/bootx64.efi",
            "sources/install.wim",
            "autounattend.xml",
        ] {
            assert!(listed.contains(&format!("::/{name}")), "{listed}");
        }
        let out = folder.path().join("out.xml");
        tool(
            "mcopy",
            &["-i", &part, "::/autounattend.xml", out.to_str().unwrap()],
        );
        assert!(
            fs::read_to_string(out)
                .unwrap()
                .contains("<Name>Eva</Name>")
        );
        // The checker wants the file system without what comes before it.
        let alone = folder.path().join("alone");
        let mut whole = File::open(file.path()).unwrap();
        std::io::Seek::seek(&mut whole, std::io::SeekFrom::Start(START)).unwrap();
        std::io::copy(&mut whole, &mut File::create(&alone).unwrap()).unwrap();
        tool("fsck.fat", &["-n", alone.to_str().unwrap()]);
    }

    #[test]
    fn a_stick_becomes_a_file_and_the_file_a_stick() {
        let folder = tempfile::tempdir().unwrap();
        let control = Control::default();
        let (_one, first) = stick(40 * MIB);
        work(
            &Job::Empty {
                kind: Kind::ExFat,
                label: "Mine".into(),
            },
            &first,
            &control,
        )
        .unwrap();
        for name in ["a.img", "a.img.gz"] {
            let to = folder.path().join(name);
            work(
                &Job::Save {
                    to: to.clone(),
                    all: false,
                },
                &first,
                &control,
            )
            .unwrap();
            let image = crate::image::open(&to).unwrap();
            assert!(matches!(image.form, Form::Disk), "{:?}", image.form);
            let (_two, second) = stick(48 * MIB);
            work(
                &Job::Write {
                    image: Box::new(image),
                    answers: Answers::default(),
                    check: true,
                },
                &second,
                &control,
            )
            .unwrap();
            let read = |stick: &Stick| {
                let mut bytes = vec![0; 40 * MIB as usize];
                crate::layout::read_exact_at(&stick.file, &mut bytes, 0).unwrap();
                bytes
            };
            assert!(read(&first) == read(&second));
        }
        // A stop leaves no half file.
        let control = Control {
            stop: true.into(),
            ..Default::default()
        };
        let to = folder.path().join("b.img");
        assert_eq!(
            work(&Job::Save { to, all: true }, &first, &control).unwrap_err(),
            STOPPED
        );
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
        // A file that somebody else made is left alone.
        let other = folder.path().join("c.img.part");
        fs::write(&other, "mine").unwrap();
        let to = folder.path().join("c.img");
        let said = work(&Job::Save { to, all: true }, &first, &Control::default()).unwrap_err();
        assert!(said.contains("c.img.part"), "{said}");
        assert_eq!(fs::read(&other).unwrap(), b"mine");
    }

    #[test]
    fn the_sum_next_to_an_image_is_found() {
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("a b.iso");
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let linux = folder.path().join("linux.iso");
        assert_eq!(promised(&linux), None);
        fs::write(
            folder.path().join("SHA256SUMS"),
            format!("{} *other.iso\n{sum} *linux.iso\n", "0".repeat(64)),
        )
        .unwrap();
        assert_eq!(promised(&linux).as_deref(), Some(sum));
        fs::write(
            folder.path().join("SHA256SUMS"),
            format!("# x\nSHA256 (linux.iso) = {}\n", sum.to_uppercase()),
        )
        .unwrap();
        assert_eq!(promised(&linux).as_deref(), Some(sum));
        assert_eq!(promised(&image), None);
        fs::write(folder.path().join("a b.iso.sha256"), sum).unwrap();
        assert_eq!(promised(&image).as_deref(), Some(sum));
    }

    /// All the way through the system: `tests/real-disk.py` makes a disk out
    /// of a file for this, and looks at the file afterwards.
    #[test]
    #[ignore = "erases the disk that BOOTWIZ_TEST_DISK names"]
    fn a_real_disk_is_emptied_and_written() {
        let named = |name: &str| std::env::var(name).unwrap();
        let id = named("BOOTWIZ_TEST_DISK");
        let find = |label: &str| {
            for _ in 0..30 {
                let drives = drives::list().unwrap();
                let drive = drives.into_iter().find(|drive| drive.id == id);
                if let Some(drive) = drive
                    && drive.holds.iter().any(|held| held.contains(label))
                {
                    return drive;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            panic!("no {label} on {id}: {:?}", drives::list());
        };
        let run = |job: Job, drive: &Drive| {
            println!("{job:?} on {drive:?}");
            assert!(drive.size < 1 << 30, "too large to be the test disk");
            run(&job, drive, &Control::default(), &AtomicBool::new(false)).unwrap()
        };
        let kind = Kind::ExFat;
        let label = "EMPTIED".to_owned();
        run(Job::Empty { kind, label }, &find("HOLIDAY"));
        // The system itself has to find the new volume.
        let drive = find("EMPTIED");
        let image = crate::image::open(Path::new(&named("BOOTWIZ_TEST_IMAGE"))).unwrap();
        let job = Job::Write {
            image: Box::new(image),
            answers: Answers::default(),
            check: true,
        };
        assert!(run(job, &drive), "it says that the disk was not ejected");
    }
}
