#!/bin/bash
# A kernel bundle (README, "Another kernel"), which psboot boots for an image whose kernel the machine does not run:
# <out>/vmlinuz, cmdline, release, native, esp (with ESP=), and bundle.img, an archive the kernel unpacks after the
# image's initramfs: the kernel's modules, the firmware, bundle/initrd's unit, and bundle/run with RUN over it, which
# the unit puts in /run. The image's initramfs must start systemd (dracut's do).
# Usage: build/kernel-bundle.sh <modules: the kernel's <version>/ with its modules> <out>
#   NATIVE=<symbols>   the kernel configuration symbols by which an image's own kernel is one the machine runs
#                      (CONFIG_X86_PS5); an image's that sets none of them boots this bundle
#   KERNEL=<file>      the kernel (default: <modules>/<version>/vmlinuz)
#   CMDLINE=<file>     kernel arguments the entry gets where it names no such key, # for comments
#   FIRMWARE=<dir>     firmware as /usr/lib/firmware lays it out, looked up before the image's
#   RUN=<dir>          more files for /run: units in systemd/system, udev/rules.d, modprobe.d...
#   UPDATER=<program>  `<program> kernel` keeps the bundle current, daily (psboot-install, or a platform's installer)
#   ESP=<paths>        files on the ESP psboot was started from, unpacked after the archive (vendorfw/firmware.cpio)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODULES="$(realpath "$1")"
OUT="$(mkdir -p "$2" && realpath "$2")"
[ -n "${NATIVE:-}" ] || { echo "NATIVE: no symbols of the machine's own kernels" >&2; exit 1; }

mapfile -t kernels < <(find "$MODULES" -mindepth 1 -maxdepth 1 -type d)
[ "${#kernels[@]}" -eq 1 ] || { echo "expected one kernel's modules in $MODULES" >&2; exit 1; }
KDIR="${kernels[0]}"
KVER="$(basename "$KDIR")"
KERNEL="${KERNEL:-$KDIR/vmlinuz}"
[ -f "$KERNEL" ] || { echo "no kernel: $KERNEL" >&2; exit 1; }
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
A="$W/archive"
L="$A/usr/lib/psboot-kernel"

mkdir -p "$A/usr/lib/modules" "$L/firmware" "$A/etc/systemd/system/sysinit.target.wants"
# The modules only: the kernel is the bundle's vmlinuz, and the image's initramfs is its own.
cp -a "$KDIR" "$A/usr/lib/modules/"
rm -rf "$A/usr/lib/modules/$KVER"/{vmlinuz,initramfs.img,System.map,build,source}
if [ ! -s "$A/usr/lib/modules/$KVER/modules.dep" ]; then
    # depmod -b reads <base>/lib/modules.
    mkdir -p "$W/depmod/lib"
    ln -s "$A/usr/lib/modules" "$W/depmod/lib/modules"
    depmod -b "$W/depmod" "$KVER"
fi
[ -s "$A/usr/lib/modules/$KVER/modules.dep" ] || { echo "no modules.dep for $KVER" >&2; exit 1; }
[ -z "${FIRMWARE:-}" ] || cp -aL "$FIRMWARE/." "$L/firmware/"

cp -a "$ROOT/bundle/run" "$L/run"
[ -z "${RUN:-}" ] || cp -a "$RUN/." "$L/run/"
[ -z "${UPDATER:-}" ] || install -m 0755 "$UPDATER" "$L/run/psboot-kernel/update"
install -m 0755 "$ROOT/bundle/initrd/initrd.sh" "$L/initrd.sh"
install -m 0644 "$ROOT/bundle/initrd/psboot-kernel-initrd.service" "$A/etc/systemd/system/"
ln -s ../psboot-kernel-initrd.service "$A/etc/systemd/system/sysinit.target.wants/"

# Every file root's, as a package's are, and of one time: the same files make the same archive, which an update then
# leaves alone.
find "$A" -exec touch -h -d @0 {} +
(cd "$A" && find . -mindepth 1 | LC_ALL=C sort | cpio -o -H newc -R 0:0 --reproducible --quiet) | zstd -q -12 -T0 > "$W/bundle.img"
install -m 0644 "$KERNEL" "$OUT/vmlinuz"
install -m 0644 "$W/bundle.img" "$OUT/bundle.img"
{
    echo "# The bundle's firmware before the image's."
    echo "firmware_class.path=/run/psboot-kernel/firmware"
    [ -z "${CMDLINE:-}" ] || cat "$CMDLINE"
} > "$OUT/cmdline"
echo "$KVER" > "$OUT/release"
printf '%s\n' $NATIVE > "$OUT/native"
rm -f "$OUT/esp"
[ -z "${ESP:-}" ] || printf '%s\n' $ESP > "$OUT/esp"
echo "kernel bundle $KVER: $(du -h "$OUT/bundle.img" | cut -f1) archive in $OUT"
