#!/bin/sh
# psboot's programs small, as they go in every UKI and plugin: std (or core and alloc) built with them for size,
# no unwind tables (a panic aborts); psboot, psboot-live and psbootctl static on musl, not PIE, and so psboot-build,
# which then runs on any Linux of its machine's (in Alpine, on glibc).
# Usage: build/rust.sh x86_64|aarch64
#        -> target/<arch>-unknown-linux-musl/release/{psboot,psboot-live,psbootctl,psboot-build},
#           plugins/target/<arch>-unknown-linux-gnu/release/*.so
#   FEATURES=<feature>,...  psboot's cargo features besides its default ones (install: a platform's that ships psboot-install)
set -eu
m=$1-unknown-linux-musl g=$1-unknown-linux-gnu
if command -v rustup > /dev/null; then
    rustup component add rust-src
    rustup target add "$m" "$g"
fi
export RUSTC_BOOTSTRAP=1
musl=
if ! ls "$(rustc --print target-libdir --target "$m")"/libstd-*.rlib > /dev/null 2>&1; then
    # A Rust without musl's std (a distribution's): std from rust-src, its libunwind too, linked by musl-gcc.
    u=$(realpath -m "${CARGO_TARGET_DIR:-target}/$m-unwind") src=$(rustc --print sysroot)/lib/rustlib/src/rust/src/llvm-project/libunwind
    mkdir -p "$u"
    if [ ! -d "$src" ]; then
        # Fedora's rust-src leaves LLVM out: libunwind's last release of its own.
        v=21.1.8 t=$u/libunwind.tar.xz
        if [ -n "${PSBOOT_SOURCES:-}" ]; then
            cp "$PSBOOT_SOURCES/libunwind-$v.src.tar.xz" "$t"
        else
            curl -sSfL "https://github.com/llvm/llvm-project/releases/download/llvmorg-$v/libunwind-$v.src.tar.xz" -o "$t"
        fi
        echo "03e8adc6c3bdde657dcaedc94886ea70d1f7d551d622fcd8a36a8300e5c36cbc  $t" | sha256sum -c --quiet
        tar -xJf "$t" -C "$u" && src=$u/libunwind-$v.src
    fi
    f="-O2 -fno-exceptions -funwind-tables -fvisibility=hidden -D_LIBUNWIND_IS_NATIVE_ONLY -DNDEBUG -I$src/include"
    for c in UnwindLevel1.c UnwindLevel1-gcc-ext.c Unwind-sjlj.c UnwindRegistersRestore.S UnwindRegistersSave.S; do
        musl-gcc $f -std=c99 -c "$src/src/$c" -o "$u/$c.o"
    done
    musl-gcc -x c++ $f -std=c++17 -fno-rtti -nostdinc++ -c "$src/src/libunwind.cpp" -o "$u/libunwind.cpp.o"
    rm -f "$u/libunwind.a" && ar rcs "$u/libunwind.a" "$u"/*.o
    musl="-C linker=musl-gcc -C link-self-contained=no -L $u"
    export "CC_$(echo "$m" | tr - _)=musl-gcc"
fi
RUSTFLAGS="-C force-unwind-tables=no -C relocation-model=static $musl" \
    cargo build --locked --release -p psboot -p psboot-live -p psbootctl -p psboot-build --target "$m" \
    ${FEATURES:+--features "$(echo "$FEATURES" | sed 's/[^,]*/psboot\/&/g')"} \
    -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
RUSTFLAGS="-C force-unwind-tables=no" cargo build --locked --release --manifest-path plugins/Cargo.toml --target "$g" \
    -Z build-std=core,alloc -Z build-std-features=optimize_for_size
