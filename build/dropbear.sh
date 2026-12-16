#!/bin/bash
# Static dropbear (the remote plugin's SSH server) from Dropbear's repository at REV, with musl-gcc (Debian and
# Ubuntu: musl-tools): one program that is dropbear, and dropbearkey when run by that name. Public keys only: no
# password logins, no forwarding, no SFTP, no zlib.
# Usage: build/dropbear.sh <out>
#   PSBOOT_SOURCES=<dir: build/sources.sh's downloads, no network>, PSBOOT_JOBS=<make jobs, default nproc>
set -euo pipefail

# DROPBEAR_2026.95
REV=c83774d6d8271172def0d430af521b4605133e0d
OUT="$(realpath -m "$1")"
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
mkdir -p "$OUT" "$W/src"
if [ -n "${PSBOOT_SOURCES:-}" ]; then
    tar -xzf "$PSBOOT_SOURCES/dropbear-$REV.tar.gz" -C "$W/src" --strip-components=1
else
    git -C "$W/src" init -q
    git -C "$W/src" fetch -q --depth 1 https://github.com/mkj/dropbear "$REV"
    git -C "$W/src" checkout -q FETCH_HEAD
fi
cat > "$W/src/localoptions.h" << 'EOF'
#define DROPBEAR_SVR_PASSWORD_AUTH 0
#define DROPBEAR_SVR_LOCALTCPFWD 0
#define DROPBEAR_SVR_REMOTETCPFWD 0
#define DROPBEAR_SVR_AGENTFWD 0
#define DROPBEAR_SFTPSERVER 0
#define INETD_MODE 0
#define DO_MOTD 0
EOF
cd "$W/src"
./configure -q CC=musl-gcc --enable-static --disable-zlib --disable-shadow --disable-lastlog \
    --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx --disable-loginfunc --disable-pututline \
    --disable-pututxline > "$W/configure.log" 2>&1 || { tail -30 "$W/configure.log"; exit 1; }
make -s -j"${PSBOOT_JOBS:-$(nproc)}" PROGRAMS="dropbear dropbearkey" MULTI=1 > "$W/make.log" 2>&1 ||
    { tail -30 "$W/make.log"; exit 1; }
strip -o "$OUT/dropbear" dropbearmulti
ls -l "$OUT"
