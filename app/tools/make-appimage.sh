#!/bin/sh
# Build Hearth as a single AppImage file: dist/Hearth-x86_64.AppImage
#
#   sh tools/make-appimage.sh        (run from the app folder)
#
# Needs: cargo, mksquashfs (squashfs-tools). Inside a Flatpak sandbox the packaging
# steps run on the host system automatically.
set -eu
cd "$(dirname "$0")/.."
APP="$PWD"
ARCH="$(uname -m)"
OUT="$APP/dist/Hearth-$ARCH.AppImage"
WORK="$APP/target/appimage"
RUNTIME="$APP/tools/runtime-$ARCH"

host() {
  if [ -e /.flatpak-info ] && command -v flatpak-spawn >/dev/null 2>&1; then
    flatpak-spawn --host "$@"
  else
    "$@"
  fi
}

grep -q "^ssh-ed25519 " release-keys.pub || { echo "release-keys.pub has no key: this copy could never update itself."; exit 1; }

echo "1/4 Building the optimized program…"
cargo build --release --locked

echo "2/4 Laying out the app folder…"
DIR="$WORK/Hearth.AppDir"
mkdir -p "$WORK"
[ -d "$DIR" ] && mv "$DIR" "$WORK/old-$(date +%s)"
mkdir -p "$DIR/usr/bin" "$DIR/usr/share/applications" "$DIR/usr/share/icons/hicolor/scalable/apps"
cp target/release/hearth "$DIR/usr/bin/hearth"
cp web/icon.svg "$DIR/hearth.svg"
cp web/icon.svg "$DIR/.DirIcon"
cp web/icon.svg "$DIR/usr/share/icons/hicolor/scalable/apps/hearth.svg"
cat > "$DIR/hearth.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Hearth
Comment=Your own servers for chat, calls and screen sharing
Exec=hearth
Icon=hearth
Categories=Network;Chat;InstantMessaging;
Terminal=false
StartupWMClass=hearth
EOF
cp "$DIR/hearth.desktop" "$DIR/usr/share/applications/hearth.desktop"
cat > "$DIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/hearth" "$@"
EOF
chmod 755 "$DIR/AppRun" "$DIR/usr/bin/hearth"

echo "3/4 Checking the AppImage starter…"
# Kept in the project, so a release never contains something fetched unseen.
# From github.com/AppImage/type2-runtime (MIT licence).
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $RUNTIME" | sha256sum -c --quiet

echo "4/4 Packing…"
mkdir -p "$APP/dist"
IMG="$WORK/hearth.squashfs"
[ -e "$IMG" ] && mv "$IMG" "$IMG.old"
host mksquashfs "$DIR" "$IMG" -root-owned -noappend -comp zstd -b 1M -quiet
cat "$RUNTIME" "$IMG" > "$OUT.part"
chmod 755 "$OUT.part"
mv "$OUT.part" "$OUT"
echo
echo "Done: $OUT ($(du -h "$OUT" | cut -f1))"
