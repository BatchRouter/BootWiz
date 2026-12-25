#!/usr/bin/env bash
# Makes the macOS app, its archive and its disk image.
#   bash packaging/macos/package.sh <version> <apple-silicon|intel> <program> <documents> <output folder>
#   bash packaging/macos/package.sh <version> universal <folder with both archives>
# The app has a local signature only. Apple has not checked it.
set -euo pipefail
version=$1 platform=$2
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app=$stage/image/BootWiz.app
contents=$app/Contents
mkdir "$stage/image"

if [[ "$platform" == universal ]]; then
    output=$(cd -- "$3" && pwd)
    for half in apple-silicon intel; do
        mkdir "$stage/$half"
        tar -xzf "$output/bootwiz-macos-$half.tar.gz" -C "$stage/$half"
    done
    ditto "$stage/apple-silicon/BootWiz.app" "$app"
    lipo -create "$stage/apple-silicon/BootWiz.app/Contents/MacOS/bootwiz" \
        "$stage/intel/BootWiz.app/Contents/MacOS/bootwiz" -output "$contents/MacOS/bootwiz"
    lipo "$contents/MacOS/bootwiz" -verify_arch arm64 x86_64
    # Each half has libraries of its own, so both lists stay.
    for half in apple-silicon intel; do
        ditto "$stage/$half/BootWiz.app/Contents/Resources/THIRD-PARTY-NOTICES.txt" \
            "$contents/Resources/THIRD-PARTY-NOTICES-$half.txt"
    done
    rm "$contents/Resources/THIRD-PARTY-NOTICES.txt"
else
    program=$3 documents=$4
    mkdir -p "$5" "$contents/MacOS" "$contents/Resources"
    output=$(cd -- "$5" && pwd)
    install -m 755 "$program" "$contents/MacOS/bootwiz"
    install -m 644 "$documents"/* "$root/assets/bootwiz.icns" "$contents/Resources/"
    sed "s/@VERSION@/$version/" "$root/packaging/macos/Info.plist" > "$contents/Info.plist"
    plutil -lint "$contents/Info.plist"
fi
codesign --force --sign - --timestamp=none "$app"
codesign --verify --deep --strict "$app"

if [[ "$platform" != universal ]]; then
    tar -C "$stage/image" -czf "$output/bootwiz-macos-$platform.tar.gz" BootWiz.app
    exit
fi
ln -s /Applications "$stage/image/Applications"
# The disk system of a hosted Mac is sometimes busy.
for try in 1 2 3 4; do
    if hdiutil create -ov -volname BootWiz -srcfolder "$stage/image" -fs HFS+ -format UDZO \
        "$output/bootwiz-macos-universal.dmg"; then
        exit
    fi
    sleep $((try * 3))
done
exit 1
