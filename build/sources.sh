#!/bin/sh
# What the build downloads, into <dir>, for builds without network (PSBOOT_SOURCES=<dir>): the kernel and its signed
# checksums, hostap's wpa_supplicant and hostapd, dropbear at build/dropbear.sh's REV, U-Boot at uefi/u-boot.rev,
# and the libunwind build/musl.sh builds when rust-src has none. Checked where they are used.
# Usage: build/sources.sh <dir>
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$1"
out=$(realpath "$1")
v=$(cat "$here/kernel/version")
url=https://cdn.kernel.org/pub/linux/kernel/v${v%%.*}.x
curl -sSfL "$url/linux-$v.tar.xz" -o "$out/linux-$v.tar.xz"
curl -sSfL "$url/sha256sums.asc" -o "$out/sha256sums.asc"
h=$(sed -n 's/^V=//p' "$here/build/hostap.sh")
for p in wpa_supplicant hostapd; do
    curl -sSfL "https://w1.fi/releases/$p-$h.tar.gz" -o "$out/$p-$h.tar.gz"
done
u=$(sed -n 's/.* v=\([0-9.]*\) .*/\1/p' "$here/build/musl.sh")
curl -sSfL "https://github.com/llvm/llvm-project/releases/download/llvmorg-$u/libunwind-$u.src.tar.xz" \
    -o "$out/libunwind-$u.src.tar.xz"
rev=$(cat "$here/uefi/u-boot.rev")
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
git init -q "$t"
git -C "$t" fetch -q --depth 1 https://github.com/u-boot/u-boot "$rev"
git -C "$t" archive --prefix="u-boot-$rev/" -o "$out/u-boot-$rev.tar.gz" "$rev"
d=$(sed -n 's/^REV=//p' "$here/build/dropbear.sh")
git -C "$t" fetch -q --depth 1 https://github.com/mkj/dropbear "$d"
git -C "$t" archive --prefix="dropbear-$d/" -o "$out/dropbear-$d.tar.gz" "$d"
