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
`systemctl reboot --boot-loader-entry=`; the last three only for one boot.

| Option | |
|---|---|
| `psboot.root=` | the root to boot: `LABEL=`, `UUID=`, `PARTUUID=`, a node, or `net`; not found, nothing boots by itself. Without it: the first root by its partition type, on the disk psboot was started from, then removable and USB disks, then the rest |
| `psboot.dir=` | its directory: `<file system>` for `psboot/` at its top, `<file system>:<directory>` for that directory; else the EFI variables name the partition; psboot-stub, as the boot loader, adds `psboot.dir=PARTUUID=<its partition>` for a Linux that cannot read those; kernel command line only |
| `psboot.entry=` | the entry to boot, by its file name, not its place in the menu; or `auto-windows` |
| `psboot.menu=` | seconds the menu waits; 0 for no menu, whatever is held |
| `psboot.wait=` | seconds to wait for the root (30); with a menu to show, it comes once the devices settled (no device came or went and no driver loaded for a second, 3 s at most) and the root is looked for behind it: one that comes before anything is pressed there is the one to boot, as if found in time. A root without entries does once the devices settled, else after 5 s |
| `psboot.shell` | a shell on the console; not under Secure Boot |
| `psboot.theme=` | the theme `themes/<name>/` in its directory: psboot's own (`theme.toml`) or a BURG theme (`theme`), see Themes below; this repository's `themes/` has `classic` and `light`, the release has none |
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
| `psboot.kernel=` | `auto` (default): an entry whose image's kernel the machine does not run boots the kernel bundle in its /var ([Another kernel](#another-kernel)); `bundle`: any entry with one; `entry`: never |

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

## Themes

A theme is a directory `themes/<name>/` in its directory, with a `theme.toml` (psboot's own format) or with a `theme`
file (a BURG theme, below). psboot draws its boot menu from a tree of nodes, the built-in
[`theme.ui`](crates/psboot-ui/themes/default/theme.ui). A `theme.toml` alone changes the tree's variables;
[`themes/light/`](themes/light/) is one. A `theme.ui` beside it adds to the tree or replaces parts of it;
[`themes/classic/`](themes/classic/), psboot's first look, replaces all of it, and a copy of it is where a look of
your own starts. A tree without a `screen`, a `__menu__` in it or a `template_menuitem` is logged and left out: the
`theme.toml` alone is used.

`theme.toml` (colours `#rrggbb`, files in the theme's directory):

| Key | | Default | Variable |
|---|---|---|---|
| `[background]` `top`, `bottom` | the background, a gradient from top to bottom | `#2c313a`, `#0c0e11` | `bg_top`, `bg_bottom` |
| `color` | both ends; `top` and `bottom` win | | |
| `vignette` | the corners that much darker, 0 to 1 | 0.35 | `bg_vignette` |
| `image` | a PNG, SVG or ICNS covering the screen instead; not with a `theme.ui`, whose tree paints the background | | `bg_image` |
| `[colors]` `text`, `dim` | text, and the text that matters less | `#f3f5f8`, `#9aa3af` | `text`, `dim` |
| `selection`, `selection_alpha` | the picked entry's tile, ring or line, and how opaque it is, 0 to 1 | `#ffffff`, 0.13 | `selection`, `selection_alpha` |
| `[layout]` `selection` | `tile`, `ring` or `underline` | `tile` | `selection_style` |
| `icon` | the icons' size in pixels at 1080 lines, 48 to 320 | 156 | `icon_size` |
| `title` | `true`: the menu's title over the entries | `false` | `show_title` (`yes`, `no`) |
| `[fonts]` `regular`, `bold` | TTF or OTF files in place of psboot's Inter; `bold` is `regular` when not given | | `font` (`Theme`) |
| `[icons]` `packs` | the icon packs in `icons/` in its directory, in order (`"a, b"`); without it all, by name | | |
| `[vars]` | variables of the tree, `name = "value"` | | |
| `[theme]` `tree` | the tree file, in place of `theme.ui` | `theme.ui` | |
| `format` | 1; with another the tree is not read | 1 | |

An entry's icon is its file system's own, else, for the first of its ids (`fedora`, `windows`, `network`, `power` …)
that has one, the theme's `icons/<id>.svg` or `.png`, a pack's or psboot's own, else the one its system gives. The
built-in tree's other variables, for `[vars]`: `accent` (`#5aa0ff`) and `ring`, the countdown's ring and the
installer bar; `ring_track`, their track; `tile_top`, `tile_bottom`, `tile_stroke`, `tile_shadow`, the picked entry's
tile and the bar's card; `hover`, what is under the pointer; `button`, the start button; `tool_pick`, the picked
corner tool.

`theme.ui` is read after the built-in tree, in BURG's syntax: nodes `name { key = value … }`, a comment from `#` to
the end of the line, so a value with `#`, spaces, commas, brackets or `${…}` is quoted. At the top of the file:

| | |
|---|---|
| `name { … }` | replaces the built-in node of that name; `classic` replaces `screen`, `class` and the four templates |
| `+name { … }` | adds to it: a key given again gets the new value; inside, `+name { … }` goes into the first child of that name, `-name { … }` empties it first, and a plain `name { … }` is a new child |
| `vars { … }` | adds to the variables, which `"${name}"` in any value is replaced by; theme.toml's win over theme.ui's, theme.ui's over the built-in's, and a value sees the variables before it |
| `include "x.ui"` | that file, from the including file's directory; `-include` when it may be missing |
| `scale = 2` | screen pixels for a theme pixel, 0.1 to 16; without it the screen's height / 1080 |

Sizes are theme pixels: the screen is 1080 high and as wide as its shape (1920 at 16:9), scaled to its own pixels.
`24.5` is rounded, `50%` is of the parent's room, `3c` is character cells of 8×16, and `"${icon_size}*1.5"` a size
times a number. Colours: `#rgb`, `#rrggbb`, `#rrggbbaa`, BURG's 16 names (`black` … `white`), `none`, and
`"alpha(${text}, 0.5)"` (its alpha times the number, which may be `a*b`).

The nodes are `screen`, `panel`, `grid` (below), `text`, `image`, `progressbar` and `circular_progress`; any other
name draws nothing. `class { rows { … } }` holds keys that a node with `class = rows` takes when it has none of its
own, and `class { text { … } }` those of every `text`. Their keys:

| Key | |
|---|---|
| `attach_left`, `attach_right`, `attach_top`, `attach_bottom` | where in its parent, out of the flow; left and right both give its width, top and bottom its height |
| `attach_hcenter`, `attach_vcenter` | that far from the middle |
| `width`, `height`, `min_width`, `max_width`, `min_height`, `max_height` | its size; without one, that of what is in it |
| `direction` | how its children flow: `top_to_bottom` (default), `bottom_to_top`, `left_to_right`, `right_to_left` |
| `space` | between two children |
| `extend` | a child takes the room left in the flow, shared with the others that do |
| `halign`, `valign` | `left`, `center`, `right`, and `top`, `center`, `bottom`, in its parent; without them stretched across the flow. On a panel also where its flow goes in the room left, which `justify` (`start`, `center`, `end`) says alone |
| `padding_left` … `padding_bottom`, `padding_size` | room outside its fill and line |
| `margin_left` … `margin_bottom`, `margin_size` | room inside them, round its children |
| `fill` | screen, panel: a colour, `"linear(180, c1, c2[, c3])"` (degrees as CSS: 180 is downwards) or `"radial(c1, c2)"` (from the middle to the corners) |
| `vignette` | screen, panel: the corners of its fill that much darker, 0 to 1 |
| `radius` | panel, progressbar: its corners, a size or `full` |
| `stroke`, `stroke_width` | panel: a line of that colour inside its edge, that wide (0) |
| `shadow` | panel: `"x y blur spread colour"`, such as `"0 18 40 0 #00000066"` |
| `opacity` | it and what is in it, 0 to 1 |
| `text` | text: its text, when not bound |
| `font` | text: `"Inter 600 24"`, a family, a weight (1 to 1000, or `Regular`, `SemiBold`, `Bold` …; above 500 drawn SemiBold) and a size in theme pixels (16); a PF2 font of that name (as for BURG themes, below) where there is one, else Inter or theme.toml's fonts |
| `color` | text: without one it is not drawn but takes its room; progressbar: the part done; circular_progress: the part left |
| `align`, `wrap`, `ellipsis`, `tracking`, `transform` | text: `left`, `center` or `right`; rows at most (1 to 8, 1); `none`: not cut with `…`; theme pixels between letters; `upper` |
| `image` | image: one of psboot's pictures (below), else a file below `themes/` (`"mine/back.png"`, or `"$$/back.png"` from the tree file's directory; PNG, JPEG, TGA, SVG, ICNS) stretched to its box, or `,center`, `,tiling`, `,minfit`, `,maxfit` after its name |
| `tint`, `filter` | image: the colour of psboot's one-colour marks and pad buttons (theme.toml's `text`); `grey` |
| `track`, `moving` | progressbar: the colour of the rest; `yes`, a part going across |
| `style`, `track`, `stroke_width` | circular_progress: `arc`, a ring with the countdown's part left from the top clockwise; its track; its width (4) |

Each key may be given for a state, `key@selected = value`: `off` (a corner tool not connected), `focus` (a button of
the theme's that has the focus), `selected` (the picked entry and all in it), `hover` (under the pointer), `warn` (an
entry not to be trusted). Of those that hold, the first in this order wins, else the plain `key`.

| `image =` | |
|---|---|
| `@entry` | the entry's or corner tool's icon, else its letter tile |
| `@letter` | the entry's first letter on its system's colour |
| `@warning` | the mark on an entry not to be trusted |
| `@icon/<id>` | an icon by id, found as an entry's is |
| `@pad/<button>` | a pad's button by its profile's name (`cross`, `a`, `menu` …): its shape, else its name on a pill |

psboot's pictures are square, as big as the smaller side of their box (64 without a size), in its middle; a pad's
button is as high as its box.

`when = "a|!b|name=value"` shows a node only while one of its terms (16 at most) holds, `!` for not; one that is not
shown takes no room. A name psboot does not know is false, and logged.

| Term | Holds |
|---|---|
| `item.selected`, `item.warn` | in the picked entry; in an entry not to be trusted |
| `countdown` | the countdown runs |
| `bar`, `bar.moving` | the installer bar shows; it has no part to show |
| `menu.back` | a menu to go back from, without a bar |
| `notes`, `tools`, `pad` | there are notes; corner tools; a game pad |
| `picked.rows` | the picked entry's root goes in rows under its name |
| `detail.rows=N` | the most rows any entry's root takes there, 0 to 3 |
| `name=value` | a variable has that value (`selection_style=ring`) |

`bind = …` gives a text its text, and a progressbar or circular_progress its part: `menu.title`; `picked.title`,
`picked.root` (the picked entry's name and root); `countdown.seconds` (`5`), `countdown.text` (`Booting the
highlighted entry in 5 s.`), `countdown.part`; `bar.step`, `bar.says`, `bar.part` (the installer bar's).

psboot's places, by `id` in `screen`:

| Id | |
|---|---|
| `__menu__` | the entries, `template_menuitem` for each; required |
| `__tools__` | the corner tools (Wi-Fi, power …), `template_toolitem` for each; without either they are entries |
| `__notes__` | the notes, `template_note` for each; up to 4 places |
| `__hints__` | the key hints, `template_hint` for each |
| `__title__` | the menu's title: a text with `bind = menu.title` |
| `__timeout__` | the countdown, drawn again alone each second and left out when none runs; inside `template_menuitem` on the picked entry only |
| `__bar__` | the installer bar, drawn again alone as it moves |
| `__warn__` | inside `template_menuitem`: the mark on an entry not to be trusted; an image without an `image` shows `@warning` |
| `__detail__` | nothing of psboot's: the built-in tree's name for the picked entry in full |

`__title__`, `__notes__`, `__hints__`, `__timeout__` or `__bar__` that a `screen` lacks, and `__warn__` that
`template_menuitem` lacks, come from the built-in tree's `places`, attached to the screen's edges, and the log says
so. A template's nodes are copied for each thing; a node's `parameters = "title=name.text:root=root.text"` sends a
parameter to a key of a node below it by its `id`, and one it does not list is a key of its own.

| Template | Parameters |
|---|---|
| `template_menuitem`, `template_toolitem` | `title`; `root`, where an entry is, a tool's state; `class`, the entry's system, when `class` has a node of that name |
| `template_note` | `text` |
| `template_hint` | `button` (`@pad/<button>`, empty without a pad), `key`, `what` |

`grid { id = __menu__ … }` puts the entries in rows of cells, as many across as fit, and Up and Down go by place:

| Key | | Default |
|---|---|---|
| `cell_width`, `cell_height` | a cell | the first entry's size |
| `space` | between two cells of a row | 0 |
| `shrink` | sizes tried, largest first, until all rows fit: `"1 0.85 0.7"`, each 0.1 to 1, 8 at most | `1` |
| `place` | where the rows go in the room, 0 (top) to 1 | 0.5 |
| `rows_align` | `left`, `center`, `right` | `center` |
| `max_rows` | rows shown, the others scrolled to | 64 |

For example `themes/blue/` with an empty `theme.toml` and this `theme.ui` puts the picked entry on a blue tile: the
first `+panel` is the entry, the second its tile (the built-in's first `panel` in it, shown with `selection = tile`).

```
+template_menuitem {
  +panel {
    +panel {
      radius = 12
      fill@selected = "linear(180, #3d7bffd9, #1d4fc4d9)"
      stroke@selected = "#9cc2ff"
      stroke_width = 2
      shadow@selected = "0 10 30 0 #1d4fc480"
    }
  }
}
```

psboot's other screens are drawn from the tree too; a `theme.ui` without these nodes gets the built-in ones with its
own variables (`ask_*`, `prompt_*`, `key`, `key_held`, `key_focus`, `key_focus_text`, `sheet_*`):

| Screen | Nodes (template parameters) | Places | `bind` | `when` |
|---|---|---|---|---|
| question, message | `ask`; `template_choice` (`button`, `key`, `what`), the default answer `selected`, the one under the pointer `hover`, all `warn` when it warns | `__choices__`, `__hints__` | `ask.title`, `ask.text` | `ask.warn`, `ask.text`, `answer`, `pad` |
| typed line, passphrase | `dialog_line`, or `dialog_password` for a passphrase; `template_key` (`label`, `button`), the picked key `focus`, Shift held `pressed` | `__field__`, `__caps__` (Caps Lock's mark), `__osk__` (the keys; `cell`, `space`), `__hints__` | `prompt.title`, `prompt.label`, `prompt.note`, `field.before`, `field.after` (before and after the caret) | `secret`, `caps`, `osk`, `pad` |
| command line, text pages, entry editor | none: a sheet in `text`, `dim`, `accent` and the `sheet_*` variables, hints as `template_hint`, the prompt's keys and `__caps__` | | | |

The sheet's variables: `sheet_fill`, `sheet_stroke`, `sheet_stroke_width`, `sheet_shadow`, `sheet_radius`,
`sheet_padding`, `sheet_title_font`, `sheet_head_font`, `sheet_text_font`, `sheet_line`, `sheet_field_font`,
`sheet_field`, `sheet_field_stroke`, `sheet_focus`, `sheet_caret`, `sheet_rule`, `sheet_track`, `sheet_mark`.

Nothing in a theme is run: `when`, `bind` and BURG's commands map to fixed tables, and values are read only as
sizes, colours and names. Its files are read only from below `themes/` (and `fonts/` beside it), through no link and
up to fixed sizes. Of a passphrase a theme only ever gets its length, as dots in `field.before` and `field.after`.
Text mode and the boot logo are psboot's own.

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

## Another kernel

A machine that needs its own kernel (a PS5, a Mac) can still boot an image as it comes, Fedora's or a plain bootc one:
the root's `/var/lib/psboot/kernel` has a kernel bundle, which psboot boots in place of the entry's kernel when that
kernel sets none of the bundle's `native` configuration symbols, with the entry's own initramfs and the bundle's
archive after it. The archive has the kernel's modules, its firmware and a unit that, before udev, copies them and
the bundle's run files to `/run`; in the OS the modules are bound over `/usr/lib/modules`, firmware is looked up
there first (`firmware_class.path=`), and a timer runs `<updater> kernel` daily, which fetches the bundle again when
its artifact changed. Nothing in the image changes, so the image updates and rolls back as it always does; the kernel
is the bundle's whatever deployment boots. ostree, composefs and plain BLS roots (a kernel named `vmlinuz-<release>`
or `<release>/linux`) are known; the image's initramfs must start systemd.

`build/kernel-bundle.sh` makes one (its usage is at its top): `vmlinuz`, `bundle.img`, `cmdline` (arguments the entry
gets where it names no such key), `release`, `native`, and `esp`, files of the ESP psboot was started from to unpack
after the archive (a Mac's `vendorfw/firmware.cpio`). A platform pushes them as an OCI artifact, a layer a file by its
`org.opencontainers.image.title`; `psboot-install kernel [ROOT]` puts that in a root's /var, and an install puts it in
the new root's when the image needs it and the installer's config names it with `kernel=` (a platform's own installer:
`Platform::kernel_bundle`).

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
