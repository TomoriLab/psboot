#!/bin/sh
# psboot's source RPM from this checkout's HEAD, for COPR or rpmbuild --rebuild without network: the tree, its crates
# vendored, build/sources.sh's downloads, and the OpenSSL and libnl that wpa_supplicant links statically.
# Usage: packaging/rpm/srpm.sh <outdir>   (needs git, cargo, rust-src, curl, rpmbuild)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.."
mkdir -p "$1"
out=$(realpath "$1")
commit=$(git rev-parse HEAD)
build=$(TZ=UTC git log -1 --abbrev=12 --date=format-local:%Y%m%d%H%M%S --format=%cd-g%h)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
git archive --prefix="psboot-$commit/" -o "$t/psboot-$commit.tar.gz" HEAD
manifests=$(git ls-files '*Cargo.lock' | sed 's/Cargo.lock$/Cargo.toml/' | grep -vx Cargo.toml | sed 's/^/--sync /')
# std's own, for -Z build-std: from this rust-src, so the builds' Rust is to be this one.
std=$(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml
# shellcheck disable=SC2086
RUSTC_BOOTSTRAP=1 cargo vendor -q --locked --versioned-dirs $manifests --sync "$std" "$t/vendor" > /dev/null
tar -C "$t" -czf "$t/psboot-$commit-vendor.tar.gz" vendor
sh build/sources.sh "$t/sources"
tar -C "$t" -cf "$t/psboot-$commit-sources.tar" sources
global() { sed -n "s/^%global $1 //p" "$here/psboot.spec"; }
o=$(global openssl) n=$(global libnl)
curl -sSfL "https://github.com/openssl/openssl/releases/download/openssl-$o/openssl-$o.tar.gz" -o "$t/openssl-$o.tar.gz"
curl -sSfL "https://github.com/thom311/libnl/releases/download/libnl$(echo "$n" | tr . _)/libnl-$n.tar.gz" \
    -o "$t/libnl-$n.tar.gz"
sed -e "s/^%global commit .*/%global commit $commit/" -e "s/^%global snapshot .*/%global snapshot $build/" \
    "$here/psboot.spec" > "$t/psboot.spec"
rpmbuild -bs --define "_sourcedir $t" --define "_srcrpmdir $out" "$t/psboot.spec"
