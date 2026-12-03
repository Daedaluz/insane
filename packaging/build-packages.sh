#!/bin/sh
# Builds the release packages into dist/: Arch/CachyOS (makepkg, on this machine), Debian 13
# trixie and Ubuntu 26.04 resolute (in podman containers, so each links its own glibc).
#   packaging/build-packages.sh [arch] [trixie] [resolute]   (default: all three)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cache=${INSANE_PKG_CACHE:-$root/target/pkg-cache}
mkdir -p "$root/dist" "$cache/cargo" "$cache/rustup"
deb() { # image suffix
    podman run --rm -v "$root:/src:ro" -v "$root/target/pkg-$2:/out" \
        -v "$cache/cargo:/root/.cargo" -v "$cache/rustup:/root/.rustup" \
        "$1" /src/packaging/deb/build.sh "$2"
    cp "$root/target/pkg-$2/dist/"*.deb "$root/dist/"
}
for what in ${@:-arch trixie resolute}; do
    case $what in
        # --nodeps: rustup may be a user install (~/.cargo/bin), not the rustup package.
        arch) (cd "$root/packaging/arch" && makepkg -cf --nodeps && mv ./*.pkg.tar.zst "$root/dist/") ;;
        trixie) mkdir -p "$root/target/pkg-deb13" && deb docker.io/library/debian:trixie deb13 ;;
        resolute) mkdir -p "$root/target/pkg-ubuntu26.04" && deb docker.io/library/ubuntu:resolute ubuntu26.04 ;;
        *) echo "unknown package: $what" >&2; exit 2 ;;
    esac
done
ls -l "$root/dist"
