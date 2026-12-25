#!/usr/bin/env bash
# Checks the Linux files. It installs packages, so run it only on a computer for tests.
#   bash packaging/linux/test.sh <version> <x64|arm64> <folder with the files>
set -euo pipefail
version=$1 arch=$2 files=$(realpath "$3")
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
icon=/usr/share/icons/hicolor/scalable/apps/com.batchrouter.BootWiz.svg

installed() {
    [[ "$(/usr/bin/bootwiz --version)" == "bootwiz $version" ]]
    desktop-file-validate /usr/share/applications/com.batchrouter.BootWiz.desktop
    cmp "$root/assets/bootwiz.svg" "$icon"
    test -s /usr/share/doc/bootwiz/THIRD-PARTY-NOTICES.txt
}

bash "$root/packaging/linux/test-appimage.sh" "$files/bootwiz-linux-$arch.AppImage" bootwiz \
    "bootwiz $version" '^BootWiz$'

sudo apt-get install -y --no-install-recommends "$files/bootwiz-linux-$arch.deb"
installed
sudo dpkg -r bootwiz
test ! -e "$icon"

# Ubuntu does not keep its own libraries in rpm's list.
sudo rpm -i --nodeps "$files/bootwiz-linux-$arch.rpm"
installed
sudo rpm -e bootwiz
test ! -e "$icon"

bash "$root/packaging/test-install.sh" "$version" "$files" "bootwiz-linux-$arch.tar.gz"
