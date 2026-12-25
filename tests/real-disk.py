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
CHANCE = SIZE - 60 * MIB


def run(*words, **more):
    print("+", *words, flush=True)
    return subprocess.run(words, check=True, **more)


def output(*words):
    return run(*words, stdout=subprocess.PIPE).stdout


def diskpart(folder, *lines):
    script = folder / "diskpart.txt"
    script.write_text("\n".join(lines) + "\n")
    run("diskpart", "/s", str(script))


def copy(file, image, known):
    """An image with a volume, and chance bytes where the volume is empty.

    A volume that is not `known` is marked as one of Linux, so macOS does not mount it.
    """
    with file.open("rb") as old, image.open("wb") as new:
        new.write(old.read(SIZE))
        new.seek(CHANCE)
        new.write(os.urandom(40 * MIB))
        if not known:
            new.seek(446 + 4)
            new.write(b"\x83")


def changed(before, after):
    """The sectors that differ, with the text that is in them now."""
    places = [at for at in range(0, len(before), 512) if before[at : at + 512] != after[at : at + 512]]
    for at in places[:40]:
        text = "".join(chr(byte) if 32 < byte < 127 else " " for byte in after[at : at + 512])
        print(f"  changed at {at}: {' '.join(text.split())[:100]}")
    print(f"{len(places)} of {len(before) // 512} sectors differ.")
    return places


def attach(folder, image, known):
    """The file, and what the system calls the disk that is made of it."""
    if sys.platform == "darwin":
        file = folder / "stick.dmg"
        kind = ("-size", "256m", "-fs", "MS-DOS", "-layout", "MBRSPUD", "-volname", "HOLIDAY")
        run("hdiutil", "create", *kind, str(file))
        copy(file, image, known)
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
    copy(file, image, known)
    diskpart(folder, f'select vdisk file="{file}"', "attach vdisk")
    ask = f"(Get-DiskImage -ImagePath '{file}').Number"
    return file, output("powershell", "-NoProfile", "-Command", ask).decode().strip()


def main(known):
    folder = Path(tempfile.mkdtemp())
    image = folder / "image.img"
    file, disk = attach(folder, image, known)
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
        places = changed(image.read_bytes(), written.read(image.stat().st_size))
    if sys.platform == "darwin" and known:
        # macOS mounts the new volume until it is ejected and keeps notes of its own on it.
        last = places[-1] if places else 0
        assert 0 not in places and last < CHANCE and len(places) < 200, "more than macOS's own notes"
    else:
        assert not places, "not like the image"
    print("The disk is like the image.")


main(known=True)
if sys.platform == "darwin":
    main(known=False)
