//! Writing to a stick, reading it back and testing it. A stick is an open
//! file with a size. In tests it is a normal file.

use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::layout::{MIB, SECTOR, read_exact_at};

const CHUNK: usize = 4 * MIB as usize;
const PAGE: usize = 4096;

pub struct Stick {
    pub file: File,
    pub size: u64,
    /// Keeps the system away from the stick until this is gone.
    pub _hold: Vec<File>,
}

/// What the window and the work tell each other.
#[derive(Default)]
pub struct Control {
    pub stop: AtomicBool,
    pub pause: AtomicBool,
    /// The bytes that are done in this step, and all of them. 0 is unknown.
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// Reading back what was written.
    pub checking: AtomicBool,
}

impl Control {
    fn start(&self, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }

    /// Counts, waits while paused, and says whether to go on.
    fn go(&self, bytes: usize) -> Result<(), String> {
        self.done.fetch_add(bytes as u64, Relaxed);
        while self.pause.load(Relaxed) && !self.stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.stop.load(Relaxed) {
            Err(STOPPED.into())
        } else {
            Ok(())
        }
    }
}

pub const STOPPED: &str = "Stopped.";

/// Memory that starts at a full page. Without it the system would not write
/// straight to the stick.
struct Buffer(Vec<Page>);

#[derive(Clone)]
#[repr(C, align(4096))]
struct Page([u8; PAGE]);

impl Buffer {
    fn new() -> Self {
        Self(vec![Page([0; PAGE]); CHUNK / PAGE])
    }
}

impl Deref for Buffer {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: a page is nothing but its bytes, and they follow each other.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), self.0.len() * PAGE) }
    }
}

impl DerefMut for Buffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and every value of a byte is allowed.
        unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.0.len() * PAGE) }
    }
}

fn write_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        #[cfg(unix)]
        let wrote = std::os::unix::fs::FileExt::write_at(file, bytes, at);
        #[cfg(windows)]
        let wrote = std::os::windows::fs::FileExt::seek_write(file, bytes, at);
        match wrote {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => (bytes, at) = (&bytes[count..], at + count as u64),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Waits until everything is on the stick.
fn sync(file: &File) -> io::Result<()> {
    let result = file.sync_all();
    #[cfg(target_os = "macos")]
    if let Err(error) = &result {
        use rustix::fs::{FileType, fstat, fsync};
        use rustix::io::Errno;
        use rustix::ioctl::{NoArg, Opcode, ioctl, opcode};
        /// DKIOCSYNCHRONIZECACHE from sys/disk.h.
        const EMPTY_CACHE: Opcode = opcode::none(b'd', 22);
        let unknown = [Errno::NOTTY, Errno::NOTSUP, Errno::INVAL];
        if Errno::from_io_error(error).is_some_and(|error| unknown.contains(&error)) {
            // The way for files is not there for a raw disk, which has its own.
            fsync(file)?;
            let kind = FileType::from_raw_mode(fstat(file)?.st_mode);
            if matches!(kind, FileType::CharacterDevice | FileType::BlockDevice) {
                // SAFETY: this one takes and gives nothing.
                unsafe { ioctl(file, NoArg::<EMPTY_CACHE>::new())? };
            }
            return Ok(());
        }
    }
    result
}

fn trouble(what: &str, at: u64, error: &io::Error) -> String {
    format!(
        "{what} the stick failed at {} MB ({error}). It may be loose or worn out.",
        at / 1_000_000
    )
}

/// Fills the buffer as far as it goes.
fn fill(from: &mut dyn Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut len = 0;
    while len < buffer.len() {
        match from.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(read) => len += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(len)
}

type Sum = [u8; 32];

fn sum(bytes: &[u8]) -> Sum {
    Sha256::digest(bytes).into()
}

impl Stick {
    /// Writes all of `from`. `size` is how much that is, when it is known.
    ///
    /// The start, which makes a computer see partitions, is written last. A
    /// stick that was pulled out halfway looks empty and not finished.
    pub fn write(
        &self,
        from: Box<dyn Read + Send>,
        size: Option<u64>,
        check: bool,
        control: &Control,
    ) -> Result<(), String> {
        if size.is_some_and(|size| size > self.size) {
            return Err("The image is larger than the stick.".into());
        }
        control.checking.store(false, Relaxed);
        control.start(size.unwrap_or(0));
        // Stop may have been pressed while waiting for permission or preparing the image.
        control.go(0)?;
        self.wipe()?;
        let sums = self.pour(from, size, control)?;
        sync(&self.file).map_err(|error| trouble("Writing", 0, &error))?;
        if check {
            self.check(&sums, control)?;
        }
        Ok(())
    }

    /// Clears the start and the end, where the lists of partitions are.
    fn wipe(&self) -> Result<(), String> {
        let zeros = Buffer::new();
        let len = MIB.min(self.size);
        for at in [0, self.size - len] {
            write_at(&self.file, &zeros[..len as usize], at)
                .map_err(|error| trouble("Writing", at, &error))?;
        }
        Ok(())
    }

    fn pour(
        &self,
        mut from: Box<dyn Read + Send>,
        size: Option<u64>,
        control: &Control,
    ) -> Result<Vec<(usize, Sum)>, String> {
        let (full, ready) = mpsc::sync_channel::<io::Result<(Buffer, usize)>>(4);
        let (empty, free) = mpsc::channel();
        for _ in 0..6 {
            let _ = empty.send(Buffer::new());
        }
        std::thread::scope(|scope| {
            // Gone as soon as this ends. The thread would wait for it forever.
            let empty = empty;
            // Reading goes on while the stick writes.
            scope.spawn(move || {
                while let Ok(mut buffer) = free.recv() {
                    let read = fill(&mut *from, &mut buffer);
                    let last = !matches!(read, Ok(CHUNK));
                    if full.send(read.map(|len| (buffer, len))).is_err() || last {
                        break;
                    }
                }
            });
            let mut sums = Vec::new();
            let (mut first, mut at) = (None, 0);
            for part in ready {
                let (mut buffer, len) = part.map_err(|error| {
                    format!("The image could not be read ({error}). It may be damaged.")
                })?;
                if len == 0 {
                    break;
                }
                let whole = len.next_multiple_of(SECTOR as usize);
                if at + whole as u64 > self.size {
                    return Err("The image is larger than the stick.".into());
                }
                buffer[len..whole].fill(0);
                sums.push((whole, sum(&buffer[..whole])));
                if first.is_none() {
                    first = Some((buffer, whole));
                } else {
                    write_at(&self.file, &buffer[..whole], at)
                        .map_err(|error| trouble("Writing", at, &error))?;
                    let _ = empty.send(buffer);
                }
                at += whole as u64;
                control.go(len)?;
            }
            let (buffer, len) = first.ok_or("The image is empty.")?;
            // The file can have changed since it was chosen.
            if size.is_some_and(|size| size.next_multiple_of(SECTOR) != at) {
                return Err("The image is not as long as it should be. Choose it again.".into());
            }
            sync(&self.file).map_err(|error| trouble("Writing", at, &error))?;
            write_at(&self.file, &buffer[..len], 0)
                .map_err(|error| trouble("Writing", 0, &error))?;
            Ok(sums)
        })
    }

    fn check(&self, sums: &[(usize, Sum)], control: &Control) -> Result<(), String> {
        control.checking.store(true, Relaxed);
        control.start(sums.iter().map(|(len, _)| *len as u64).sum());
        let mut buffer = Buffer::new();
        let mut at = 0;
        for (len, wanted) in sums {
            let part = &mut buffer[..*len];
            read_exact_at(&self.file, part, at).map_err(|error| trouble("Reading", at, &error))?;
            if sum(part) != *wanted {
                return Err(format!(
                    "The stick did not keep what was written at {} MB. Do not trust it with your files.",
                    at / 1_000_000
                ));
            }
            at += *len as u64;
            control.go(*len)?;
        }
        Ok(())
    }

    /// Copies the first `len` bytes of the stick to a new file.
    pub fn save(&self, len: u64, to: &mut dyn Write, control: &Control) -> Result<(), String> {
        control.start(len);
        let mut buffer = Buffer::new();
        let mut at = 0;
        while at < len {
            let part = &mut buffer[..(len - at).min(CHUNK as u64) as usize];
            read_exact_at(&self.file, part, at).map_err(|error| trouble("Reading", at, &error))?;
            to.write_all(part)
                .map_err(|error| format!("The file could not be written ({error})."))?;
            at += part.len() as u64;
            control.go(part.len())?;
        }
        to.flush()
            .map_err(|error| format!("The file could not be written ({error})."))
    }

    /// How much of the stick is used: up to the end of the last partition.
    pub fn used(&self) -> Result<u64, String> {
        let mut buffer = Buffer::new();
        let first = &mut buffer[..PAGE];
        read_exact_at(&self.file, first, 0).map_err(|error| trouble("Reading", 0, &error))?;
        let marked = first[510..512] == [0x55, 0xAA];
        // The other list of partitions has a copy of itself at the very end.
        if !marked || &first[512..520] == b"EFI PART" {
            return Ok(self.size);
        }
        let number = |at: usize| {
            u64::from(u32::from_le_bytes([
                first[at],
                first[at + 1],
                first[at + 2],
                first[at + 3],
            ]))
        };
        let ends = (0..4)
            .map(|entry| 446 + entry * 16)
            .filter(|at| first[at + 4] != 0);
        let end = ends
            .map(|at| (number(at + 8) + number(at + 12)) * SECTOR)
            .max()
            .unwrap_or(0);
        Ok(if end == 0 || end > self.size {
            self.size
        } else {
            end
        })
    }

    /// Fills the stick with numbers that say where they are, and reads them
    /// back. A stick that claims to be larger than it is writes over its own
    /// start, which shows here. `whole` tests every part, otherwise up to 500
    /// parts spread over all of it.
    pub fn test(&self, whole: bool, control: &Control) -> Result<(), String> {
        let count = self.size / MIB;
        // Fake sticks start again after a power of two, so this meets itself.
        let step = if whole {
            1
        } else {
            count.div_ceil(500).next_power_of_two()
        };
        // The last part counts too: sticks are most often wrong at the end.
        let places: Vec<u64> = (0..count)
            .step_by(step as usize)
            .chain([count.saturating_sub(1)])
            .map(|part| part * MIB)
            .collect();
        let id = u64::from(crate::layout::new_id());
        self.mark(&places, id, control)?;
        self.look(&places, step, id, control)?;
        control.go(0)?;
        self.wipe()?;
        sync(&self.file).map_err(|error| trouble("Writing", 0, &error))
    }

    fn mark(&self, places: &[u64], id: u64, control: &Control) -> Result<(), String> {
        control.checking.store(false, Relaxed);
        control.start(places.len() as u64 * MIB);
        let mut buffer = Buffer::new();
        let part = &mut buffer[..MIB as usize];
        control.go(0)?;
        for at in places {
            number(part, *at, id);
            write_at(&self.file, part, *at).map_err(|error| trouble("Writing", *at, &error))?;
            control.go(part.len())?;
        }
        sync(&self.file).map_err(|error| trouble("Writing", 0, &error))
    }

    fn look(&self, places: &[u64], step: u64, id: u64, control: &Control) -> Result<(), String> {
        control.checking.store(true, Relaxed);
        control.start(places.len() as u64 * MIB);
        let (mut buffer, mut wanted) = (Buffer::new(), Buffer::new());
        let (part, wanted) = (&mut buffer[..MIB as usize], &mut wanted[..MIB as usize]);
        let (mut good, mut fake, mut first) = (0, false, None);
        for at in places {
            number(wanted, *at, id);
            let read = read_exact_at(&self.file, part, *at);
            if read.is_ok() && part == wanted {
                good += 1;
            } else {
                // Numbers from another place mean that the size is a lie.
                let there = u64::from_le_bytes(part[..8].try_into().expect("8 bytes")) ^ id;
                fake |= read.is_ok() && there != *at && places.contains(&there);
                first.get_or_insert(*at);
            }
            control.go(MIB as usize)?;
        }
        let gigabytes = |bytes: u64| bytes as f64 / 1e9;
        match first {
            None => Ok(()),
            Some(_) if fake => Err(format!(
                "This stick is fake. It says it is {:.0} GB but keeps about {:.1} GB.",
                gigabytes(self.size),
                gigabytes(good * step * MIB)
            )),
            Some(at) => Err(format!(
                "The stick loses files. The first bad place is at {} MB.",
                at / 1_000_000
            )),
        }
    }
}

/// Every 8 bytes say where they belong, mixed so that no two look alike.
fn number(part: &mut [u8], at: u64, id: u64) {
    for (word, bytes) in part.as_chunks_mut().0.iter_mut().enumerate() {
        let value = if word == 0 {
            at ^ id
        } else {
            (at + word as u64 * 8).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ id
        };
        *bytes = value.to_le_bytes();
    }
}

/// The SHA-256 of a file, the way download pages show it.
pub fn sum_of(file: &File, control: &Control) -> Result<String, String> {
    let len = file.metadata().map_err(|error| error.to_string())?.len();
    control.start(len);
    let (mut sum, mut buffer, mut at) = (Sha256::new(), Buffer::new(), 0);
    while at < len {
        let part = &mut buffer[..(len - at).min(CHUNK as u64) as usize];
        read_exact_at(file, part, at)
            .map_err(|error| format!("The image could not be read ({error})."))?;
        sum.update(&*part);
        at += part.len() as u64;
        control.go(part.len())?;
    }
    Ok(sum
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn stick(size: u64) -> Stick {
        let file = tempfile::tempfile().unwrap();
        file.set_len(size).unwrap();
        write_at(&file, &[9; 4096], 0).unwrap();
        write_at(&file, &[9; 4096], size - 4096).unwrap();
        Stick {
            file,
            size,
            _hold: vec![],
        }
    }

    fn image(len: usize) -> Vec<u8> {
        (0..len)
            .map(|at| (at / 7) as u8 ^ (at / 5000) as u8)
            .collect()
    }

    #[test]
    fn stopping_before_the_first_write_keeps_the_stick_intact() {
        let control = Control {
            stop: true.into(),
            ..Default::default()
        };
        let one = stick(8 * MIB);
        let untouched = || {
            for at in [0, one.size - 4096] {
                let mut bytes = [0; 4096];
                read_exact_at(&one.file, &mut bytes, at).unwrap();
                assert!(bytes.iter().all(|&byte| byte == 9));
            }
        };
        let image = Box::new(io::repeat(5).take(MIB));
        assert_eq!(
            one.write(image, Some(MIB), true, &control).unwrap_err(),
            STOPPED
        );
        untouched();
        assert_eq!(one.test(false, &control).unwrap_err(), STOPPED);
        untouched();
    }

    #[test]
    fn an_image_is_written_and_checked() {
        for len in [1, 512, CHUNK, CHUNK + 1, 3 * CHUNK + 700] {
            let (stick, image, control) = (stick(16 * MIB), image(len), Control::default());
            stick
                .write(
                    Box::new(Cursor::new(image.clone())),
                    Some(len as u64),
                    true,
                    &control,
                )
                .unwrap();
            let mut there = vec![1; len.next_multiple_of(512)];
            read_exact_at(&stick.file, &mut there, 0).unwrap();
            assert!(there[..len] == image[..] && there[len..].iter().all(|byte| *byte == 0));
            assert!(control.checking.load(Relaxed));
            assert_eq!(control.done.load(Relaxed), len.next_multiple_of(512) as u64);
            // The old list of partitions at the end is gone.
            let mut end = [1; 4096];
            read_exact_at(&stick.file, &mut end, stick.size - 4096).unwrap();
            assert_eq!(end, [0; 4096]);
        }
    }

    #[test]
    fn an_image_with_another_length_is_not_ready() {
        for (size, len) in [(20 * MIB, 5 * MIB), (5 * MIB, 9 * MIB)] {
            let one = stick(32 * MIB);
            let image = Box::new(io::repeat(5).take(len));
            let said = one
                .write(image, Some(size), true, &Control::default())
                .unwrap_err();
            assert!(said.contains("not as long"), "{said}");
            // And it does not look finished.
            let mut start = [1; 4096];
            read_exact_at(&one.file, &mut start, 0).unwrap();
            assert_eq!(start, [0; 4096]);
        }
    }

    #[test]
    fn a_stick_that_was_not_finished_looks_empty() {
        /// Fails after some of it, like a damaged download.
        struct Broken(usize);
        impl Read for Broken {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let len = buffer.len().min(self.0);
                self.0 -= len;
                buffer[..len].fill(5);
                if len == 0 {
                    Err(io::ErrorKind::InvalidData.into())
                } else {
                    Ok(len)
                }
            }
        }
        let start = |stick: &Stick| {
            let mut start = [1; 4096];
            read_exact_at(&stick.file, &mut start, 0).unwrap();
            start
        };
        let one = stick(32 * MIB);
        let said = one
            .write(Box::new(Broken(2 * CHUNK)), None, true, &Control::default())
            .unwrap_err();
        assert!(said.contains("damaged"), "{said}");
        assert_eq!(start(&one), [0; 4096]);

        let control = Control {
            stop: true.into(),
            ..Default::default()
        };
        let said = one
            .write(
                Box::new(Cursor::new(image(3 * CHUNK))),
                None,
                true,
                &control,
            )
            .unwrap_err();
        assert_eq!(said, STOPPED);
        assert_eq!(start(&one), [0; 4096]);
    }

    #[test]
    fn an_image_that_is_too_large_is_refused() {
        let small = stick(5 * MIB);
        let write = |size| {
            small.write(
                Box::new(Cursor::new(image(6 * MIB as usize))),
                size,
                true,
                &Control::default(),
            )
        };
        // Nothing is touched when the size is known before.
        assert!(write(Some(6 * MIB)).unwrap_err().contains("larger"));
        let mut start = [0; 4096];
        read_exact_at(&small.file, &mut start, 0).unwrap();
        assert_eq!(start, [9; 4096]);
        assert!(write(None).unwrap_err().contains("larger"));
    }

    /// Writes an image that is much longer than what waits in memory, and says
    /// what went wrong. Fails when that never ends.
    fn wrong(stick: Stick, image: impl Read + Send + 'static, stop: bool) -> String {
        let control = std::sync::Arc::new(Control::default());
        let (send, answer) = mpsc::channel();
        let same = control.clone();
        std::thread::spawn(move || {
            send.send(stick.write(Box::new(image.take(100 * MIB)), None, true, &same))
        });
        if stop {
            // Somebody chooses Stop because nothing seems to happen.
            std::thread::sleep(Duration::from_secs(1));
            control.stop.store(true, Relaxed);
        }
        let said = answer.recv_timeout(Duration::from_secs(30));
        said.expect("it never ended").unwrap_err()
    }

    #[test]
    fn an_image_that_turns_out_too_large_ends() {
        // Which thread is first is luck, so it has to go well many times.
        for _ in 0..20 {
            assert!(wrong(stick(5 * MIB), io::repeat(7), false).contains("larger"));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stick_that_is_pulled_out_ends_the_work() {
        use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
        /// Takes away the right to write as soon as the image is read.
        struct PulledOut(File);
        impl Read for PulledOut {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                fcntl_add_seals(&self.0, SealFlags::WRITE)?;
                buffer.fill(3);
                Ok(buffer.len())
            }
        }
        for stop in [false, true] {
            let flags = MemfdFlags::ALLOW_SEALING;
            let file = File::from(memfd_create("stick", flags).unwrap());
            file.set_len(200 * MIB).unwrap();
            let image = PulledOut(file.try_clone().unwrap());
            let one = Stick {
                file,
                size: 200 * MIB,
                _hold: vec![],
            };
            assert!(wrong(one, image, stop).contains("Writing the stick failed"));
        }
    }

    #[test]
    fn a_stick_that_forgets_is_found() {
        let one = stick(16 * MIB);
        let sums = one
            .pour(
                Box::new(Cursor::new(image(2 * CHUNK))),
                None,
                &Control::default(),
            )
            .unwrap();
        one.check(&sums, &Control::default()).unwrap();
        write_at(&one.file, &[1], 5 * MIB).unwrap();
        assert!(
            one.check(&sums, &Control::default())
                .unwrap_err()
                .contains("did not keep")
        );
        one.test(true, &Control::default()).unwrap();
        one.test(false, &Control::default()).unwrap();
    }

    #[test]
    fn a_fake_stick_is_found() {
        let (one, control) = (stick(16 * MIB), Control::default());
        let places: Vec<u64> = (0..16).map(|part| part * MIB).collect();
        one.mark(&places, 7, &control).unwrap();
        one.look(&places, 1, 7, &control).unwrap();
        // It has 4 MiB, and everything after that lands on them again.
        let mut part = vec![0; MIB as usize];
        for at in &places {
            number(&mut part, 12 * MIB + at % (4 * MIB), 7);
            write_at(&one.file, &part, *at).unwrap();
        }
        let said = one.look(&places, 1, 7, &control).unwrap_err();
        assert_eq!(
            said,
            "This stick is fake. It says it is 0 GB but keeps about 0.0 GB."
        );
        one.mark(&places, 7, &control).unwrap();
        write_at(&one.file, &[0; 9], 5 * MIB + 100).unwrap();
        assert!(
            one.look(&places, 1, 7, &control)
                .unwrap_err()
                .contains("at 5 MB")
        );
    }

    #[test]
    fn what_is_on_a_stick_can_be_saved() {
        let one = stick(16 * MIB);
        assert_eq!(one.used().unwrap(), one.size);
        let mut table = crate::layout::table(crate::layout::Kind::Fat32, 3 * MIB, 1);
        table.fill(4 * MIB);
        let reader = table.reader(tempfile::tempfile().unwrap());
        one.write(Box::new(reader), None, true, &Control::default())
            .unwrap();
        assert_eq!(one.used().unwrap(), 4 * MIB);
        let mut saved = Vec::new();
        one.save(4 * MIB, &mut saved, &Control::default()).unwrap();
        assert_eq!(saved, table.read(&one.file).unwrap());
    }

    #[test]
    fn sums_are_what_download_pages_show() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"abc").unwrap();
        let sum = sum_of(&file, &Control::default()).unwrap();
        assert_eq!(
            sum,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
