//! Windows: anybody can look at the drives, but only an administrator can
//! write to one. So this app starts itself once more with that right. That
//! copy only opens the stick it was told about, hands it over and ends.

use std::ffi::{OsStr, c_void};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_CANCELLED, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeFileBackedVirtual, BusTypeUsb, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW,
    FindVolumeClose, GetLogicalDrives, GetVolumeInformationW, PIPE_ACCESS_INBOUND,
    SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY_EX, DRIVE_LAYOUT_INFORMATION_EX, FSCTL_ALLOW_EXTENDED_DASD_IO,
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, GET_LENGTH_INFORMATION,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_LENGTH_INFO,
    IOCTL_DISK_IS_WRITABLE, IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_CHECK_VERIFY2,
    IOCTL_STORAGE_EJECT_MEDIA, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, PropertyStandardQuery,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessId, INFINITE, OpenProcess,
    PROCESS_DUP_HANDLE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::{CHANGED, Drive, Found, describe, still};
use crate::stick::Stick;

const DISKS: u32 = 64;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Opens a disk or a volume. Without rights it can only be asked about.
fn device(path: &str, read: bool, write: bool, flags: u32) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(flags);
    if read || write {
        options.read(true).write(write);
    } else {
        options.access_mode(0);
    }
    options.open(path)
}

fn control(file: &File, code: u32) -> bool {
    let mut read = 0;
    // SAFETY: these codes take and give nothing.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            null(),
            0,
            null_mut(),
            0,
            &mut read,
            null_mut(),
        ) != 0
    }
}

/// Asks a device for one fixed answer.
fn ask<T: Copy>(file: &File, code: u32) -> Option<T> {
    let mut read = 0;
    // SAFETY: only used with plain structures of numbers, where all zeros is
    // allowed, and the size says how much room there is.
    unsafe {
        let mut answer: T = zeroed();
        let room = size_of::<T>() as u32;
        (DeviceIoControl(
            file.as_raw_handle(),
            code,
            null(),
            0,
            (&raw mut answer).cast(),
            room,
            &mut read,
            null_mut(),
        ) != 0)
            .then_some(answer)
    }
}

/// The kind of connection, whether it can be taken out, the name and the
/// serial number.
fn about(file: &File) -> Option<(i32, bool, String, String)> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // Numbers of 8 bytes, so the answer starts where it has to.
    let mut answer = [0_u64; 512];
    let mut read = 0;
    // SAFETY: the sizes say how much room there is, and the answer is only
    // looked at when it is long enough.
    let found = unsafe {
        let room = size_of_val(&answer) as u32;
        let (from, len) = (
            (&raw const query).cast::<c_void>(),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
        );
        if DeviceIoControl(
            file.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            from,
            len,
            answer.as_mut_ptr().cast(),
            room,
            &mut read,
            null_mut(),
        ) == 0
            || (read as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>()
        {
            return None;
        }
        *answer.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>()
    };
    let bytes: Vec<u8> = answer
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .take(read as usize)
        .collect();
    let text = |at: u32| {
        let bytes = bytes
            .get(at as usize..)
            .filter(|_| at > 0)
            .unwrap_or_default();
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
    };
    let name = format!(
        "{} {}",
        text(found.VendorIdOffset),
        text(found.ProductIdOffset)
    )
    .trim()
    .to_owned();
    Some((
        found.BusType,
        found.RemovableMedia,
        name,
        text(found.SerialNumberOffset),
    ))
}

/// Every volume with the disk it is on, also those without a letter.
fn volumes() -> Vec<(String, u32)> {
    let mut found = Vec::new();
    let mut name = [0_u16; 64];
    // SAFETY: the length says how much room there is, and the search is
    // closed at the end.
    unsafe {
        let search = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
        if search == INVALID_HANDLE_VALUE {
            return found;
        }
        loop {
            let end = name
                .iter()
                .position(|letter| *letter == 0)
                .unwrap_or(name.len());
            let path = String::from_utf16_lossy(&name[..end]);
            let path = path.trim_end_matches('\\').to_owned();
            if let Some(number) = disk_of(&path) {
                found.push((path, number));
            }
            if FindNextVolumeW(search, name.as_mut_ptr(), name.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(search);
    }
    found
}

fn disk_of(volume: &str) -> Option<u32> {
    Some(number_of(&device(volume, false, false, 0).ok()?)?.0)
}

/// The numbers of the disk and the partition that this is. None when it was
/// pulled out.
fn number_of(file: &File) -> Option<(u32, u32)> {
    const DISK: u32 = 7;
    let number: STORAGE_DEVICE_NUMBER = ask(file, IOCTL_STORAGE_GET_DEVICE_NUMBER)?;
    (number.DeviceType == DISK).then_some((number.DeviceNumber, number.PartitionNumber))
}

/// The number and the kind of each partition. Windows gives no letter to the
/// ones it does not know.
fn partitions(file: &File) -> Vec<(u32, String)> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Layout {
        first: DRIVE_LAYOUT_INFORMATION_EX,
        more: [PARTITION_INFORMATION_EX; 127],
    }
    let Some(layout) = ask::<Layout>(file, IOCTL_DISK_GET_DRIVE_LAYOUT_EX) else {
        return Vec::new();
    };
    layout
        .first
        .PartitionEntry
        .iter()
        .chain(&layout.more)
        .take(layout.first.PartitionCount as usize)
        .filter(|entry| entry.PartitionNumber > 0 && entry.PartitionLength > 0)
        .filter_map(|entry| {
            // SAFETY: the style says which of the two it is, and both are
            // only numbers.
            let kind = unsafe {
                match entry.PartitionStyle {
                    PARTITION_STYLE_MBR => u32::from(entry.Anonymous.Mbr.PartitionType),
                    PARTITION_STYLE_GPT => entry.Anonymous.Gpt.PartitionType.data1,
                    _ => return None,
                }
            };
            Some((entry.PartitionNumber, kind_of(kind)))
        })
        .collect()
}

/// What a partition is for, by its number in the list of partitions or by the
/// start of its long number in the newer kind of list.
fn kind_of(number: u32) -> String {
    match number {
        0x83 | 0x0FC6_3DAF => "Linux".into(),
        0x8E | 0xE6D6_D379 => "Linux LVM".into(),
        0xFD | 0xA19D_880F => "Linux RAID".into(),
        0xAF | 0x4846_5300 | 0x7C34_57EF => "Mac".into(),
        0xEF | 0xC12A_7328 => "EFI".into(),
        _ => format!("kind {number:X}"),
    }
}

fn size_of_disk(file: &File) -> u64 {
    ask::<DISK_GEOMETRY_EX>(file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX)
        .map_or(0, |facts| facts.DiskSize as u64)
}

/// Whether an open disk is this one. The disk itself is asked.
fn is(file: &File, drive: &Drive) -> bool {
    number_of(file).is_some_and(|(number, _)| number.to_string() == drive.id)
        && size_of_disk(file) == drive.size
        && about(file)
            .is_some_and(|(_, _, name, serial)| (&name, &serial) == (&drive.name, &drive.serial))
}

/// A second look at the stick, open from before the question for permission
/// until after it. It needs no rights. Many sticks have no serial number, but
/// this one stops answering when its stick is pulled out, and two sticks never
/// have the same number at once.
pub struct Watch {
    file: File,
    /// How often the card in a reader was changed.
    changes: Option<u32>,
}

impl Watch {
    pub fn new(drive: &Drive) -> Result<Self, String> {
        let path = format!(r"\\.\PhysicalDrive{}", drive.id);
        let file = device(&path, false, false, 0).map_err(refused)?;
        let changes = ask(&file, IOCTL_STORAGE_CHECK_VERIFY2);
        let watch = Self { file, changes };
        watch.same(drive, &watch.file)?;
        Ok(watch)
    }

    /// Whether the stick was there all the time and is the one that is open.
    fn same(&self, drive: &Drive, open: &File) -> Result<(), String> {
        let changes: Option<u32> = ask(&self.file, IOCTL_STORAGE_CHECK_VERIFY2);
        if is(&self.file, drive) && changes == self.changes && is(open, drive) {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    }
}

// Some readers can block a geometry request for minutes. Keep at most one
// outstanding request per physical disk. Never use a late result on a later
// scan, since that disk number might already belong to another device.
type Probe = std::sync::Mutex<Option<std::thread::JoinHandle<()>>>;

fn probe<T: Send + 'static>(
    slot: &Probe,
    timeout: Duration,
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let mut previous = slot.lock().ok()?;
    if previous.as_ref().is_some_and(|job| !job.is_finished()) {
        return None;
    }
    let (send, receive) = std::sync::mpsc::channel();
    let job = std::thread::Builder::new()
        .spawn(move || {
            let _ = send.send(read());
        })
        .ok()?;
    match receive.recv_timeout(timeout) {
        Ok(value) => {
            *previous = None;
            Some(value)
        }
        Err(_) => {
            *previous = Some(job);
            None
        }
    }
}

pub fn list() -> Result<Vec<Drive>, String> {
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let needed = disk_of(&format!(r"\\.\{system}"))
        .ok_or("The system's own disk was not found, so no drive is shown.")?;
    // SAFETY: only returns a number.
    let letters = unsafe { GetLogicalDrives() };
    let letters: Vec<(char, (u32, u32))> = ('A'..='Z')
        .enumerate()
        .filter(|(at, _)| letters & (1 << at) != 0)
        .filter_map(|(_, letter)| {
            let volume = device(&format!(r"\\.\{letter}:"), false, false, 0).ok()?;
            Some((letter, number_of(&volume)?))
        })
        .collect();
    let mut drives = Vec::new();
    for number in (0..DISKS).filter(|number| *number != needed) {
        let Ok(file) = device(&format!(r"\\.\PhysicalDrive{number}"), false, false, 0) else {
            continue;
        };
        let Some((bus, removable, name, serial)) = about(&file) else {
            continue;
        };
        // A card in a reader is removable. Memory that is built in is not.
        // The tests use a disk that is made of a file.
        let made_of_a_file = cfg!(test) && bus == BusTypeFileBackedVirtual;
        if !(removable || bus == BusTypeUsb || made_of_a_file) {
            continue;
        }
        static PROBES: [Probe; DISKS as usize] = [const { Probe::new(None) }; DISKS as usize];
        let Some((file, size)) = probe(
            &PROBES[number as usize],
            Duration::from_secs(2),
            move || {
                let size = size_of_disk(&file);
                (file, size)
            },
        ) else {
            continue;
        };
        if size == 0 {
            continue;
        }
        let named: Vec<(char, u32)> = letters
            .iter()
            .filter(|(_, (disk, _))| *disk == number)
            .map(|(letter, (_, part))| (*letter, *part))
            .collect();
        let others = partitions(&file)
            .into_iter()
            .filter(|(part, _)| !named.iter().any(|(_, known)| known == part))
            .map(|(_, kind)| describe("", &kind));
        let holds = named
            .iter()
            .map(|(letter, _)| {
                let (label, kind) = volume(*letter);
                describe(format!("{label} {letter}:").trim(), &kind)
            })
            .chain(others);
        drives.push(Drive {
            id: number.to_string(),
            name,
            serial,
            session: String::new(),
            size,
            holds: holds.collect(),
            read_only: false,
        });
    }
    Ok(drives)
}

/// The name of a volume and the kind of its file system.
fn volume(letter: char) -> (String, String) {
    let (mut name, mut kind) = ([0_u16; 64], [0_u16; 64]);
    // SAFETY: the lengths say how much room there is, the rest is not wanted.
    // Without an answer both stay empty.
    unsafe {
        GetVolumeInformationW(
            wide(format!(r"{letter}:\")).as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
            null_mut(),
            null_mut(),
            null_mut(),
            kind.as_mut_ptr(),
            kind.len() as u32,
        );
    }
    let text = |wide: &[u16]| {
        let end = wide.iter().position(|letter| *letter == 0).unwrap_or(0);
        String::from_utf16_lossy(&wide[..end])
    };
    (text(&name), text(&kind))
}

fn physical(drive: &Drive, write: bool) -> std::io::Result<File> {
    device(
        &format!(r"\\.\PhysicalDrive{}", drive.id),
        true,
        write,
        FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
    )
}

/// Locks everything that is on an open disk.
fn lock(drive: &Drive, file: &File) -> Result<Vec<File>, String> {
    let mut hold = Vec::new();
    for (path, _) in volumes()
        .into_iter()
        .filter(|(_, disk)| disk.to_string() == drive.id)
    {
        let volume = device(&path, true, true, 0).map_err(refused)?;
        control(&volume, FSCTL_ALLOW_EXTENDED_DASD_IO);
        // Explorer and virus scanners let go after a moment.
        let locked = (0..40).any(|_| {
            control(&volume, FSCTL_LOCK_VOLUME) || {
                std::thread::sleep(Duration::from_millis(100));
                false
            }
        });
        if !locked {
            return Err(
                "The stick is in use. Close the files and windows that use it, then try again."
                    .into(),
            );
        }
        control(&volume, FSCTL_DISMOUNT_VOLUME);
        hold.push(volume);
    }
    if !control(file, IOCTL_DISK_IS_WRITABLE) {
        return Err("The stick is locked. Look for a small switch on its side.".into());
    }
    Ok(hold)
}

fn refused(error: std::io::Error) -> String {
    format!("Windows did not open the stick ({error}).")
}

pub fn open(found: &Found, write: bool) -> Result<Stick, String> {
    let drive = &found.drive;
    let (file, hold) = match physical(drive, write) {
        // This app was started by an administrator.
        Ok(file) => {
            found.watch.same(drive, &file)?;
            let hold = if write { lock(drive, &file)? } else { vec![] };
            (file, hold)
        }
        Err(error) if error.kind() == ErrorKind::PermissionDenied => borrow(drive, write)?,
        Err(error) => return Err(refused(error)),
    };
    // Sticks can be swapped while the question for permission is there.
    found.watch.same(drive, &file)?;
    still(drive)?;
    let length: GET_LENGTH_INFORMATION =
        ask(&file, IOCTL_DISK_GET_LENGTH_INFO).ok_or("The size of the stick is not known.")?;
    Ok(Stick {
        file,
        size: length.Length as u64,
        _hold: hold,
    })
}

/// What the helper has to know about the stick. The texts are written as
/// numbers, because a stick can have anything in its name.
fn told(drive: &Drive) -> String {
    let safe = |text: &str| {
        text.bytes().fold(String::from("x"), |mut safe, byte| {
            safe += &format!("{byte:02x}");
            safe
        })
    };
    let (name, serial) = (safe(&drive.name), safe(&drive.serial));
    format!("{} {} {name} {serial}", drive.id, drive.size)
}

/// Starts the helper and takes what it opened.
fn borrow(drive: &Drive, write: bool) -> Result<(File, Vec<File>), String> {
    let failed = || {
        format!(
            "The question for permission could not be shown ({}).",
            std::io::Error::last_os_error()
        )
    };
    let name = format!(
        r"\\.\pipe\bootwiz-{:08x}{:08x}",
        crate::layout::new_id(),
        crate::layout::new_id()
    );
    // SAFETY: the name ends with a zero, and the result is checked.
    let pipe = unsafe {
        CreateNamedPipeW(
            wide(&name).as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            null(),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(failed());
    }
    // SAFETY: the pipe was just made and belongs to nobody else.
    let mut pipe = unsafe { File::from_raw_handle(pipe) };
    let app = std::env::current_exe().map_err(|error| error.to_string())?;
    // SAFETY: only returns a number.
    let own = unsafe { GetCurrentProcessId() };
    let words = format!(
        "--open {} {own} {name} {}",
        if write { "write" } else { "read" },
        told(drive)
    );
    let (verb, app, words) = (wide("runas"), wide(app), wide(words));
    // SAFETY: all text ends with a zero and lives until the call is over.
    let helper = unsafe {
        let mut start: SHELLEXECUTEINFOW = zeroed();
        start.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        start.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        start.lpVerb = verb.as_ptr();
        start.lpFile = app.as_ptr();
        start.lpParameters = words.as_ptr();
        start.nShow = SW_HIDE;
        if ShellExecuteExW(&mut start) == 0 || start.hProcess.is_null() {
            return Err(if GetLastError() == ERROR_CANCELLED {
                "You said no, so nothing was changed.".into()
            } else {
                failed()
            });
        }
        OwnedHandle::from_raw_handle(start.hProcess)
    };
    let raw = pipe.as_raw_handle() as usize;
    let said = std::thread::spawn(move || {
        let (mut text, mut client) = (String::new(), 0);
        // SAFETY: the pipe is open as long as this runs.
        unsafe {
            ConnectNamedPipe(raw as HANDLE, null_mut());
            GetNamedPipeClientProcessId(raw as HANDLE, &mut client);
        }
        let _ = pipe.read_to_string(&mut text);
        (client, text)
    });
    // SAFETY: the process is open.
    let helper_id = unsafe {
        WaitForSingleObject(helper.as_raw_handle(), INFINITE);
        GetProcessId(helper.as_raw_handle())
    };
    if !said.is_finished() {
        // Frees the thread when the helper never spoke.
        std::thread::sleep(Duration::from_millis(200));
        let _ = OpenOptions::new().write(true).open(&name);
    }
    let (client, text) = said.join().map_err(|_| failed())?;
    // Another program could have answered in its place.
    if client != helper_id {
        return Err("The stick was not opened, so nothing was changed.".into());
    }
    let numbers = text
        .strip_prefix("open ")
        .ok_or_else(|| match text.trim() {
            "" => "The stick was not opened, so nothing was changed.".to_owned(),
            said => said.to_owned(),
        })?;
    let mut files = numbers
        .split_whitespace()
        .filter_map(|number| number.parse::<usize>().ok())
        // SAFETY: the helper made these for this process, and nobody else
        // here knows them.
        .map(|number| unsafe { File::from_raw_handle(number as HANDLE) });
    let file = files.next().ok_or_else(failed)?;
    Ok((file, files.collect()))
}

/// The copy with the rights of an administrator: opens the stick, gives it to
/// the one who asked, and ends.
pub fn helper(words: &[String]) {
    let [mode, asker, pipe, stick @ ..] = words else {
        return;
    };
    let answer =
        open_for(&stick.join(" "), mode == "write", asker).unwrap_or_else(|problem| problem);
    if pipe.starts_with(r"\\.\pipe\bootwiz-")
        && let Ok(mut pipe) = OpenOptions::new()
            .write(true)
            // The other side may see who this is, but not act as it.
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(pipe)
    {
        let _ = pipe.write_all(answer.as_bytes());
    }
}

fn open_for(stick: &str, write: bool, asker: &str) -> Result<String, String> {
    // Only what the list offers can be opened, never the disk of the system.
    // Without the size, the name and the serial number nothing is the same.
    let drive = super::list()?
        .into_iter()
        .find(|drive| told(drive) == stick)
        .ok_or(CHANGED)?;
    let asker: u32 = asker.parse().map_err(|_| "Nobody asked.")?;
    let file = physical(&drive, write).map_err(refused)?;
    if !is(&file, &drive) {
        return Err(CHANGED.into());
    }
    let hold = if write { lock(&drive, &file)? } else { vec![] };
    let mut answer = String::from("open");
    // SAFETY: the result is checked, and closed at the end.
    let asker = unsafe {
        let process = OpenProcess(PROCESS_DUP_HANDLE, 0, asker);
        if process.is_null() {
            return Err(refused(std::io::Error::last_os_error()));
        }
        OwnedHandle::from_raw_handle(process)
    };
    for file in [&file].into_iter().chain(&hold) {
        let mut theirs = null_mut();
        // SAFETY: all handles are open.
        let done = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                file.as_raw_handle(),
                asker.as_raw_handle(),
                &mut theirs,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if done == 0 {
            return Err(refused(std::io::Error::last_os_error()));
        }
        answer += &format!(" {}", theirs as usize);
    }
    Ok(answer)
}

/// Windows keeps the old partitions in mind until it is asked to look again.
/// Says whether the stick is still there.
pub fn look_again(drive: &Drive) -> bool {
    let file = device(&format!(r"\\.\PhysicalDrive{}", drive.id), false, false, 0);
    file.map(|file| control(&file, IOCTL_DISK_UPDATE_PROPERTIES))
        .is_ok()
}

pub fn finish(drive: &Drive) -> bool {
    std::thread::sleep(Duration::from_secs(2));
    // A volume with a letter can be ejected without special rights.
    let number = drive.id.parse().ok();
    ('A'..='Z')
        .map(|letter| format!(r"\\.\{letter}:"))
        .filter(|path| number.is_some() && disk_of(path) == number)
        .filter_map(|path| device(&path, true, false, 0).ok())
        .any(|volume| {
            control(&volume, FSCTL_LOCK_VOLUME)
                && control(&volume, FSCTL_DISMOUNT_VOLUME)
                && control(&volume, IOCTL_STORAGE_EJECT_MEDIA)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_reader_does_not_block_or_supply_a_later_scan() {
        let first = Probe::new(None);
        let other = Probe::new(None);
        let (send, wait) = std::sync::mpsc::channel();
        let limit = Duration::from_secs(2);
        assert_eq!(
            probe(&first, Duration::ZERO, move || wait.recv().unwrap()),
            None
        );
        assert_eq!(probe(&first, limit, || 2), None);
        assert_eq!(probe(&other, limit, || 3), Some(3));
        send.send(1).unwrap();
        first.lock().unwrap().take().unwrap().join().unwrap();
        assert_eq!(probe(&first, limit, || 4), Some(4));
    }

    /// Nothing is opened here, because no disk is asked for in full.
    #[test]
    fn the_helper_wants_to_know_the_whole_stick() {
        let mut drive = Drive {
            id: "1".into(),
            name: "A \"b\" --open".into(),
            serial: String::new(),
            session: String::new(),
            size: 8,
            holds: vec![],
            read_only: false,
        };
        let one = told(&drive);
        assert_eq!(one, "1 8 x4120226222202d2d6f70656e x");
        drive.serial = "7".into();
        assert_ne!(told(&drive), one);
        for less in ["", "0", "1", "1 8", "1 8 x"] {
            assert!(open_for(less, true, "0").is_err(), "{less}");
        }
    }
}
