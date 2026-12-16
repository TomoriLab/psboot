#!/bin/bash
# Usage: build/kernel.sh <out>                psboot's kernel as <out>/lib/modules/<kver>/ (vmlinuz, modules)
#        build/kernel.sh update [<version>]  kernel/<arch>.config and kernel/version brought to that release
# PSBOOT_ARCH= or ARCH=x86_64|aarch64 (default: this machine's), KERNEL_SRC=<dir to keep the unpacked source in>
# KERNEL_TREE=<kernel source, used as it is, in place of kernel/version's>, KERNEL_CONFIG=<file: lines after kernel/<arch>.config's>
# PSBOOT_SOURCES=<dir: build/sources.sh's downloads, no network>, PSBOOT_JOBS=<make jobs, default nproc>
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
ARCH="${PSBOOT_ARCH:-${ARCH:-$(uname -m)}}"
case "$ARCH" in
x86_64) KARCH=x86_64 IMAGE=arch/x86/boot/bzImage TARGET=bzImage ;;
aarch64) KARCH=arm64 IMAGE=arch/arm64/boot/vmlinuz.efi TARGET=vmlinuz.efi ;;
*) echo "no $ARCH" >&2 && exit 1 ;;
esac
CONFIG="$HERE/kernel/$ARCH.config"
V="$(cat "$HERE/kernel/version")"
case "${1:-}" in
update)
    V="${2:-$V}"
    [ -z "${KERNEL_TREE:-}${KERNEL_CONFIG:-}" ] || { echo "update: kernel.org's source and kernel/$ARCH.config alone" >&2 && exit 1; }
    ;;
"") sed -n '2,6s/^# //p' "$0" >&2 && exit 2 ;;
*) OUT="$(realpath -m "$1")" && mkdir -p "$OUT" ;;
esac

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
SRC="$TMP/src"
[ -z "${KERNEL_SRC:-}" ] || SRC="$(realpath -m "$KERNEL_SRC")"
if [ -n "${KERNEL_TREE:-}" ]; then
    SRC="$(realpath "$KERNEL_TREE")"
elif [ "$(cat "$SRC/.psboot-version" 2>/dev/null)" != "$V" ]; then
    if [ -n "$(ls -A "$SRC" 2>/dev/null)" ] && [ ! -e "$SRC/.psboot-version" ]; then
        echo "$SRC: not empty, and not a source this script unpacked" >&2 && exit 1
    fi
    rm -rf "$SRC" && mkdir -p "$SRC"
    url="https://cdn.kernel.org/pub/linux/kernel/v${V%%.*}.x"
    get() { if [ -n "${PSBOOT_SOURCES:-}" ]; then cp "$PSBOOT_SOURCES/$1" "$TMP/$1"; else curl -sSfL "$url/$1" -o "$TMP/$1"; fi; }
    get "linux-$V.tar.xz" && get sha256sums.asc
    # kernel.org's checksum autosigner signs sha256sums.asc.
    gpg -q --dearmor < "$HERE/kernel/kernel.org-autosigner.asc" > "$TMP/keyring.gpg"
    gpgv -q --keyring "$TMP/keyring.gpg" --output - "$TMP/sha256sums.asc" | grep " linux-$V.tar.xz$" |
        sed "s|linux-$V.tar.xz|$TMP/linux-$V.tar.xz|" | sha256sum -c --quiet
    tar -xJf "$TMP/linux-$V.tar.xz" -C "$SRC" --strip-components=1
    rm "$TMP/linux-$V.tar.xz"
    echo "$V" > "$SRC/.psboot-version"
fi
k() { make -s -C "$SRC" ARCH="$KARCH" "$@"; }

# KERNEL_CONFIG's line for an option takes the place of kernel/<arch>.config's.
awk 'function opt(l) { return match(l, /CONFIG_[A-Za-z0-9_]+/) ? substr(l, RSTART, RLENGTH) : "" }
    FILENAME == ARGV[1] { set[opt($0)]; next } !(opt($0) != "" && opt($0) in set)' \
    "${KERNEL_CONFIG:-/dev/null}" "$CONFIG" > "$TMP/config"
[ -z "${KERNEL_CONFIG:-}" ] || cat "$KERNEL_CONFIG" >> "$TMP/config"
cp "$TMP/config" "$SRC/.config"
k olddefconfig
if [ "${1:-}" = update ]; then
    k savedefconfig
    cp "$SRC/defconfig" "$CONFIG"
    echo "$V" > "$HERE/kernel/version"
    exit
fi
# Every line kept: a release that drops or renames an option fails here, not on a machine.
lost="$(grep -vxFf "$SRC/.config" "$TMP/config" | grep -v '^# CONFIG_.* is not set$' || true)"
for o in $(grep -oE '^# CONFIG_[A-Za-z0-9_]+ is not set$' "$TMP/config" | cut -d' ' -f2); do
    grep -qE "^$o=" "$SRC/.config" && lost+=$'\n'"# $o is not set"
done
[ -z "${lost//$'\n'/}" ] || {
    printf "kernel/%s.config%s, not in %s's .config:\n%s\n" "$ARCH" "${KERNEL_CONFIG:+ and $KERNEL_CONFIG}" "${KERNEL_TREE:-$V}" "$lost" >&2
    exit 1
}

k -j"${PSBOOT_JOBS:-$(nproc)}" "$TARGET" modules
rm -rf "$OUT/lib/modules"
k INSTALL_MOD_PATH="$OUT" INSTALL_MOD_STRIP=1 modules_install
KVER="$(k kernelrelease)"
rm -f "$OUT/lib/modules/$KVER/build" "$OUT/lib/modules/$KVER/source"
cp "$SRC/$IMAGE" "$OUT/lib/modules/$KVER/vmlinuz"
cp "$SRC/.config" "$OUT/lib/modules/$KVER/config"
ls -l "$OUT/lib/modules/$KVER/vmlinuz"
