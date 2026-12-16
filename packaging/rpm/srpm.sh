#!/bin/sh
# psboot's source RPM from this checkout's HEAD, for COPR or rpmbuild --rebuild without network: the tree, its crates
# vendored, build/sources.sh's downloads, the OpenSSL and libnl that wpa_supplicant links statically, and musl
# (for EL9, which has no musl-gcc).
# Usage: packaging/rpm/srpm.sh <outdir>   (needs git, cargo, rust-src, curl, rpmbuild)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.."
mkdir -p "$1"
out=$(realpath "$1")
commit=$(git rev-parse HEAD)
build=$(TZ=UTC git log -1 --abbrev=12 --date=format-local:%Y%m%d%H%M%S --format=%cdg%h)
# The last release is the workspace's version; at that release's own tag (v<version>) the package is the release.
release=$(sed -n '/^\[workspace.package\]/,/^version/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tagged=0
for tag in $(git tag -l --points-at HEAD 'v[0-9]*'); do
    [ "$tag" = "v$release" ] || { echo "srpm.sh: $tag is here, but the workspace is $release" >&2; exit 1; }
    tagged=1
done
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
git archive --prefix="psboot-$commit/" -o "$t/psboot-$commit.tar.gz" HEAD
manifests=$(git ls-files '*Cargo.lock' | sed 's/Cargo.lock$/Cargo.toml/' | grep -vx Cargo.toml | sed 's/^/--sync /')
global() { sed -n "s/^%global $1 //p" "$here/psboot.spec"; }
# std's own, for -Z build-std: this Rust's and those of std_rusts (their rust-src from static.rust-lang.org).
std="--sync $(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml"
for v in $(global std_rusts); do
    curl -sSfL "https://static.rust-lang.org/dist/rust-src-$v.tar.xz" | tar -xJ -C "$t"
    std="$std --sync $t/rust-src-$v/rust-src/lib/rustlib/src/rust/library/Cargo.toml"
done
# shellcheck disable=SC2086
RUSTC_BOOTSTRAP=1 cargo vendor -q --locked --versioned-dirs $manifests $std "$t/vendor" > /dev/null
tar -C "$t" -czf "$t/psboot-$commit-vendor.tar.gz" vendor
sh build/sources.sh "$t/sources"
tar -C "$t" -cf "$t/psboot-$commit-sources.tar" sources
o=$(global openssl) n=$(global libnl) m=$(global musl)
curl -sSfL "https://github.com/openssl/openssl/releases/download/openssl-$o/openssl-$o.tar.gz" -o "$t/openssl-$o.tar.gz"
curl -sSfL "https://github.com/thom311/libnl/releases/download/libnl$(echo "$n" | tr . _)/libnl-$n.tar.gz" \
    -o "$t/libnl-$n.tar.gz"
# Fedora's copy: musl.libc.org is often out of reach from CI runners.
curl -sSfL "https://src.fedoraproject.org/repo/pkgs/musl/musl-$m.tar.gz/sha512/$(global musl_sha512)/musl-$m.tar.gz" \
    -o "$t/musl-$m.tar.gz"
sed -e "s/^%global commit .*/%global commit $commit/" -e "s/^%global snapshot .*/%global snapshot $build/" \
    -e "s/^%global base .*/%global base $release/" -e "s/^%global tagged .*/%global tagged $tagged/" \
    "$here/psboot.spec" > "$t/psboot.spec"
rpmbuild -bs --define "_sourcedir $t" --define "_srcrpmdir $out" "$t/psboot.spec"
