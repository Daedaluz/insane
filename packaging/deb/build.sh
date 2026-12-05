#!/bin/sh
# Builds the inSANE .deb inside a Debian or Ubuntu container (as root), from the source tree at
# /src, into /out. packaging/build-packages.sh runs it with podman.
#   packaging/deb/build.sh SUFFIX      (SUFFIX: the version's distribution part, e.g. deb13)
set -eu
suffix=$1
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -qq -y --no-install-recommends ca-certificates git rustup build-essential \
    pkg-config autoconf autoconf-archive automake libtool gettext autopoint libusb-1.0-0-dev \
    python3 dpkg-dev >/dev/null
export CARGO_TARGET_DIR=/out/target-$suffix
cd /src
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install >/dev/null
stage=$(mktemp -d)
packaging/stage.sh "$stage"

# Debian's place for the licences; the texts themselves are in /usr/share/licenses/insane.
cat > "$stage/usr/share/doc/insane/copyright" <<'COPYRIGHT'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: inSANE
Source: https://github.com/Daedaluz/insane

Files: *
Copyright: inSANE contributors
License: MIT or Apache-2.0
 See /usr/share/licenses/insane/LICENSE-MIT and LICENSE-APACHE.

Files: usr/bin/insane
Copyright: inSANE contributors, and the authors of the Rust crates compiled in
License: MIT or Apache-2.0, and each crate's licence
 The crates and their licence texts: /usr/share/licenses/insane/rust-crates.txt.

Files: usr/lib/insane/sane/*
Copyright: the SANE authors
License: GPL-2.0+ with the SANE exception
 Built from https://gitlab.com/daedaluz/sane-backends at the commit in
 /usr/share/licenses/insane/sane-backends/SOURCE. On Debian systems the GPL-2 is
 in /usr/share/common-licenses/GPL-2; SANE's own texts and its exception are in
 /usr/share/licenses/insane/sane-backends/.
COPYRIGHT

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)-${DEB_REVISION:-2}~$suffix
# The libraries the program and the built-in SANE link; the window system, EGL and Vulkan
# are opened at run time.
work=$(mktemp -d)
mkdir "$work/debian"
printf 'Source: insane\n\nPackage: insane\nArchitecture: amd64\n' > "$work/debian/control"
shlibs=$(cd "$work" && dpkg-shlibdeps -O -l"$stage/usr/lib/insane/sane/lib" \
    -e"$stage/usr/bin/insane" $(find "$stage/usr/lib/insane/sane/lib" -name '*.so.*' -type f | sed 's/^/-e/') \
    2>/dev/null | sed -n 's/^shlibs:Depends=//p')
size=$(du -sk "$stage" | cut -f1)
mkdir -p "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: insane
Version: $version
Architecture: amd64
Maintainer: Daedaluz <Daedaluz@users.noreply.github.com>
Installed-Size: $size
Depends: $shlibs, libvulkan1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libwayland-client0, libwayland-egl1
Recommends: libsane1, mesa-vulkan-drivers | vulkan-icd, xdg-desktop-portal
Section: graphics
Priority: optional
Homepage: https://github.com/Daedaluz/insane
Description: film scanning with infrared dust removal (LaMa)
 inSANE scans slides on the Plustek OpticFilm 8200i (and other SANE film
 scanners) in colour and infrared, aligns the passes, writes a 16-bit RGBI
 TIFF, finds the dust in the infrared and removes it with LaMa on the GPU,
 working beside PhotoCraft. It includes a built-in SANE with the 8200i fixes
 in /usr/lib/insane/sane; libsane1 provides the udev rules for USB access.
CONTROL
mkdir -p /out/dist
# No "~" in the file name: GitHub releases turn it into ".".
dpkg-deb --root-owner-group -Zxz --build "$stage" "/out/dist/insane_$(echo "$version" | tr "~" .)_amd64.deb"
