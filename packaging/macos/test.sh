#!/usr/bin/env bash
# Checks the macOS app from its archive or disk image, and that it opens a window.
#   bash packaging/macos/test.sh <version> <apple-silicon|intel|universal> <folder with the files>
set -euo pipefail
version=$1 platform=$2 files=$(cd -- "$3" && pwd)
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
stage=$(mktemp -d)
mounted=
cleanup() {
    if [[ -n "$mounted" ]]; then hdiutil detach "$mounted" -force || return; fi
    rm -rf -- "$stage"
}
trap cleanup EXIT

if [[ "$platform" == universal ]]; then
    mkdir "$stage/image"
    for try in 1 2 3 4 5; do
        if hdiutil attach -nobrowse -readonly -mountpoint "$stage/image" "$files/bootwiz-macos-universal.dmg"; then
            mounted=$stage/image
            break
        fi
        sleep $((try * 3))
    done
    [[ -n "$mounted" && "$(readlink "$mounted/Applications")" == /Applications ]]
    ditto "$mounted/BootWiz.app" "$stage/BootWiz.app"
else
    tar -xzf "$files/bootwiz-macos-$platform.tar.gz" -C "$stage"
fi

contents=$stage/BootWiz.app/Contents
codesign --verify --deep --strict "$stage/BootWiz.app"
[[ "$(plutil -extract CFBundleIdentifier raw -o - "$contents/Info.plist")" == com.batchrouter.BootWiz ]]
[[ "$(plutil -extract CFBundleShortVersionString raw -o - "$contents/Info.plist")" == "$version" ]]
[[ "$("$contents/MacOS/bootwiz" --version)" == "bootwiz $version" ]]
cmp "$root/assets/bootwiz.icns" "$contents/Resources/bootwiz.icns"
cmp "$root/LICENSE" "$contents/Resources/LICENSE"
swift "$root/packaging/macos/window.swift" "$contents/MacOS/bootwiz" "$stage/home"
if [[ "$platform" != universal ]]; then
    bash "$root/packaging/test-install.sh" "$version" "$files" "bootwiz-macos-$platform.tar.gz"
fi
