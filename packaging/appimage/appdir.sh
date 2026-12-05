#!/bin/sh
# Makes the AppImage's folder in an Ubuntu 22.04 container (as root), so it runs on systems
# with glibc 2.35 or newer: the program, the built-in SANE (it finds its own folders wherever
# the AppImage is mounted) and libusb. The window system, EGL and Vulkan come from the host.
# packaging/appimage/build.sh runs it with podman; the toolchain is mounted in.
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -qq -y --no-install-recommends ca-certificates git build-essential pkg-config \
    autoconf autoconf-archive automake libtool gettext autopoint python3 libusb-1.0-0-dev \
    patchelf >/dev/null
export CARGO_TARGET_DIR=/out/target CARGO_HOME=/root/.cargo RUSTUP_HOME=/root/.rustup
cd /src
app=/out/AppDir
rm -rf "$app"
packaging/stage.sh "$app"
# libusb for the built-in SANE, found next to it through RUNPATH.
cp -L "$(ldconfig -p | sed -n 's|.*libusb-1.0.so.0 (libc6,x86-64) => ||p' | head -1)" "$app/usr/lib/libusb-1.0.so.0"
install -Dm644 -t "$app/usr/share/licenses/insane/libusb" licenses/libusb/COPYING
sane=$app/usr/lib/insane/sane/lib
for f in "$sane"/libsane.so.1.* "$sane"/sane/*.so.1.*; do
    case $f in */lib/sane/*) patchelf --set-rpath '$ORIGIN/../../../..' "$f" ;; *) patchelf --set-rpath '$ORIGIN/../../..' "$f" ;; esac
done
cp packaging/insane.desktop packaging/insane.svg "$app/"
ln -sf insane.svg "$app/.DirIcon"
ln -sf usr/bin/insane "$app/AppRun"
echo "AppDir ready: $(du -sh "$app" | cut -f1)"
