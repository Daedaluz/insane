#!/bin/sh
# Stages inSANE for a package into DEST: the program, the built-in SANE (in
# /usr/lib/insane/sane), the desktop entry, the docs and licences (ours and third parties').
#   packaging/stage.sh DEST
# Builds with CARGO_TARGET_DIR (default target/) and needs what tools/sane/build.sh needs.
set -eu
dest=$(realpath -m "$1")
root=$(cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
cd "$root"
./build.sh
INSANE_SANE_DIR=/usr/lib/insane/sane DESTDIR="$dest" tools/sane/build.sh "${SANE_SOURCE:-https://gitlab.com/daedaluz/sane-backends.git}"
install -Dm755 "$target/release/insane" "$dest/usr/bin/insane"
install -Dm644 packaging/insane.desktop "$dest/usr/share/applications/insane.desktop"
install -Dm644 packaging/insane.svg "$dest/usr/share/icons/hicolor/scalable/apps/insane.svg"
install -Dm644 README.md "$dest/usr/share/doc/insane/README.md"
install -Dm644 LICENSE-MIT "$dest/usr/share/licenses/insane/LICENSE-MIT"
install -Dm644 LICENSE-APACHE "$dest/usr/share/licenses/insane/LICENSE-APACHE"
# The third-party licences: the crates in the program and the built-in SANE (with the
# commit it was built from). libusb's is added where it is bundled (the AppImage).
lic=$dest/usr/share/licenses/insane
install -Dm644 licenses/README.md "$lic/THIRD-PARTY.md"
install -Dm644 licenses/rust-crates.txt "$lic/rust-crates.txt"
install -Dm644 -t "$lic/sane-backends" licenses/sane-backends/COPYING licenses/sane-backends/LICENSE
mv "$dest/usr/lib/insane/sane/SOURCE" "$lic/sane-backends/SOURCE"
# The built-in SANE needs no headers, static libraries or libtool files.
find "$dest/usr/lib/insane/sane" \( -name '*.la' -o -name '*.a' \) -delete
rm -rf "$dest/usr/lib/insane/sane/include" "$dest/usr/lib/insane/sane/share/man"
strip --strip-unneeded "$dest/usr/bin/insane" "$dest"/usr/lib/insane/sane/lib/*.so.* "$dest"/usr/lib/insane/sane/lib/sane/*.so.* 2>/dev/null || true
