#!/bin/sh
# Builds Shot.app: tools/bundle-mac.sh [--universal] [--sign IDENTITY [--keychain FILE]]
#
# Shot.app, Shot-<version>-macos.dmg and Shot-<version>-macos.zip land in target/bundle/. The
# disk image is what a release offers. --universal builds both Apple silicon and Intel slices.
# CI separates --prepare-only from --package-only --expect-leaf SHA1|adhoc so that only
# codesign needs the signing key. Packaging mounts the DMG read-only and verifies Shot.app
# inside it, then records the verified image's digest and build provenance.
#
# Signing is ad-hoc unless --sign names an identity. Shot has no Developer ID, so macOS ties the
# Screen Recording permission to the designated requirement of the signature. An ad-hoc one is the
# hash of the code, which every build changes: each update would lose the permission. A
# self-signed certificate kept from build to build makes the requirement
# `identifier "com.poznik.shot" and certificate leaf = H"..."`, which the next build signed with
# it meets. Gatekeeper trusts neither: the first launch needs "Open Anyway" in both cases.
# tools/mac-sign-cert.sh makes that certificate, once.
set -eu

universal=no
identity=-
keychain=
mode=all
leaf=
while [ $# -gt 0 ]; do
  case "$1" in
    --universal) universal=yes ;;
    --prepare-only) mode=prepare ;;
    --package-only) mode=package ;;
    --expect-leaf) leaf="$2"; shift ;;
    --sign) identity="$2"; shift ;;
    --keychain) keychain="$2"; shift ;;
    *) echo "usage: $0 [--universal] [--sign IDENTITY [--keychain FILE]] [--prepare-only | --package-only --expect-leaf SHA1|adhoc]" >&2; exit 2 ;;
  esac
  shift
done

cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
out=target/bundle
app="$out/Shot.app"

prepare() {
  if [ "$universal" = yes ]; then
    cargo build --locked --release -p shot --target aarch64-apple-darwin --target x86_64-apple-darwin
  else
    cargo build --locked --release -p shot
  fi
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  if [ "$universal" = yes ]; then
    lipo -create target/aarch64-apple-darwin/release/shot target/x86_64-apple-darwin/release/shot \
      -output "$app/Contents/MacOS/shot"
  else
    cp target/release/shot "$app/Contents/MacOS/shot"
  fi
  iconutil -c icns assets/app/macos/Shot.iconset -o "$app/Contents/Resources/Shot.icns"
  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>ru</string>
	<key>CFBundleDisplayName</key>
	<string>Shot</string>
	<key>CFBundleExecutable</key>
	<string>shot</string>
	<key>CFBundleIconFile</key>
	<string>Shot</string>
	<key>CFBundleIdentifier</key>
	<string>com.poznik.shot</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Shot</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$version</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.utilities</string>
	<key>LSMinimumSystemVersion</key>
	<string>14.0</string>
	<key>LSUIElement</key>
	<true/>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>MIT License</string>
</dict>
</plist>
EOF
  plutil -lint -s "$app/Contents/Info.plist"
}

if [ "$mode" = package ]; then
  if [ "$leaf" != adhoc ] && ! printf '%s\n' "$leaf" | grep -Eq '^[0-9a-f]{40}$'; then
    echo "Missing or invalid expected certificate fingerprint" >&2
    exit 2
  fi
  identity=$leaf
else
  prepare
  if [ "$mode" = prepare ]; then exit 0; fi
  if [ -n "$keychain" ]; then
    codesign --force --sign "$identity" --keychain "$keychain" --identifier com.poznik.shot "$app"
  else
    codesign --force --sign "$identity" --identifier com.poznik.shot "$app"
  fi
fi

verify_app() {
  [ -d "$1" ] && [ ! -L "$1" ] || exit 1
  [ "$(plutil -extract CFBundleShortVersionString raw "$1/Contents/Info.plist")" = "$version" ] || exit 1
  req='identifier "com.poznik.shot"'
  if [ -n "$leaf" ] && [ "$leaf" != adhoc ]; then
    req="$req and certificate leaf = H\"$leaf\""
  fi
  codesign --verify --strict --all-architectures -R="$req" "$1"
  if [ "$mode" = package ]; then
    lipo "$1/Contents/MacOS/shot" -verify_arch arm64 x86_64
  fi
  if [ "$leaf" = adhoc ]; then
    for arch in arm64 x86_64; do
      codesign --display --verbose=2 --architecture "$arch" "$1" 2>&1 | grep -qx 'Signature=adhoc'
    done
  fi
}
verify_app "$app"

zip="$out/Shot-$version-macos.zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"

# Shot.app next to a link to /Applications, to drag it onto.
dmg="$out/Shot-$version-macos.dmg"
rm -f "$dmg.json"
stage="$out/dmg"
rm -rf "$stage" "$dmg"
mkdir -p "$stage"
ditto "$app" "$stage/Shot.app"
ln -s /Applications "$stage/Applications"
# hdiutil now and then fails with "Resource busy" on CI runners; another try passes.
for try in 1 2 3; do
  hdiutil create -quiet -volname Shot -srcfolder "$stage" -format UDZO -ov "$dmg" && break
  [ "$try" = 3 ] && exit 1
  sleep 3
done
rm -rf "$stage"

hdiutil verify -quiet "$dmg"
mount=$(mktemp -d)
mounted=no
cleanup() {
  if [ "$mounted" = yes ]; then hdiutil detach -quiet "$mount"; fi
  if [ -d "$mount" ]; then rmdir "$mount"; fi
}
trap cleanup EXIT
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
mounted=yes
verify_app "$mount/Shot.app"
cmp "$app/Contents/MacOS/shot" "$mount/Shot.app/Contents/MacOS/shot"
[ "$(readlink "$mount/Applications")" = /Applications ] || exit 1
hdiutil detach -quiet "$mount"
mounted=no

if [ "$mode" = package ] && [ "${GITHUB_ACTIONS:-}" = true ]; then
  python3 - "$dmg" "$version" "$leaf" <<'PY'
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

image = Path(sys.argv[1])
sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
if sha != os.environ["GITHUB_SHA"]:
    raise SystemExit("The checked-out revision does not match the CI run")
report = {
    "schema": 1,
    "file": image.name,
    "version": sys.argv[2],
    "sha256": hashlib.sha256(image.read_bytes()).hexdigest(),
    "leaf": sys.argv[3],
    "commit": sha,
    "run_id": int(os.environ["GITHUB_RUN_ID"]),
    "mounted_app_verified": True,
}
Path(str(image) + ".json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
PY
fi
echo "$app ($(lipo -archs "$app/Contents/MacOS/shot"), signed by $identity), $dmg, $zip"
