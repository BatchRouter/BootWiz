//! Linux: UDisks2 knows the drives and opens them after asking for a password.
//! This app itself never runs as root.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use rustix::fs::OFlags;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{CHANGED, Drive, Found, describe, still};
use crate::stick::Stick;

const SERVICE: &str = "org.freedesktop.UDisks2";
type Facts = HashMap<String, OwnedValue>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Facts>>;
type Options<'a> = HashMap<&'a str, Value<'a>>;

struct Disks {
    bus: Connection,
    objects: Objects,
}

fn fact<T: TryFrom<OwnedValue>>(facts: &Facts, name: &str) -> Option<T> {
    T::try_from(facts.get(name)?.try_clone().ok()?).ok()
}

/// A path that ends with a zero, as bytes.
fn path(facts: &Facts, name: &str) -> String {
    let bytes: Vec<u8> = fact(facts, name).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .trim_end_matches('\0')
        .to_owned()
}

impl Disks {
    fn read() -> Result<Self, String> {
        let missing = |error: zbus::Error| {
            format!("The system's list of drives cannot be read ({error}). Is udisks2 installed?")
        };
        #[cfg(test)]
        let bus = stand_in::connection().map_or_else(Connection::system, Ok);
        #[cfg(not(test))]
        let bus = Connection::system();
        let bus = bus.map_err(missing)?;
        let answer = bus
            .call_method(
                Some(SERVICE),
                "/org/freedesktop/UDisks2",
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .map_err(missing)?;
        let objects = answer.body().deserialize().map_err(missing)?;
        Ok(Self { bus, objects })
    }

    fn facts(&self, at: &OwnedObjectPath, part: &str) -> Option<&Facts> {
        self.objects.get(at)?.get(&format!("{SERVICE}.{part}"))
    }

    /// All blocks of a drive: the whole one first, then its partitions.
    fn blocks(&self, drive: &OwnedObjectPath) -> Vec<(&OwnedObjectPath, &Facts)> {
        let mut blocks: Vec<_> = self
            .objects
            .keys()
            .filter_map(|at| Some((at, self.facts(at, "Block")?)))
            .filter(|(_, block)| fact::<OwnedObjectPath>(block, "Drive").as_ref() == Some(drive))
            .collect();
        blocks.sort_by_key(|(at, block)| {
            (self.facts(at, "Partition").is_some(), path(block, "Device"))
        });
        blocks
    }

    fn call(
        &self,
        at: &OwnedObjectPath,
        part: &str,
        method: &str,
        options: Options,
    ) -> zbus::Result<()> {
        self.bus
            .call_method(
                Some(SERVICE),
                at,
                Some(format!("{SERVICE}.{part}")),
                method,
                &(options,),
            )
            .map(drop)
    }

    /// Takes everything on the drive off the system.
    fn unmount(&self, drive: &OwnedObjectPath) -> Result<(), String> {
        for (at, _) in self.blocks(drive) {
            if let Some(system) = self.facts(at, "Filesystem") {
                let places: Vec<Vec<u8>> = fact(system, "MountPoints").unwrap_or_default();
                for _ in places {
                    self.call(at, "Filesystem", "Unmount", Options::new())
                        .map_err(busy)?;
                }
            }
            if let Some(locked) = self.facts(at, "Encrypted")
                && let Some(inside) = fact::<OwnedObjectPath>(locked, "CleartextDevice")
                    .filter(|at| at.as_str() != "/")
            {
                let _ = self.call(&inside, "Filesystem", "Unmount", Options::new());
                self.call(at, "Encrypted", "Lock", Options::new())
                    .map_err(busy)?;
            }
        }
        Ok(())
    }
}

fn busy(error: zbus::Error) -> String {
    let text = error.to_string();
    if text.contains("NotAuthorizedDismissed") {
        "You closed the question for the password, so nothing was changed.".into()
    } else if text.contains("NotAuthorized") {
        "You are not allowed to use this stick.".into()
    } else if text.contains("Busy") || text.contains("busy") {
        "The stick is in use. Close the files and windows that use it, then try again.".into()
    } else {
        format!("The stick cannot be used ({text}).")
    }
}

/// The drives this system runs from, by the names of their blocks. A stick can
/// be one of them, also through encryption or LVM.
fn needed() -> HashSet<String> {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let swaps = fs::read_to_string("/proc/swaps").unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for line in mounts.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let (Some(at), Some(dash)) = (words.get(4), words.iter().position(|word| *word == "-"))
        else {
            continue;
        };
        let own = [
            "/media",
            "/run/media",
            "/mnt",
            "/run/user",
            "/var/lib/docker",
            "/snap",
            "/tmp",
        ];
        if !own.iter().any(|folder| at.starts_with(folder)) {
            names.extend(words.get(dash + 2).map(|name| (*name).to_owned()));
        }
    }
    names.extend(
        swaps
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().next())
            .map(str::to_owned),
    );
    let mut found = HashSet::new();
    let mut left: Vec<String> = names
        .iter()
        .filter(|name| name.starts_with("/dev/"))
        .filter_map(|name| fs::canonicalize(name).ok())
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .collect();
    while let Some(name) = left.pop() {
        if !found.insert(name.clone()) {
            continue;
        }
        let Ok(block) = fs::canonicalize(format!("/sys/class/block/{name}")) else {
            continue;
        };
        // A partition is inside the folder of its disk.
        if block.join("partition").exists() {
            left.extend(
                block
                    .parent()
                    .and_then(|disk| disk.file_name()?.to_str())
                    .map(str::to_owned),
            );
        }
        left.extend(
            fs::read_dir(block.join("slaves"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok()),
        );
    }
    found
}

pub fn list() -> Result<Vec<Drive>, String> {
    let disks = Disks::read()?;
    let needed = needed();
    let mut drives = Vec::new();
    for at in disks.objects.keys() {
        let Some(drive) = disks.facts(at, "Drive") else {
            continue;
        };
        let bus: String = fact(drive, "ConnectionBus").unwrap_or_default();
        let flag = |name| fact::<bool>(drive, name).unwrap_or(false);
        // A card in a reader is removable. Memory that is built in is not, even
        // when both are on the same kind of connection.
        if flag("Optical") || !(bus == "usb" || flag("Removable")) {
            continue;
        }
        let blocks = disks.blocks(at);
        let Some((_, whole)) = blocks.first() else {
            continue;
        };
        let hidden = |name| fact::<bool>(whole, name).unwrap_or(false);
        let device = path(whole, "Device");
        let name = device.trim_start_matches("/dev/");
        if hidden("HintSystem") || hidden("HintIgnore") || needed.contains(name) {
            continue;
        }
        let number = |facts, name| fact::<u64>(facts, name).unwrap_or(0);
        let text = |name| {
            fact::<String>(drive, name)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let holds = blocks
            .iter()
            .filter_map(|(at, block)| {
                let kind: String = fact(block, "IdType").unwrap_or_default();
                let label: String = fact(block, "IdLabel").unwrap_or_default();
                // The whole stick has no kind when there are partitions, and
                // neither has a partition that only holds others.
                let part = disks.facts(at, "Partition");
                let empty = part.is_none_or(|part| fact(part, "IsContainer").unwrap_or(false));
                (!(kind.is_empty() && empty)).then(|| describe(&label, &kind))
            })
            .collect();
        drives.push(Drive {
            name: format!("{} {}", text("Vendor"), text("Model"))
                .trim()
                .to_owned(),
            serial: text("Serial"),
            // The place, and when the drive and the card in it came.
            session: format!(
                "{} {} {}",
                number(whole, "DeviceNumber"),
                number(drive, "TimeDetected"),
                number(drive, "TimeMediaDetected")
            ),
            size: fact(whole, "Size").unwrap_or(0),
            read_only: fact(whole, "ReadOnly").unwrap_or(false),
            id: device,
            holds,
        });
    }
    Ok(drives)
}

fn find(disks: &Disks, drive: &Drive) -> Result<(OwnedObjectPath, OwnedObjectPath), String> {
    disks
        .objects
        .keys()
        .find(|at| {
            disks.facts(at, "Partition").is_none()
                && disks
                    .facts(at, "Block")
                    .is_some_and(|block| path(block, "Device") == drive.id)
        })
        .and_then(|at| Some((at.clone(), fact(disks.facts(at, "Block")?, "Drive")?)))
        .ok_or_else(|| "The stick is gone. Plug it in and choose it again.".into())
}

pub fn open(found: &Found, write: bool) -> Result<Stick, String> {
    let drive = &found.drive;
    let direct = OFlags::DIRECT | OFlags::CLOEXEC;
    // The question for the password comes here, before anything changes.
    let first = ask(drive, "r", direct)?;
    if !write {
        return Ok(first);
    }
    // The system does not give the place of an open stick to another one, so
    // what follows is about this stick.
    let disks = Disks::read()?;
    let (_, whole) = find(&disks, drive)?;
    disks.unmount(&whole)?;
    // Fails when somebody else still uses the stick.
    ask(drive, "rw", direct | OFlags::EXCL)
}

/// Opens the stick and looks whether it is the right one.
fn ask(drive: &Drive, mode: &str, flags: OFlags) -> Result<Stick, String> {
    let disks = Disks::read()?;
    let (block, _) = find(&disks, drive)?;
    let options = Options::from([("flags", Value::from(flags.bits() as i32))]);
    let answer = disks
        .bus
        .call_method(
            Some(SERVICE),
            &block,
            Some("org.freedesktop.UDisks2.Block"),
            "OpenDevice",
            &(mode, options),
        )
        .map_err(busy)?;
    let fd: zbus::zvariant::OwnedFd = answer.body().deserialize().map_err(busy)?;
    let mut file = File::from(OwnedFd::from(fd));
    let unreadable = |error| format!("The stick cannot be read ({error}).");
    let size = file.seek(SeekFrom::End(0)).map_err(unreadable)?;
    let number = file.metadata().map_err(unreadable)?.rdev();
    still(drive)?;
    let place = drive.session.split(' ').next();
    if size != drive.size || place != Some(number.to_string().as_str()) {
        return Err(CHANGED.into());
    }
    Ok(Stick {
        file,
        size,
        _hold: Vec::new(),
    })
}

/// Makes it safe to pull the stick out. Says whether that worked.
pub fn finish(drive: &Drive) -> bool {
    // The system looks at the new partitions first and may open them.
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(700));
        let Ok(disks) = Disks::read() else {
            return false;
        };
        let Ok((_, whole)) = find(&disks, drive) else {
            return true;
        };
        let way = match disks
            .facts(&whole, "Drive")
            .and_then(|facts| fact(facts, "CanPowerOff"))
        {
            Some(true) => "PowerOff",
            _ => "Eject",
        };
        if disks.unmount(&whole).is_ok() && disks.call(&whole, "Drive", way, Options::new()).is_ok()
        {
            return true;
        }
    }
    false
}

/// A list of drives for tests, with files in place of sticks.
#[cfg(test)]
pub mod stand_in {
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, Mutex, MutexGuard};

    use zbus::blocking::connection::Builder;
    use zbus::zvariant::Fd;

    use super::*;

    static BUS: Mutex<Option<Connection>> = Mutex::new(None);
    static ONE: Mutex<()> = Mutex::new(());

    /// What the system says instead of the real one, as long as there is one.
    pub fn connection() -> Option<Connection> {
        BUS.lock().unwrap().clone()
    }

    #[derive(Clone)]
    pub struct Fake {
        pub file: std::path::PathBuf,
        /// What is known about the drive, the whole block and its partitions.
        pub drive: Vec<(&'static str, Value<'static>)>,
        pub block: Vec<(&'static str, Value<'static>)>,
        pub partitions: Vec<Vec<(&'static str, Value<'static>)>>,
    }

    impl Fake {
        pub fn new(file: &Path, serial: &str) -> Self {
            assert!(file.is_file(), "tests never open a real stick");
            Self {
                file: file.to_owned(),
                drive: vec![
                    ("ConnectionBus", "usb".into()),
                    ("Vendor", "Good".into()),
                    ("Model", "Stick".into()),
                    ("Serial", serial.to_owned().into()),
                    ("TimeDetected", 5_u64.into()),
                ],
                block: vec![("Size", file.metadata().unwrap().len().into())],
                partitions: vec![],
            }
        }
    }

    /// What happened to the drives, and what is to happen.
    #[derive(Default)]
    pub struct State {
        pub sticks: Vec<Fake>,
        /// These take the place of the ones above while a password is asked
        /// for, the first or the second time.
        pub swap: Option<(usize, Vec<Fake>)>,
        pub opened: Vec<String>,
        pub unmounted: usize,
    }

    pub struct System {
        pub state: Arc<Mutex<State>>,
        _server: Connection,
        _one: MutexGuard<'static, ()>,
    }

    impl System {
        pub fn start(sticks: Vec<Fake>) -> Self {
            let one = ONE.lock().unwrap_or_else(|error| error.into_inner());
            let state = Arc::new(Mutex::new(State {
                sticks,
                ..Default::default()
            }));
            let (here, there) = UnixStream::pair().unwrap();
            let objects = Objects_(state.clone());
            let mut server = Builder::async_io_unix_stream(there)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at("/org/freedesktop/UDisks2", objects)
                .unwrap();
            for at in 0..4 {
                let path = place("block_devices", at);
                server = server
                    .serve_at(path.clone(), Block(state.clone(), at))
                    .unwrap()
                    .serve_at(path, Filesystem(state.clone()))
                    .unwrap();
            }
            let server = std::thread::spawn(move || server.build().unwrap());
            let client = Builder::async_io_unix_stream(here).p2p().build().unwrap();
            *BUS.lock().unwrap() = Some(client);
            Self {
                state,
                _server: server.join().unwrap(),
                _one: one,
            }
        }
    }

    impl Drop for System {
        fn drop(&mut self) {
            *BUS.lock().unwrap() = None;
        }
    }

    fn place(kind: &str, at: usize) -> String {
        format!("/org/freedesktop/UDisks2/{kind}/{at}")
    }

    fn facts(list: &[(&str, Value<'static>)]) -> Facts {
        list.iter()
            .map(|(name, value)| ((*name).to_owned(), value.try_to_owned().unwrap()))
            .collect()
    }

    struct Objects_(Arc<Mutex<State>>);

    #[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
    impl Objects_ {
        fn get_managed_objects(&self) -> Objects {
            let mut objects = Objects::new();
            let object = |path: &str| OwnedObjectPath::try_from(path).unwrap();
            for (at, stick) in self.0.lock().unwrap().sticks.iter().enumerate() {
                let drive = object(&place("drives", at));
                let block = |name: String, known: &[(&str, Value<'static>)]| {
                    let mut known = facts(known);
                    let device = [name.as_bytes(), &[0]].concat();
                    let own = [
                        ("Device", Value::from(device)),
                        ("Drive", Value::from(drive.clone().into_inner())),
                    ];
                    known.extend(facts(&own));
                    known
                };
                let part = |name: &str| format!("{SERVICE}.{name}");
                let known = HashMap::from([(part("Drive"), facts(&stick.drive))]);
                objects.insert(drive.clone(), known);
                let whole = HashMap::from([
                    (part("Block"), block(format!("/none/sd{at}"), &stick.block)),
                    (
                        part("Filesystem"),
                        facts(&[("MountPoints", vec![b"/media/x\0".to_vec()].into())]),
                    ),
                ]);
                objects.insert(object(&place("block_devices", at)), whole);
                for (number, partition) in stick.partitions.iter().enumerate() {
                    let name = format!("/none/sd{at}p{number}");
                    let known = HashMap::from([
                        (part("Block"), block(name, partition)),
                        (part("Partition"), Facts::new()),
                    ]);
                    let path = format!("{}p{number}", place("block_devices", at));
                    objects.insert(object(&path), known);
                }
            }
            objects
        }
    }

    struct Block(Arc<Mutex<State>>, usize);

    #[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
    impl Block {
        fn open_device(&self, mode: &str, _options: Facts) -> Fd<'static> {
            let mut state = self.0.lock().unwrap();
            state.opened.push(mode.to_owned());
            if let Some((time, _)) = state.swap
                && time == state.opened.len()
            {
                state.sticks = state.swap.take().unwrap().1;
            }
            let file = File::options()
                .read(true)
                .write(mode == "rw")
                .open(&state.sticks[self.1].file)
                .unwrap();
            assert!(file.metadata().unwrap().is_file());
            OwnedFd::from(file).into()
        }
    }

    struct Filesystem(Arc<Mutex<State>>);

    #[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
    impl Filesystem {
        fn unmount(&self, _options: Facts) {
            self.0.lock().unwrap().unmounted += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::stand_in::{Fake, System};
    use super::*;
    use crate::drives;
    use crate::stick::Control;

    /// A file in place of a stick, with something to lose on it.
    fn file(size: u64) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(size).unwrap();
        file
    }

    #[test]
    fn a_stick_that_was_swapped_is_not_touched() {
        let (one, other) = (file(8 << 20), file(8 << 20));
        let large = file(300_000_000_000);
        let chosen = Fake::new(one.path(), "A");
        let with = |of_drive, name, value: Value<'static>| {
            let mut fake = Fake::new(other.path(), "A");
            let list = if of_drive {
                &mut fake.drive
            } else {
                &mut fake.block
            };
            list.retain(|(known, _)| *known != name);
            list.push((name, value));
            fake
        };
        // The list still tells about the old one here, but that is not open.
        let late = Fake {
            block: chosen.block.clone(),
            ..Fake::new(large.path(), "A")
        };
        let others = [
            ("serial", with(true, "Serial", "B".into())),
            ("name", with(true, "Model", "Disk".into())),
            // One without a serial of its own, and another card in a reader.
            ("time", with(true, "TimeDetected", 9_u64.into())),
            ("card", with(true, "TimeMediaDetected", 9_u64.into())),
            ("number", with(false, "DeviceNumber", 2065_u64.into())),
            ("system disk", with(false, "HintSystem", true.into())),
            ("large disk", Fake::new(large.path(), "A")),
            ("size of the open one", late),
        ];
        for (what, other) in others {
            for time in [1, 2] {
                let system = System::start(vec![chosen.clone()]);
                let drive = drives::list().unwrap().remove(0);
                system.state.lock().unwrap().swap = Some((time, vec![other.clone()]));
                let found = drives::find(&drive, true).unwrap();
                let Err(said) = drives::open(&found, true) else {
                    panic!("{what} was not noticed");
                };
                assert_eq!(said, CHANGED, "{what}");
                let state = system.state.lock().unwrap();
                assert_eq!((state.opened.len(), state.unmounted), (time, time - 1));
            }
        }
    }

    #[test]
    fn memory_that_is_built_in_is_not_offered() {
        let one = file(8 << 20);
        let kind = |bus: &'static str, removable: bool| {
            let mut fake = Fake::new(one.path(), bus);
            fake.drive.retain(|(name, _)| *name != "ConnectionBus");
            fake.drive.push(("ConnectionBus", bus.into()));
            fake.drive.push(("Removable", removable.into()));
            let _system = System::start(vec![fake]);
            drives::list().unwrap().len()
        };
        // The second is the card reader of a laptop.
        assert_eq!((kind("sdio", false), kind("sdio", true)), (0, 1));
        assert_eq!((kind("usb", true), kind("", false)), (1, 0));
    }

    #[test]
    fn everything_on_a_stick_is_named() {
        let one = file(8 << 20);
        let mut stick = Fake::new(one.path(), "A");
        let _system = System::start(vec![stick.clone()]);
        assert!(drives::list().unwrap()[0].holds.is_empty());
        drop(_system);
        stick.partitions = vec![
            vec![("IdType", "exfat".into()), ("IdLabel", "Photos".into())],
            vec![("IdType", "LVM2_member".into()), ("IdUsage", "raid".into())],
            vec![],
        ];
        let _system = System::start(vec![stick]);
        let holds = &drives::list().unwrap()[0].holds;
        assert_eq!(holds[..], ["Photos (exfat)", "LVM2_member", "unknown"]);
    }

    #[test]
    fn the_chosen_stick_is_opened() {
        let one = file(8 << 20);
        let system = System::start(vec![Fake::new(one.path(), "A")]);
        let drive = drives::list().unwrap().remove(0);
        let found = drives::find(&drive, true).unwrap();
        let stick = drives::open(&found, true).unwrap();
        let state = system.state.lock().unwrap();
        // First only to look, then for itself alone.
        assert_eq!(state.opened, ["r", "rw"]);
        assert_eq!((state.unmounted, stick.size), (1, 8 << 20));
        drop(state);
        let image = Box::new(std::io::repeat(1).take(1 << 20));
        stick
            .write(image, Some(1 << 20), true, &Control::default())
            .unwrap();
        // It was swapped while another stick was asked for.
        system.state.lock().unwrap().sticks = vec![Fake::new(one.path(), "B")];
        assert!(drives::open(&found, true).is_err());
        assert!(drives::find(&drive, true).is_err());
        assert_eq!(system.state.lock().unwrap().opened.len(), 2);
    }
}
