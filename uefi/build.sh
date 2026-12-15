#!/bin/sh
# Usage: uefi/build.sh <out> [x86_64|aarch64]
#   UBOOT=<U-Boot tree, used as it is>, SHIM=<a machine's crate in place of pc/, with its u-boot.config>
#   KEPT=<directory: its <target> is used, else it gets the one built here; one for each source, patch and config>
#   In place of psboot's U-Boot: UBOOT_REPO=<git URL>, UBOOT_REV=<commit>, UBOOT_PATCH=<file, or empty for none>,
#   UBOOT_DEFCONFIG=<name: the tree's configs/<name>_defconfig>, UBOOT_CONFIG=<file: lines added to it, in a copy>,
#   UBOOT_TARGET=<make target, the file the shim or (aarch64) <out> is> (default u-boot.bin)
#   PSBOOT_SOURCES=<dir: build/sources.sh's downloads, no network>, PSBOOT_JOBS=<make jobs, default nproc>,
#   PSBOOT_BUILD=<psboot-build, else cargo runs this checkout's>
set -eu
out=$(realpath "$1")
cfg=psboot cross= bin=${UBOOT_TARGET:-u-boot.bin}
case "${2:-x86_64}" in
aarch64) cfg=psboot_arm64 ;;
esac
[ "$cfg" = psboot ] || [ "$(uname -m)" = aarch64 ] || cross=aarch64-linux-gnu-
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# CONFIG_<$1> from the U-Boot script $2: its lines joined into one, @NAME@ (@NAME+8@) the address of bda::NAME (+8).
script() {
    bda=$(sed -n 's/^pub const \([A-Z_]*\): u64 = 0x\([0-9a-f]*\);$/\1 \2/p' "$here/src/bda.rs" |
        while read -r n v; do printf 's/@%s@/%x/g; s/@%s+8@/%x/g; ' "$n" $((0x$v)) "$n" $((0x$v + 8)); done)
    line=$(sed -e 's/^[[:space:]]*//' -e '/^#/d' -e '/^$/d' -e "$bda" "$here/$2" |
        awk '{ printf "%s%s", sep, $0; sep = /(then|else|do)$/ ? " " : "; " }')
    case $line in *@*) echo "$2: $line" >&2; exit 1 ;; esac
    printf 'CONFIG_%s="%s"\n' "$1" "$(printf '%s' "$line" | sed 's/[\\"]/\\&/g')"
}
# $1 after the config, which loses its own lines for the symbols $1 sets: Kconfig warns of one it meets twice.
add() {
    sed -n 's/^\(CONFIG_[A-Za-z0-9_]*\)=.*/\1/p; s/^# \(CONFIG_[A-Za-z0-9_]*\) is not set$/\1/p' "$1" |
        while read -r s; do sed -i "/^$s=/d; /^# $s is not set\$/d" "$UBOOT/configs/${cfg}_defconfig"; done
    cat "$1" >> "$UBOOT/configs/${cfg}_defconfig"
}
[ -n "${UBOOT:-}" ] || [ ! -f "${KEPT:-}/$bin" ] || UBOOT=$KEPT
if [ -z "${UBOOT:-}" ]; then
    UBOOT=$work/u-boot rev=${UBOOT_REV:-$(cat "$here/u-boot.rev")}
    git init -q "$UBOOT"
    if [ -n "${PSBOOT_SOURCES:-}" ]; then
        tar -xzf "$PSBOOT_SOURCES/u-boot-$rev.tar.gz" -C "$UBOOT" --strip-components=1
    else
        git -C "$UBOOT" fetch -q --depth 1 "${UBOOT_REPO:-https://github.com/u-boot/u-boot}" "$rev"
        git -C "$UBOOT" checkout -q FETCH_HEAD
    fi
    patch=${UBOOT_PATCH-$here/u-boot.patch}
    [ -z "${UBOOT_PATCH:-}" ] || patch=$(realpath "$UBOOT_PATCH")
    [ -z "$patch" ] || git -C "$UBOOT" apply "$patch"
    # A new file, not one of the tree's: U-Boot's version says -dirty for a changed one.
    if [ -n "${UBOOT_DEFCONFIG:-}" ]; then
        cp "$UBOOT/configs/${UBOOT_DEFCONFIG}_defconfig" "$UBOOT/configs/${cfg}_defconfig"
    else
        cp "$here/${cfg}_defconfig" "$UBOOT/configs/"
    fi
    [ "$cfg" != psboot ] || { script BOOTCOMMAND bootcmd.cmd && script PREBOOT preboot.cmd; } >> "$UBOOT/configs/${cfg}_defconfig"
    [ ! -f "${SHIM:-}/u-boot.config" ] || add "$SHIM/u-boot.config"
    [ -z "${UBOOT_CONFIG:-}" ] || add "$UBOOT_CONFIG"
    make -s -C "$UBOOT" ${cross:+CROSS_COMPILE=$cross} "${cfg}_defconfig"
    make -s -C "$UBOOT" ${cross:+CROSS_COMPILE=$cross} -j"${PSBOOT_JOBS:-$(nproc)}" "$bin"
    [ -z "${KEPT:-}" ] || { mkdir -p "$KEPT" && cp "$UBOOT/$bin" "$KEPT/"; }
fi
if [ "$cfg" != psboot ]; then
    cp "$UBOOT/$bin" "$out"
    exit
fi
# A Rust without this target's core (a distribution's) builds it from rust-src.
std=
ls "$(rustc --print target-libdir --target x86_64-unknown-none)"/libcore-*.rlib > /dev/null 2>&1 || std="-Z build-std=core"
UBOOT_BIN=$(realpath "$UBOOT/$bin") RUSTC_BOOTSTRAP=1 cargo build -q --release --locked --target x86_64-unknown-none \
    --manifest-path "${SHIM:-$here/pc}/Cargo.toml" --target-dir "$work/target" $std
cd "$work"
ld -T "$here/shim.ld" -static -z noexecstack --no-warn-rwx-segments --gc-sections -u _start \
    target/x86_64-unknown-none/release/*.a -o shim.elf
# Linked at 0 and loaded anywhere: only the GOT (head.s fixes it) may hold addresses.
# Drop the "[ N]" column first: it is two awk fields below 10.
bad=$(readelf -SW shim.elf | sed -n 's/^ *\[ *[0-9]*\] //p' | awk '$7 ~ /A/ && $1 !~ /^\.(text|rodata|got|bss)$/ {print $1}')
[ -z "$bad" ] || { echo "shim.elf: unexpected $bad" >&2; exit 1; }
# The hook runs copied elsewhere (hook()): no calls (a memset through the GOT) or %rip addressing.
sym() { nm shim.elf | awk -v s="$1" '$3 == s {print "0x" $1}'; }
start=$(sym hook_start) stop=$(sym hook_end)
if [ "$start" != "$stop" ] && objdump -d --start-address="$start" --stop-address="$stop" shim.elf | grep -E 'call|%rip'; then
    echo "shim.elf: the hook reaches outside itself" >&2
    exit 1
fi
# hook() copies it to FREE, where SCRATCH follows 64 KiB on (src/lib.rs).
[ $((stop - start)) -le $((0x10000)) ] || { echo "shim.elf: the hook is over 64 KiB" >&2; exit 1; }
objcopy -O binary shim.elf shim.bin
gcc -c "$here/setup.S" -o setup.o
ld -Ttext=0 -static setup.o -o setup.elf
objcopy -O binary -j .text setup.elf setup.bin
end=$((0x$(nm shim.elf | awk '$3=="_end"{print $1}')))
# Loaded at 0x100000 (BIOS loaders) or 0x200000 (kexec): stay below RESV.
[ $((0x200000 + end)) -le $((0x800000)) ] || { echo "shim too big: overlaps RESV" >&2; exit 1; }
if [ -n "${PSBOOT_BUILD:-}" ]; then
    "$PSBOOT_BUILD" uboot-shim setup.bin shim.bin "$end" "$out"
else
    cargo run -q --locked --manifest-path "$here/../Cargo.toml" --target-dir "$work/target" -p psboot-build -- \
        uboot-shim setup.bin shim.bin "$end" "$out"
fi
