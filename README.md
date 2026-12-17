# psboot

<p align="center"><img src=".github/logo-readme.svg" alt="" width="185"></p>

PSBoot is a Pluggable Substrate Bootloader: a Linux kernel and a small initramfs that find the BLS entries and
unified kernel images on every disk (LUKS and LVM included, all read-only), show a menu, and kexec the one picked.
Under Secure Boot it boots only signed kernels, and with a TPM it measures what it boots as systemd-boot and
systemd-stub do; when a measurement fails, nothing sealed to those PCRs opens. A file system without either is
offered too: the Linux entries of its `grub.cfg`, else the kernels in its `/boot` beside their initrds
(`auto-linux-<kernel file>`, the same kernel again `…@2`).

It aims to be compatible with systemd-boot: it boots what systemd-boot would, reads `loader.conf`, takes its keys,
keeps the Boot Loader Interface for `bootctl` and `systemctl`, loads its drivers (`EFI/systemd/drivers/`), and
gives a UKI what systemd-stub would. Where it does otherwise without this file saying so, that is a bug. This file
says so of these:

- an EFI program that is not Linux (an entry's `efi`, `auto-efi-shell`, `auto-efi-default`, `auto-osx`) starts
  after a restart, which only real UEFI firmware can do
- Windows always starts after a restart, as if `reboot-for-bitlocker` were `yes`
- `console-mode` is set at every boot, not only when the menu shows
- `beep` is silent under Secure Boot
- `r` and `R` change no resolution, as the menu keeps the mode the kernel got
- `LoaderTimeExecUSec`, set from Linux when the entry's kernel starts, is there only under uboot-shim, where the
  times count from the shim's start; on real UEFI it would be a write to NVRAM at every boot, and the loader time
  `systemd-analyze` shows there, from an ACPI FPDT, ends when psboot's kernel starts
- `LoaderTimeMenuUSec`, read by nothing, is not set
- `LoaderEntries`, `LoaderEntrySelected` and `LoaderBootCountPath`, which systemd-boot sets for one boot, are set
  from Linux and stay until psboot sets them again or another loader starts psboot-stub, so a boot without psboot
  sees an earlier one's
- a UKI's `.dtbauto` is chosen by the DeviceTree psboot's kernel has, and a panel in its hardware IDs is the one
  Linux finds connected, not the firmware's EDID; psboot's own UKI's `.dtbauto` is chosen by the DeviceTree alone
- an entry's `$name`s, which GRUB fills in and systemd-boot keeps as they are (Fedora's `$tuned_initrd`), are
  filled in from the `grub2/grubenv` of its file system when it has one, as GRUB does

## Files

The [nightly release](https://github.com/psboot-dev/psboot/releases/tag/nightly) (their sha256s in `SHA256SUMS`) and
`ghcr.io/psboot-dev/psboot:latest`, also tagged with the commit's first 12 digits (`podman artifact pull`; a pull
request's from this repository: its head commit's, and `pr-<n>`), hold, for x86_64 and arm64, unsigned:

| File | |
|---|---|
| `psboot-<arch>.zip` | what an ESP needs, to unpack at its top (the release only): the `.efi` as `EFI/BOOT/BOOT<X64\|AA64>.EFI`, the plugins that are not in it in `psboot/plugins/`, `psboot/uboot-shim` |
| `psboot-<arch>.efi` | a unified kernel image, for UEFI; its command line `quiet loglevel=3` (which psboot does not pass on to what it boots), so the screen stays the firmware's until psboot draws on it |
| `psboot-<arch>.linux`, `.initrd` | for what starts a kernel itself (SYSLINUX, U-Boot's extlinux.conf) |
| `psboot-<arch>-minimal.efi`, `-minimal.initrd` | disks, USB, input and file systems only |
| `psboot-<arch>-<name>.psb` | plugins (below) |
| `psbootctl-<arch>` | installs and manages psboot from Linux (below); each `.efi` has it too |
| `psboot-build-<arch>`, `psboot-stub-<arch>.efi`, `psboot-https-<arch>.so`, `psboot-live-<arch>` | static psboot-build, the UKIs' stub, the https plugin's program (`PSBOOT_HTTPS`) and the live /init (`PSBOOT_LIVE`, the live set's), for platform repositories (ghcr.io only) |
| `psboot-install-<arch>` | static psboot-install, psboot's own installer, which puts a system in a drive's free space (`PSBOOT_INSTALLER`, the install set's, beside the platform's config, `PSBOOT_INSTALLER_CONF`), for platform repositories (ghcr.io only) |
| `psboot-rootfs.tar` | the units an OS image unpacks at its `/` ([`crates/psbootctl/rootfs/`](crates/psbootctl/rootfs/); ghcr.io only) |

A release is tagged `v<version>`, and its [release page](https://github.com/psboot-dev/psboot/releases) has the
nightly release's files. A build between releases has the version `<release>+<time>g<hash>`, such as
`0.1.1+202612160500gabcdef0`, which `psbootctl update` takes as newer than that release and older than the next.

## Install

To try it, unpack `psboot-x86_64.zip` onto a FAT USB drive, or copy `psboot-x86_64.efi` there as
`EFI/BOOT/BOOTX64.EFI` (arm64: `BOOTAA64.EFI`). Next to another boot loader, from Linux, the `.efi` installs itself:

```sh
sudo sh psboot-x86_64.efi install
```

As a shell script it puts `psbootctl` in `/usr/local/bin` (a user's: `~/.local/bin`; `PSBOOTCTL_DIR=` elsewhere; it
takes `gzip`) and runs it, which puts psboot on the ESP as `EFI/psboot/psboot.efi`, first in the firmware's boot
order; without EFI variables or under U-Boot as `EFI/BOOT/BOOTX64.EFI`. `psbootctl --help` lists the rest.
`psbootctl-<arch>` in the release is the same program.

`psbootctl --graceful update <psboot.efi>` works as `bootctl --graceful update` does in systemd-boot-update.service:
an OS image that ships psboot.efi runs it every boot, and it replaces the copies on the ESP only with a newer one (by
the UKI's `.psbver` section, else psboot-stub's version), never an older one after a rollback; `psboot/uboot-shim`
comes along from beside it, and so does each plugin (`*.psb`) that is on the ESP already, from the file of the same
name beside it.

`bootctl status` shows it under "Boot Loaders Listed in EFI Variables"; under "Available Boot Loaders on ESP", with
its version, only from `EFI/BOOT`.

In the menu `e` edits an entry for one boot and `c` opens a command line (`help`); under Secure Boot there is no
editor, command line or shell. systemd-boot's keys work too (`h` lists them): `d`/`D` keep the entry as the default and `t`/`T` the
countdown in EFI variables.

## Options

Options are read from its kernel command line, then `config` in its directory (the command line's `set`, `unset`
and `save` write it, and `psbootctl config`), then the EFI variable `PsbootOptionsOneShot`, removed once read (without EFI variables
there is none); later ones win. Other words are kernel arguments for every entry it boots, by design: its own
command line's too (a loader's `cmdline.txt`, say), and under Secure Boot only those; a signed UKI with a command
line of its own takes none then, as with systemd-stub. Under Secure Boot psboot-stub adds `lockdown=integrity` to
psboot's own kernel command line when nothing there locks the kernel down, and on an arm64 machine whose CPUs wait on
a spin table it adds `nr_cpus=1`; those words are not passed on, but the same words of your own are. Its directory is one, as GRUB's prefix: `psboot/` at the
top of the partition `psboot.efi` was started from, wherever on it the `.efi` is (`psboot.dir=` names another);
psboot reads its config, plugins, themes, `connection.json` and `authorized_keys` only there. Options for the next
boot only, from Linux:

```sh
sudo psbootctl once psboot.entry=fedora.conf quiet
```

The menu waits as long as `psboot.menu=`, then `bootctl set-timeout`, then loader.conf's `timeout` says. When
none does, or the last two say 0 (`menu-hidden`), there is no menu, as in systemd-boot, unless:

- a key is held as psboot starts (on a serial console, one typed before) or as psboot-stub starts it from the
  firmware, which has the keyboard sooner than Linux on some machines
- no root is found, or an entry did not start

loader.conf as systemd-boot reads it, with the keys in `loader/keys/` beside it, from the ESP psboot was started from;
where that has neither, from the root the menu starts on:

- `preferred`, `default`, `editor`, `auto-entries`, `auto-firmware`, `auto-reboot`, `auto-poweroff`
- `beep`: a PC's speaker; not under Secure Boot
- `log-level`: below `info`, psboot's lines are in the kernel's log only; `debug` shows what it passed over
- `reboot-on-error`: without it `auto`, as in systemd-boot (a restart while a counted entry had tries left); `no`
  goes back to the menu
- `console-mode` (and `LoaderConfigConsoleMode` before it): set by psboot's stub, when the firmware started it,
  before the kernel takes the screen over; the menu shows it where the firmware's text modes differ in resolution
  and no graphics driver takes the screen

Windows, macOS, the firmware's setup, Restart and Shut down have systemd-boot's ids (`auto-windows`, `auto-osx`,
`auto-reboot-to-firmware-setup`, `auto-reboot`, `auto-poweroff`) for `bootctl` and
`systemctl reboot --boot-loader-entry=`; the last three only for one boot. Picked in the menu, Windows and macOS
ask first, as they restart into their own boot loader; picked by those ids or the countdown, they do not.

| Option | |
|---|---|
| `psboot.root=` | the root to boot: `LABEL=`, `UUID=`, `PARTUUID=`, a node, or `net`; not found, nothing boots by itself. Without it: the first root by its partition type, on the disk psboot was started from, then removable and USB disks, then the rest |
| `psboot.dir=` | its directory: `<file system>` for `psboot/` at its top, `<file system>:<directory>` for that directory; else the EFI variables name the partition; psboot-stub, as the boot loader, adds `psboot.dir=PARTUUID=<its partition>` for a Linux that cannot read those; kernel command line only |
| `psboot.entry=` | the entry to boot, by its file name, not its place in the menu; or `auto-windows` |
| `psboot.menu=` | seconds the menu waits; 0 for no menu, whatever is held |
| `psboot.wait=` | seconds to wait for the root (30); with a menu to show, it comes once the devices settled (no device came or went and no driver loaded for a second, 3 s at most) and the root is looked for behind it: one that comes before anything is pressed there is the one to boot, as if found in time. A root without entries does once the devices settled, else after 5 s |
| `psboot.shell` | a shell on the console; not under Secure Boot |
| `psboot.theme=` | `themes/<name>/theme.toml` in its directory (this repository's `themes/` has two; the release has none), or a BURG theme, `themes/<name>/theme` (below) |
| `psboot.ui=` | `text`, `kms` or `fb` (KMS comes first where fb0 is simpledrm's or another firmware framebuffer's) |
| `psboot.rotate=` | `0`, `90`, `180` or `270`: the menu turned clockwise |
| `psboot.keymap=` | keyboard layout: `us` (default); `de`, `fr`, `gb`, `es`, `it`, `dvorak` from the `keymap` plugin |
| `psboot.url=` | a list of BLS entry files for network boot (without it, PXE) |
| `psboot.handoff=vsock:<port>` | a host boots the entry (psboot in a browser) |
| `psboot.remote=1` | an SSH server on the network into the command line's shell (the `remote` plugin): `ssh root@<address>` with a key in `authorized_keys` in its directory, no password; its host key is made in memory at each start, its fingerprint behind the corner's Remote shell icon; not under Secure Boot or with `editor no` |
| `psboot.uefi=0` | boot without U-Boot's UEFI |
| `psboot.uefi.entry=` | the entry for this boot, as `psboot.entry=`, on `uboot-shim`'s command line: it sets LoaderEntryOneShot |
| `psboot.quiet=0` | its messages on the console and drivers' as the kernel's `loglevel` has them, and over the boot logo (`psboot.logo_log`) all of both. By default they are only in the kernel's log, so the boot logo stays alone until the menu and after it to the kexec; on the console again for a shell or a failure; kernel command line only |
| `psboot.logo_log=0` | no log over the boot logo, and the console as the kernel left it: by default, from psboot's start, the firmware's logo (psboot's, where uboot-shim drew it, when the BGRT is uboot-shim's word psboot for the next OS) stays as the background, scaled to the screen (without one the platform's, psboot-build's `logo` set, else black), the log (`psboot.quiet`; `psboot.logo_log=errors`: the kernel's errors even when quiet) drawn over it from the top left, until the menu, a shell or a failure has the screen; once the menu or a dialog is done, the log has the screen again, so a picture stays to the kexec, the icon of an entry picked in the menu in the logo's place on black when it has one; kernel command line only |
| `psboot.screen_top_offset=` | rows of the panel above the screen psboot is given, in decimal or `0x` hexadecimal, where the firmware left them out of it but drew its logo in the middle of the whole panel: the platform's logo and an entry's icon go where the firmware's logo was. Without it, 0. psboot-asahi's U-Boot passes it for a Mac's notch; kernel command line only |
| `psboot.count=always` | count boots (`+3`, systemd-boot's boot counting) without EFI variables too |
| `psboot.kexec_device_timeout=` | seconds the kexec waits at most for devices that are still coming (3), as a device half set up then (a USB-C port and the adapter behind it, a Mac's built-in keyboard) may not come up in the next kernel; 0 for no wait |

A BURG `themes/` tree copied as it is into `themes/` in its directory works with no conversion: a theme directory
with a `theme` file and no `theme.toml` is read as BURG's own format, includes and pictures (PNG, JPEG, TGA) from anywhere
below `themes/`, and draws the boot menu, its entries and the corner's tools as the theme's items, at 1080 lines
and scaled up beyond, and in text mode in character cells. psboot's messages, questions, typed lines, passphrases
(as `*`) and entry editor show in its `dialog_*` boxes and a submenu in its `template_submenu` popup; Tab moves the
focus between its anchors to its buttons. psboot's keys, hints and on-screen keyboard stay psboot's, and the help
page, the dialogs in text mode and whatever the theme has no part for are psboot's own screens in its background and
text colour. Its PF2 fonts are read from `fonts/` beside `themes/` in its directory (as in BURG's own directory),
from `themes/fonts/` and from the theme's own directory; a font it names that is not there is psboot's Inter. Its commands and keys map to psboot's own actions by
a fixed table; nothing in a theme is run.

With a theme installed, the Advanced menu has Theme: Default (psboot's own look) and each theme by its directory
name. The one picked is used at once and saved as `psboot.theme=` in `config`, the only word written, where the
command line's `save` could write it; under Secure Boot or with `editor no` it is for this boot only. A BURG theme's
key for its theme chooser (`select_menu`, `t` in BURG's hot keys) opens the same list.

With `psboot.count=always`, an entry whose boot psboot counts gets `psboot.counted=<file system UUID>:<path>`: the
entry file as renamed, its path from the top of the file system (a btrfs one's top level), for the system to rename
it once it is up, as systemd-bless-boot does with LoaderBootCountPath. Without EFI variables nothing else tells it, so psboot counts
only with `psboot.count=always`, and not a signed UKI whose own command line takes no argument. An entry out of
tries is shown "(failed)" and sorted last.

`psbootctl bless good|bad|status` does for `psboot.counted=` what systemd-bless-boot does, and `psbootctl health` runs
the programs in `/usr/lib/psboot/health.d` and `/etc/psboot/health.d` (`/etc`'s in place of one of the same name, each
within 90 s); one that fails keeps `boot-complete.target`, and so the bless, from happening. An OS image copies
[`crates/psbootctl/rootfs/`](crates/psbootctl/rootfs/) to its `/`: `psboot-health.service` before
`boot-complete.target`, `psboot-bless.service` after it, and `psboot-update.service`, which runs
`psbootctl --graceful update` with `/usr/lib/psboot/psboot.efi` (and `uboot-shim` beside it) at every boot; they
run `/usr/bin/psbootctl`.

A UKI it boots gets what systemd-stub would give it: its microcode first in the initrd; on arm64 its `.dtbauto` for
the machine (by the compatible of the DeviceTree psboot's kernel has, else by hardware ID through its `.hwids`), else
its `.dtb`; the credentials, extensions and addons (`*.addon.efi`, under Secure Boot only signed ones) beside it and
in its partition's `loader/`; the SMBIOS command line; and its PCR signature and public key, os-release and profile in
`/.extra`.

## Plugins

`*.psb` files in its directory or one below it (`psboot/plugins/`) bring drivers, firmware, themes, programs or
code (`crates/psboot-plugin`); under Secure Boot firmware, keymaps, programs and code only when signed
(`psboot-build sign`). With a TPM each one is measured into PCR 12 before it is unpacked.

- `bt`: Bluetooth game pads
- `pad`: game pads' drivers and button profiles (`pads/<name>` in its directory adds one); a pad no profile fits goes
  by place with an Xbox pad's names, and a pad's left stick works as its d-pad
- `keymap`: keyboard layouts for `psboot.keymap=`
- `net`: network boot from `psboot.url=`, the DHCP boot file, or PXE; the network comes up only when asked for:
  `psboot.url=`, `psboot.root=net`, psboot itself started from the network, a PXE entry (`pxe-…`) to boot, Wi-Fi
  networks handed to psboot, the Network menu or the wired icon opened (before that the icon shows only the cable),
  or a download (an entry's `uki-url`, "Install Linux…", a container image)
- `wifi`: the same over Wi-Fi
- `remote`: dropbear for `psboot.remote=1`; files come and go through it as `ssh root@<address> cat <file> > <file>`
- `https`: `https://` URLs, checked against Mozilla's roots and `/etc/psboot/certs/*.pem`
- `files`: a file browser that boots a kernel, UKI, BLS entry file or ISO image
- `bootc`: a bootc container image from its registry, run in memory, its files labelled from its own SELinux policy
  (permissive by default; enforcing when picked); any other container image (no kernel of its own) runs on psboot's
  kernel, without kexec, with psboot's modules and firmware, its init or else its shell
- `windows`: Windows, WIMs, VHDs and installer ISOs, started by the firmware after a restart (real UEFI only);
  Windows by the boot option it made for itself where there is one (systemd-boot's `reboot-for-bitlocker`)
- `apple` (arm64): macOS and the other systems in an Apple Silicon Mac's boot picker, started by iBoot after a
  restart (asahi-bless's `--next`), when psboot came from m1n1; not psboot's own stub, which m1n1's
  `/chosen/apfs-preboot-uuid` names (aurora-silicon's m1n1 passes it on; Asahi's does not), else the small APFS
  container next to the ESP; last before a kexec, it unbinds the Mac's USB-C ports for the next kernel to start them
  anew
- `uefi` (x86_64): U-Boot's UEFI for the entry when psboot was started without UEFI

Network boot, what is trusted: an entry whose files come from an `https://` server that `psboot.url=`, an address
typed in the menu, or the `uki-url` of an entry on a disk or in such a list names (the `https` plugin checks the
server; a redirect stays on https), one through `psboot.handoff=`, and under Secure Boot a signed UKI from anywhere.
Every other one (http, TFTP, PXE, a server only DHCP named) gets a warning badge and boots after a confirmation,
or unasked when the configuration picks it: `psboot.root=net` with the countdown, or `psboot.entry=`. A list's
line `sha256 <file> <hex>` pins a file its entries name (kernel, initrd, UKI, or an entry file): psboot refuses a
download that differs. Pins come with the list, so they leave its entries' trust as it is; a file an https list
names that is not on https must be pinned. Under Secure Boot `psboot.url=` counts only on the kernel's own command
line, every kernel must be signed and a plugin hands psboot nothing to boot (a container image); an entry's initrd
and arguments are not checked, on the network as on a disk.

Pairings and Wi-Fi networks come only from `/psboot/connection.json` in its initramfs (put there by a loader) or
`connection.json` in its directory; Wi-Fi PSKs and Bluetooth link keys in that file are plain text on the ESP:

```json
{"version": 2,
 "devices": [{"peer": "A0:5A:5E:01:02:03", "name": "Wireless Controller", "type": 4, "key": "<32 hex digits>"}],
 "networks": [{"ssid": "Home", "psk": "correct horse"}]}
```

A keymap is `/usr/share/psboot/keymaps/<name>` from the initramfs or a plugin, never a disk's other files; its format
is in `crates/psboot-build/sets/keymap/set`.

## Without UEFI, in a browser

`uefi/build.sh` builds `uboot-shim`, U-Boot behind a Linux kernel's header, which starts its initrd `psboot.efi`
through UEFI: on a BIOS PC (`psboot-build bios <disk> <uboot-shim>`), a board whose firmware boots a kernel (a
Raspberry Pi, untested: `kernel=psboot/uboot-shim`, `initramfs psboot.efi followkernel`), or with a machine's own
crate (`SHIM=`), which may draw psboot's logo (`crates/psboot-logo`) and, where the firmware has no BGRT, add one
with the word psboot (`uboot_shim::bgrt`, its OEM ID psboot), which the next OS's Plymouth shows.
The release's archives have it as `psboot/uboot-shim`; a root's own `psboot/uboot-shim` is used only where there is no
UEFI firmware: under a PC's UEFI the entry boots as it is.
Apple Silicon Macs start psboot through m1n1 and Asahi's U-Boot: [psboot-asahi](https://github.com/psboot-dev/psboot-asahi)
builds both and an installer.

In a browser psboot runs in [unkernel](https://github.com/pithings/unkernel) and hands the entry to the page
(`web/`, on this repository's GitHub Pages: [psboot.dev/try](https://psboot.dev/try/); [psboot.dev](https://psboot.dev) itself is `web/home.html`) with `psboot.handoff=`. Only that build has
the cargo feature `handoff`.

## Build

```sh
bash build/kernel.sh work/kernel
sh build/rust.sh x86_64
cargo run -p psboot-build -- target/x86_64-unknown-linux-musl/release/psboot work/kernel out
```

`build/psboot.sh x86_64 work/kernel out` builds what the release has, with the plugins' programs, as CI does
(its inputs at its top). `build/install.sh x86_64` builds psboot-install; the C in its TLS needs musl-gcc (Debian's
and Ubuntu's `musl-tools`).

`psboot-build` without arguments prints its usage. What the initramfs and each plugin hold is a set in
`crates/psboot-build/sets`: `<name>/files/` goes in as it is, with its modes (a `files/init` in the initramfs
replaces psboot's), and `<name>/set` lists its modules and programs (`Set::parse` in psboot-build).

`crates/psboot`'s cargo features `bootc`, `bt`, `commands`, `handoff`, `install`, `live`, `luks`, `lvm`, `net`,
`plugins`, `svg`, `uefi` and `wifi` are its built-in plugins. `install` is "Install Linux…" in the Advanced menu, for a
platform whose psboot build hands over an installer (`psboot::install::Installer`, psboot-ps5's ps5-install). `live`
is "Try Linux…" there: an image in an image store with the live files `store --live` made beside it, its root read
from the drive by the live /init (the bootc set's, or the live set's alone). With an installer that has a store
command, both save images in `psboot/images/` on a USB drive's FAT or exFAT partition picked in the menu, after a
screen that says so: "Install Linux…" an image from the network, "Try Linux…" a stored image's live files or an image
from the network with them, then boots it. psboot-install's config (`etc/psboot/install.conf`: `list=`, the catalog's
list) may name `update=`, an https:// directory with psboot's ESP files and their `SHA256SUMS`: then "Update psboot…"
there downloads and checks the files that differ and, after a screen that lists them, puts them on the partition psboot
was started from, nothing else on it changed. That is all psboot's menu has written besides `psboot/config`.

The image catalog psboot-install reads and the method contract it speaks with an image list's runtime are in
[docs/contracts.md](docs/contracts.md).

## Test

`tests/qemu.sh` boots psboot in QEMU and `web/test.mjs` in unkernel; CI runs the first on every pull request and the
second on those that change `web/`, `crates/`, `Cargo.toml`, `Cargo.lock` or CI itself.

## License

[Apache-2.0](LICENSE). The menu's font is [Inter](https://rsms.me/inter/) (`crates/psboot-ui/fonts`, OFL-1.1), the log's
over the boot logo [Terminus Font](https://terminus-font.sourceforge.net/) (`crates/psboot-ui/fonts/terminus`,
OFL-1.1). The release's files and the images on ghcr.io also carry Linux (GPL-2.0-only: kernel.org's release in
`kernel/version`, unmodified, with `kernel/<arch>.config`) and BusyBox (GPL-2.0, Ubuntu's source package); the
remote plugin Dropbear (MIT, parts BSD-2-Clause and public domain: its `LICENSE` at `build/dropbear.sh`'s commit).
unkernel's SDK is MIT and its kernel GPL-2.0. The logo's Tux is Larry Ewing's, drawn in vector by Garrett LeSage
([garrett/Tux](https://github.com/garrett/Tux), CC0) and flattened. The word psboot of uboot-shim's BGRT
(`crates/psboot-logo/bgrt.svg`) is in Terminus Font Bold (OFL-1.1), psboot-ui's 10x18, its pixels as squares, "ps"
in the logo's amber. The Apple and Windows logos on macOS' and
Windows' icons (`crates/psboot-ui/icons`) are [Simple Icons](https://simpleicons.org)' paths (CC0; Windows' from
12.0.0, the last that has it); they are Apple's and Microsoft's trademarks, there only to name what an entry starts.
