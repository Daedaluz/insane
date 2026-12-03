#!/bin/sh
# Builds dist/inSANE-VERSION-x86_64.AppImage: the folder in an Ubuntu 22.04 container
# (appdir.sh), then appimagetool on this machine. APPIMAGETOOL: the appimagetool AppImage
# (https://github.com/AppImage/appimagetool/releases), default target/tools/appimagetool.
# The Rust toolchain (rustup from ~/.cargo/bin, toolchains in target/pkg-cache/rustup) is
# mounted into the container.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
tool=${APPIMAGETOOL:-$root/target/tools/appimagetool}
cache=${INSANE_PKG_CACHE:-$root/target/pkg-cache}
out=$root/target/pkg-appimage
rustup=$(command -v rustup)
mkdir -p "$root/dist" "$out" "$cache/cargo" "$cache/rustup"
podman run --rm -v "$root:/src:ro" -v "$out:/out" \
    -v "$cache/cargo:/root/.cargo" -v "$cache/rustup:/root/.rustup" \
    -v "$rustup:/usr/local/bin/rustup:ro" \
    docker.io/library/ubuntu:jammy sh -c '
        for t in cargo rustc rustdoc; do ln -sf /usr/local/bin/rustup /usr/local/bin/$t; done
        exec /src/packaging/appimage/appdir.sh'
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
ARCH=x86_64 "$tool" --appimage-extract-and-run --no-appstream "$out/AppDir" "$root/dist/inSANE-$version-x86_64.AppImage"
ls -l "$root/dist/inSANE-$version-x86_64.AppImage"
