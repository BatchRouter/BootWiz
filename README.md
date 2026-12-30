<p align="center"><img src=".github/wiz-mark.svg" width="96" height="96" alt=""></p>
<h1 align="center">BootWiz</h1>
<p align="center">Write Linux, Windows and Raspberry Pi images to USB sticks and memory cards.</p>

## Install

On Linux it has been used with files in place of sticks, and a Windows 11 stick made that way starts the Windows setup in a virtual computer. On Windows and macOS it has erased, written and checked a virtual disk. Nobody has written a real stick with it on those two yet, so use a stick without anything you need.

Linux and macOS, in a terminal:

```sh
curl -fsSL https://github.com/BatchRouter/BootWiz/releases/latest/download/install.sh | sh
```

Windows, in PowerShell:

```powershell
irm https://github.com/BatchRouter/BootWiz/releases/latest/download/install.ps1 | iex
```

Both commands install BootWiz for your account only, and need no administrator rights. They compare the download with the release's SHA-256 list. Read [install.sh](https://github.com/BatchRouter/BootWiz/releases/latest/download/install.sh) and [install.ps1](https://github.com/BatchRouter/BootWiz/releases/latest/download/install.ps1) first if you like. BootWiz is then in your Start menu or app menu.

### Downloads

| System | Installer | Without installing |
| --- | --- | --- |
| Every system, with [ExeWiz](https://github.com/BatchRouter/ExeWiz) | [BootWiz-Setup.ewz](https://github.com/BatchRouter/BootWiz/releases/latest/download/BootWiz-Setup.ewz) |  |
| Windows x64 | [Setup](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-windows-x64-setup.exe) | [ZIP](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-windows-x64.zip) |
| Windows ARM64 | [Setup](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-windows-arm64-setup.exe) | [ZIP](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-windows-arm64.zip) |
| macOS 11 or later | [Disk image](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-macos-universal.dmg), [Package](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-macos-universal.pkg) | [Apple silicon](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-macos-apple-silicon.tar.gz), [Intel](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-macos-intel.tar.gz) |
| Linux x64 | [DEB](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-x64.deb), [RPM](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-x64.rpm) | [AppImage](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-x64.AppImage), [tar.gz](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-x64.tar.gz) |
| Linux ARM64 | [DEB](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-arm64.deb), [RPM](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-arm64.rpm) | [AppImage](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-arm64.AppImage), [tar.gz](https://github.com/BatchRouter/BootWiz/releases/latest/download/bootwiz-linux-arm64.tar.gz) |

Compare a file with [SHA256SUMS](https://github.com/BatchRouter/BootWiz/releases/latest/download/SHA256SUMS) before you open it. The programs are not signed by Microsoft or Apple, so Windows SmartScreen and macOS can warn about a file you downloaded with a browser. On Linux you need glibc 2.35 or later, OpenGL and UDisks2, which most desktops have.

[BootWiz website](https://batchrouter.github.io/BootWiz/) · [BootWiz manual](https://batchrouter.github.io/DocWiz/bootwiz/)

## Quick start

![BootWiz with a Linux image and a USB stick](site/assets/write.png)

1. Drop an image on the window, or choose one.
2. Choose the stick. BootWiz never chooses one for you.
3. Choose Write, and agree in the window that says what will be erased.
4. Give your password if the system asks. When it says that the stick is ready, pull it out.

**Everything on the stick is erased.** Copy what you want to keep first.

If the drive list becomes unavailable, wait for it to return, then select the destination again. Opening a different image cancels any pending erase confirmation. Check the image and destination before pressing **Write** again.

## Features

### Images

| Image | What happens |
| --- | --- |
| Linux, Raspberry Pi, and copies of whole disks (`.iso`, `.img`, `.raw`, `.wic`) | It is written as it is |
| Windows 10 and 11 from Microsoft (`.iso`) | Its files go on a stick that starts on computers with UEFI |
| The same, packed as `.gz`, `.xz`, `.zst`, `.bz2` or `.zip` | It is unpacked while it is written |

Windows has a file that is larger than FAT32 allows. BootWiz divides it into parts that the Windows setup reads by itself. This works on Linux and macOS too, and needs no other program.

### Windows without the questions

For a Windows image you can choose to

- allow computers without TPM 2.0, Secure Boot or 4 GB of memory
- make an account without Microsoft
- say no to the privacy questions
- keep Windows from encrypting the disk by itself
- use the language and keyboard of this computer.

BootWiz writes these answers in a file called `autounattend.xml` on the stick. All are off until you turn them on. The first one also accepts the license terms of Microsoft. The account is an administrator and has no password until Windows asks for one, at the latest when you sign in for the second time. Microsoft does not support Windows 11 on computers that miss its requirements, and such a computer may not get all updates.

### Checks

- BootWiz reads everything back after writing and compares it with the image.
- When a checksum file such as `SHA256SUMS` is next to the image, it is used by itself. You can also paste a checksum from the download page.
- Disks that the system runs from are not in the list. Disks over 256 GB are hidden until you ask for them, because they are often backups.
- If you swap a stick while the window is open, your choice is cleared.

### More things to do with a stick

| Tab | What it does |
| --- | --- |
| Empty | Makes the stick empty, as exFAT or FAT32, with a name |
| Save | Saves a stick to an `.img` or `.img.gz` file. The stick is not changed |
| Test | Writes and reads the stick to find fakes that say they are larger than they are, and worn out ones. The stick is empty afterwards |

If you change the selected stick, task or amount to copy while the file dialog is open, choose **Save as** again. The earlier request is canceled.

### Several sticks

Choose more than one stick to write the same image to all of them at once.

## Limits

- A Windows stick needs a computer with UEFI. Computers with only an old BIOS, mostly from before 2012, do not start from it.
- Room for saved files on a Linux stick (persistence), disk images such as VHDX, and Windows on more than one stick are not there yet.
- The largest partition on a stick is 2 TB.

## Build from source

Keep `wiz-ui` and the Linux `winit` patch on the same DesignWiz revision. Check the user interface with a disposable image before testing any write to removable media.

You need a current stable Rust, 1.92 or later.

```sh
cargo build --release
```

The program is `target/release/bootwiz` (`bootwiz.exe` on Windows). On Debian and Ubuntu, first install the packages for desktop programs:

```sh
sudo apt-get install build-essential pkg-config libxkbcommon-dev libwayland-dev libx11-dev \
  libxcursor-dev libxi-dev libxrandr-dev libgl1-mesa-dev libegl-dev
```

Before you send a change, run:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

To see changes in the window while you write them, use [live mode](https://github.com/BatchRouter/CoreWiz/blob/dev/AI/instructions/live.md) from CoreWiz.

The tests also compare with other programs, such as `fsck.fat`, `mtools` and `genisoimage`. A test skips what is not installed. Set `BOOTWIZ_ALL_TESTS=1` to make it fail instead. No test opens a real stick.

## The Wiz family

[DiskWiz](https://github.com/BatchRouter/DiskWiz) inspects disks read-only and helps you plan partitions. Browse the [StartWiz catalog](https://batchrouter.github.io/StartWiz/) or install several apps with [StoreWiz](https://batchrouter.github.io/StoreWiz/). The window's design comes from [DesignWiz](https://batchrouter.github.io/DesignWiz/). [BatchRouter](https://batchrouter.com) makes them.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). Each download includes the licenses of the libraries it uses. BootWiz contains no code from Rufus or balenaEtcher.
