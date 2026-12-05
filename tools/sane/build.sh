#!/bin/sh
# Builds inSANE's built-in SANE: libsane with only the genesys backend (the OpticFilm
# 8200i's), from a sane-backends branch with the 8200i fixes, installed into
# ~/.local/share/insane/sane (or $INSANE_SANE_DIR). Its backend and config folders are
# compiled in, so inSANE can switch between it and the system's SANE while running.
# The packages build it with INSANE_SANE_DIR=/usr/lib/insane/sane and DESTDIR set.
#   tools/sane/build.sh [SOURCE [BRANCH]]
# SOURCE: a sane-backends git URL or local clone (default: the fork with the fixes).
# Needs: a C/C++ compiler, autoconf, autoconf-archive, automake, libtool, gettext (autopoint),
# pkg-config, Python 3, libusb-1.0 (with headers).
set -eu
src=${1:-https://gitlab.com/daedaluz/sane-backends.git}
branch=${2:-genesys-opticfilm-8200i-gray-exposure}
prefix=${INSANE_SANE_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/insane/sane}
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
git clone --quiet --depth 1 --branch "$branch" "$src" "$work/src" 2>/dev/null ||
    git clone --quiet --shared --branch "$branch" "$src" "$work/src"
cd "$work/src"
./autogen.sh >/dev/null
# The usual build, with only the genesys backend: libsane (the dll front end) and
# lib/sane/libsane-genesys, which it loads (privately) from its own folder.
BACKENDS=genesys ./configure --quiet \
    --prefix="$prefix" --sysconfdir="$prefix/etc" --localstatedir="$prefix/var" \
    --disable-locking --disable-nls \
    --without-snmp --without-avahi --without-v4l --without-gphoto2 --with-usb
make -s -j"$(nproc)" -C lib
make -s -j"$(nproc)" -C sanei
make -s -j"$(nproc)" -C backend
# DESTDIR stages the install for a package (the folders compiled in stay $prefix).
make -s -C backend install DESTDIR="${DESTDIR:-}"
mkdir -p "${DESTDIR:-}$prefix/etc/sane.d"
printf 'genesys\n' > "${DESTDIR:-}$prefix/etc/sane.d/dll.conf"
# Where it came from, for the licence (GPL-2.0-or-later): the source is that commit.
printf 'sane-backends, built by inSANE (tools/sane/build.sh)\nsource: %s\nbranch: %s\ncommit: %s\n' \
    "$src" "$branch" "$(git rev-parse HEAD)" > "${DESTDIR:-}$prefix/SOURCE"
echo "built-in SANE ($branch): ${DESTDIR:-}$prefix/lib/libsane.so.1"
