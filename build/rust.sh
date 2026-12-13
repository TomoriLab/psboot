#!/bin/sh
# psboot's programs small, as they go in every UKI and plugin: std (or core and alloc) built with them for size,
# no unwind tables (a panic aborts); psboot, psboot-live, psbootctl and psboot-install static on musl, not PIE, and
# so psboot-build, which then runs on any Linux of its machine's (in Alpine, on glibc).
# Usage: build/rust.sh x86_64|aarch64
#        -> target/<arch>-unknown-linux-musl/release/{psboot,psboot-live,psbootctl,psboot-build,psboot-install},
#           plugins/target/<arch>-unknown-linux-gnu/release/*.so
# psboot-install's TLS has C in it: musl-gcc (musl-tools) compiles it.
set -eu
m=$1-unknown-linux-musl g=$1-unknown-linux-gnu
rustup component add rust-src
rustup target add "$m" "$g"
export RUSTC_BOOTSTRAP=1
RUSTFLAGS="-C force-unwind-tables=no -C relocation-model=static" \
    cargo build --locked --release -p psboot -p psboot-live -p psbootctl -p psboot-build --target "$m" \
    -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
# psboot-install apart: the psboot-blk feature it adds partitions with, write, would otherwise reach psboot, which
# writes no partition table.
tree=$(cargo tree --locked -p psboot -p psboot-live -p psbootctl -p psboot-build -e features -i psboot-blk)
case "$tree" in
*'psboot-blk feature "write"'*) echo "psboot-blk's write feature reaches psboot" >&2 && exit 1 ;;
esac
env "CC_$1_unknown_linux_musl=musl-gcc" RUSTFLAGS="-C force-unwind-tables=no -C relocation-model=static" \
    cargo build --locked --release -p psboot-install --target "$m" \
    -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
RUSTFLAGS="-C force-unwind-tables=no" cargo build --locked --release --manifest-path plugins/Cargo.toml --target "$g" \
    -Z build-std=core,alloc -Z build-std-features=optimize_for_size
