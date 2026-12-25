# Security

Please report security problems in private. Do not open a public issue for them.

Use [a private report on GitHub](https://github.com/BatchRouter/BootWiz/security/advisories/new), or write to hello@batchrouter.com with "BootWiz security" as the subject.

Say what you did, what happened and which version you used.

## What BootWiz protects

* It runs without administrator rights. The system opens only the stick you chose, after asking you.
* It looks again when the stick is open, after the system asked for your permission and before it changes anything. If another stick took the place of the one you chose, it stops.
* It does not list disks that the system runs from.
* It reads what it wrote and compares it.
* It uses no network.

## What it does not protect

BootWiz writes the image you give it. It cannot know if a system in an image is safe. Compare the checksum with the one on the page of the system's makers. The name of a local Windows account is on the stick as plain text. A password is never saved there.
