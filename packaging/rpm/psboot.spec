# packaging/rpm/srpm.sh fills these four in from git: the commit, its time and hash, the last release (the workspace's
# version) and whether the commit is that release's own tag.
%global commit 0000000000000000000000000000000000000000
%global snapshot 19700101000000-g000000000000
%global base 0.1.0
%global tagged 0
%global openssl 3.5.10
%global libnl 3.12.0
%global musl 1.2.6
%global musl_sha512 1adad96eddb3a2eb0cacb3e363b0046568925fcdd75cf8b0503f2139df1f693d64730779ca0ce8131b7624ab2d37f4247bb1d3393c523de6e30d2b1d7732555c
# Rusts besides srpm.sh's whose std crates (-Z build-std) it vendors too: EL's.
%global std_rusts 1.97.1
%global shortcommit %(c=%{commit}; echo ${c:0:7})
%global date %(b=%{snapshot}; echo ${b:0:12})
# The images, plugins and static programs go in as psboot's build makes them: not stripped, no debuginfo.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
# Static links (wpa_supplicant, musl) take no hardening flags meant for shared objects.
%undefine _auto_set_build_flags

Name:           psboot
# A release is its own version, with no build id in psboot either; a commit after it sorts after it and before the next.
%if %{tagged}
Version:        %{base}
%global build_id %{nil}
%else
Version:        %{base}^%{date}g%{shortcommit}
%global build_id %{snapshot}
%endif
Release:        1%{?dist}
Summary:        Boot loader that is a small Linux: boot menu, unified kernel images, plugins
License:        Apache-2.0 AND GPL-2.0-only AND GPL-2.0-or-later AND BSD-3-Clause AND LGPL-2.1-only AND (MIT OR Apache-2.0)
URL:            https://github.com/psboot-dev/psboot
Source0:        psboot-%{commit}.tar.gz
Source1:        psboot-%{commit}-vendor.tar.gz
Source2:        psboot-%{commit}-sources.tar
Source3:        openssl-%{openssl}.tar.gz
Source4:        libnl-%{libnl}.tar.gz
Source5:        musl-%{musl}.tar.gz
ExclusiveArch:  x86_64 aarch64

BuildRequires:  cargo rust rust-src lld
%if 0%{?fedora}
%ifarch x86_64
BuildRequires:  rust-std-static-x86_64-unknown-none
%endif
%endif
# EPEL 9 has no musl: built here, as OpenSSL is.
%if 0%{?rhel} != 9
BuildRequires:  musl-gcc musl-libc-static
%endif
BuildRequires:  gcc gcc-c++ make perl glibc-static
BuildRequires:  bc bison flex elfutils-libelf-devel openssl openssl-devel gnutls-devel libuuid-devel
BuildRequires:  python3
BuildRequires:  gnupg2 git-core kmod cpio zstd xz zip busybox pkgconf-pkg-config systemd-rpm-macros
Requires:       kmod
Recommends:     %{name}-images = %{version}-%{release}
Recommends:     busybox

%description
psboot is a boot loader built from a Linux kernel and a small initramfs. It
finds Boot Loader Specification entries and unified kernel images on local
disks and starts the chosen one with kexec. This package has psbootctl, which
installs psboot on the ESP and manages its settings, psboot-build, and the
optional systemd units. Nothing is installed on the ESP and the units stay
disabled until you enable them.

%package images
Summary:        psboot's unified kernel images, plugins and U-Boot shim
License:        Apache-2.0 AND GPL-2.0-only AND GPL-2.0-or-later AND BSD-3-Clause AND LGPL-2.1-only AND (MIT OR Apache-2.0)

%description images
psboot as it goes on an ESP, in /usr/lib/psboot: the standard and minimal
unified kernel images (psboot.efi is the standard one), their kernels and
initramfs images, the plugins, the ESP layout as a zip, and the U-Boot shim
for machines without UEFI. The images are not signed for Secure Boot.

%prep
echo "809c73022dfbda5dc7c6c6908cb838d59cbbace61c02f4e6b5cbf0b3c456ca03  %{SOURCE3}" | sha256sum -c
echo "fc51ca7196f1a3f5fdf6ffd3864b50f4f9c02333be28be4eeca057e103c0dd18  %{SOURCE4}" | sha256sum -c
echo "%{musl_sha512}  %{SOURCE5}" | sha512sum -c
%setup -q -n psboot-%{commit} -a 1 -a 2 -a 3 -a 4 -a 5
mkdir -p .cargo-home
cat > .cargo-home/config.toml <<EOT
[source.crates-io]
replace-with = "vendored"
[source.vendored]
directory = "$PWD/vendor"
[net]
offline = true
EOT

%build
# No git above this tree names the build: a release has none.
export CARGO_HOME=$PWD/.cargo-home PSBOOT_SOURCES=$PWD/sources PSBOOT_JOBS=%{_smp_build_ncpus} BUILD=%{build_id}
export GIT_CEILING_DIRECTORIES=$PWD
RUSTC_BOOTSTRAP=1 cargo metadata -q --locked --format-version 1 > /dev/null \
    --manifest-path "$(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml" ||
    { echo "std's crates of $(rustc -V) are not vendored: add its version to std_rusts" >&2; exit 1; }
%if 0%{?rhel} == 9
(cd musl-%{musl} && ./configure -q --prefix="$PWD/../musl" --disable-shared && make -s -j%{_smp_build_ncpus} &&
    make -s install)
export PATH=$PWD/musl/bin:$PATH
%endif
# OpenSSL and libnl for the static wpa_supplicant: Fedora has neither as a static library.
s=$PWD/static
(cd openssl-%{openssl} && ./Configure --prefix="$s" --libdir=lib no-shared no-tests no-docs &&
    make -s -j%{_smp_build_ncpus} && make -s install_sw)
(cd libnl-%{libnl} && ./configure -q --prefix="$s" --disable-shared --enable-static --disable-cli &&
    make -s -j%{_smp_build_ncpus} && make -s install)
PKG_CONFIG_PATH=$s/lib/pkgconfig CPATH=$s/include LIBRARY_PATH=$s/lib bash build/hostap.sh work/hostap
bash build/kernel.sh work/kernel
UBOOT_SHIM=work/release/uboot-shim HOSTAP=work/hostap sh build/psboot.sh %{_arch} work/kernel work/release

%install
r=target/%{_arch}-unknown-linux-musl/release
install -Dm755 -t %{buildroot}%{_bindir} $r/psbootctl $r/psboot-build
install -Dm644 -t %{buildroot}%{_unitdir} crates/psbootctl/rootfs/usr/lib/systemd/system/*.service
install -d %{buildroot}%{_prefix}/lib/psboot
cp -a work/release/. %{buildroot}%{_prefix}/lib/psboot/
rm %{buildroot}%{_prefix}/lib/psboot/psbootctl-%{_arch}
ln -s psboot-%{_arch}.efi %{buildroot}%{_prefix}/lib/psboot/psboot.efi

%post
%systemd_post psboot-bless.service psboot-health.service psboot-update.service

%preun
%systemd_preun psboot-bless.service psboot-health.service psboot-update.service

%postun
%systemd_postun psboot-bless.service psboot-health.service psboot-update.service

%files
%license LICENSE
%doc README.md
%{_bindir}/psbootctl
%{_bindir}/psboot-build
%{_unitdir}/psboot-*.service

%files images
%license LICENSE
%{_prefix}/lib/psboot/

%changelog
* Tue Dec 15 2026 eseiker <285361+eseiker@users.noreply.github.com> - 0.1.0^202612150000g0000000-1
- Snapshot builds of psboot's main branch.
