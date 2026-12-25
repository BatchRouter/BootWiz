//! Linux: UDisks2 knows the drives and opens them after asking for a password.
//! This app itself never runs as root.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::os::fd::OwnedFd;
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::Drive;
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
        let bus = Connection::system().map_err(missing)?;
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
        if flag("Optical") || !(matches!(bus.as_str(), "usb" | "sdio") || flag("Removable")) {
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
        let text = |name| {
            fact::<String>(drive, name)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let holds = blocks
            .iter()
            .filter(|(at, block)| {
                disks.facts(at, "Filesystem").is_some()
                    || fact::<String>(block, "IdUsage").as_deref() == Some("crypto")
            })
            .map(|(_, block)| {
                let label: String = fact(block, "IdLabel").unwrap_or_default();
                if label.is_empty() {
                    fact::<String>(block, "IdType").unwrap_or_default()
                } else {
                    label
                }
            })
            .collect();
        drives.push(Drive {
            name: format!("{} {}", text("Vendor"), text("Model"))
                .trim()
                .to_owned(),
            serial: text("Serial"),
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

pub fn open(drive: &Drive, write: bool) -> Result<Stick, String> {
    let disks = Disks::read()?;
    let (block, whole) = find(&disks, drive)?;
    let mode = if write { "rw" } else { "r" };
    let mut flags = rustix::fs::OFlags::DIRECT | rustix::fs::OFlags::CLOEXEC;
    if write {
        disks.unmount(&whole)?;
        // Fails when somebody else still uses the stick.
        flags |= rustix::fs::OFlags::EXCL;
    }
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
    let size = file
        .seek(SeekFrom::End(0))
        .map_err(|error| format!("The stick cannot be read ({error})."))?;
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
