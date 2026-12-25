"""Empties and writes a disk that is made of a file, with the calls BootWiz uses for a stick.

For CI on Windows and macOS. On Windows it needs administrator rights. On macOS the disk belongs
to the user who attached it, so `authopen` asks nothing.
"""

import os
import plistlib
import subprocess
import sys
import tempfile
from pathlib import Path

MIB = 1 << 20
SIZE = 256 * MIB


def run(*words, **more):
    print("+", *words, flush=True)
    return subprocess.run(words, check=True, **more)


def output(*words):
    return run(*words, stdout=subprocess.PIPE).stdout


def diskpart(folder, *lines):
    script = folder / "diskpart.txt"
    script.write_text("\n".join(lines) + "\n")
    run("diskpart", "/s", str(script))


def copy(file, image):
    """An image with a volume that the system knows, and chance bytes where the volume is empty."""
    with file.open("rb") as old, image.open("wb") as new:
        new.write(old.read(SIZE))
        new.seek(SIZE - 60 * MIB)
        new.write(os.urandom(40 * MIB))


def attach(folder, image):
    """The file, and what the system calls the disk that is made of it."""
    if sys.platform == "darwin":
        file = folder / "stick.dmg"
        kind = ("-size", "256m", "-fs", "MS-DOS", "-layout", "MBRSPUD", "-volname", "HOLIDAY")
        run("hdiutil", "create", *kind, str(file))
        copy(file, image)
        parts = plistlib.loads(output("hdiutil", "attach", "-plist", str(file)))["system-entities"]
        return file, min((part["dev-entry"] for part in parts), key=len).removeprefix("/dev/")
    file = folder / "stick.vhd"
    diskpart(
        folder,
        f'create vdisk file="{file}" maximum=256 type=fixed',
        "attach vdisk",
        "create partition primary",
        "format fs=fat32 label=HOLIDAY quick",
        "assign",
        "detach vdisk",
    )
    copy(file, image)
    diskpart(folder, f'select vdisk file="{file}"', "attach vdisk")
    ask = f"(Get-DiskImage -ImagePath '{file}').Number"
    return file, output("powershell", "-NoProfile", "-Command", ask).decode().strip()


def main():
    folder = Path(tempfile.mkdtemp())
    image = folder / "image.img"
    file, disk = attach(folder, image)
    os.environ.update(BOOTWIZ_TEST_DISK=disk, BOOTWIZ_TEST_IMAGE=str(image))
    try:
        run("cargo", "test", "--locked", "a_real_disk", "--", "--ignored", "--nocapture")
    except subprocess.CalledProcessError:
        if sys.platform == "win32":
            see = f"Get-Partition -DiskNumber {disk} | Format-List; Get-Partition -DiskNumber {disk} | Get-Volume | Format-List"
            see += f"; Get-Partition -DiskNumber {disk} | ForEach-Object {{ chkdsk ($_.DriveLetter + ':') }}"
            subprocess.run(["powershell", "-NoProfile", "-Command", see])
        else:
            subprocess.run(["diskutil", "list", disk])
        raise
    if sys.platform == "darwin":
        attached = plistlib.loads(output("hdiutil", "info", "-plist"))["images"]
        assert not any(Path(one["image-path"]).name == file.name for one in attached), "not ejected"
    else:
        # An ejected one is detached already.
        subprocess.run(["powershell", "-NoProfile", "-Command", f"Dismount-DiskImage '{file}'"])
    with file.open("rb") as written:
        assert written.read(image.stat().st_size) == image.read_bytes(), "not like the image"
    print("The disk is like the image.")


main()
