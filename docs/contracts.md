# Image catalog and install method contract

Two formats are shared between psboot, the images repository and psboot-ps5: the image catalog (version 3) and the
install method contract (contract 3). This file is the one place that states them.

## Versioning

- Each has one number: the catalog's `version` and the method's `contract`. A reader of one number refuses another.
- A reader ignores catalog keys it does not know. Adding a key to the catalog does not raise its version.
- Only a breaking change raises a number: a key, option, step or file removed or renamed, a meaning or type
  changed, or something added that the other side must understand to work. The images' method refuses options it
  does not know, so a new option that the installer passes to the method is a breaking change.

## Image catalog, version 3

`https://images.psboot.dev/catalog.json`, written by the images repository's `.github/workflows/catalog.yml`. An image
store keeps a copy beside each image (`catalog.json`). psboot-images reads it (`crates/psboot-images/src/catalog.rs`,
for psboot, psboot-install and psboot-registry), and so does psboot-ps5's payload (its `ps5` list).

Top level:

| Key | Type | Meaning |
|---|---|---|
| `version` | number | `3` |
| `platforms` | object | One list for each platform (`ps5`, `asahi`), by its name. |

A list:

| Key | Type | Meaning |
|---|---|---|
| `method` | string | How its images install. `bootc` is the only value. |
| `runtime` | string, optional | `ghcr.io/<owner>/psboot-install-runtime@sha256:<hex>`: the runtime the installer runs the method in, by the digest of its index. It is absent before one is pushed. A runtime not named by a sha256 digest is refused. |
| `boot_files` | string, `ps5` only | `ghcr.io/<owner>/psboot-ps5@sha256:<hex>`: the boot files psboot-ps5's payload takes when its settings name none. psboot does not read it. |
| `images` | list, optional | Image entries, in the order a chooser shows them. |
| `per_release` | list, optional | Images built for each release of their base. |

An image entry:

| Key | Type | Meaning |
|---|---|---|
| `name` | string | The image's name in the list. |
| `base` | string | The base image it is built on, with its tag. |
| `kernel` | string, optional | The kernel it takes in place of the platform's usual one (`ogc`), as the images repository's `.github/images.json` names it. |
| `image` | string | `ghcr.io/<owner>/<platform>-<name>:<tag>` |
| `tag` | string | The tag of `image`. |
| `aliases` | list of strings, optional | The image's other tags that named the same manifest when the catalog was made, version-sorted. |
| `digest` | string, optional | `sha256:<hex>`: the manifest `tag` named when the catalog was made. It is absent or null before the image is pushed. Any other value is refused. |

An entry without `name`, `image` or `tag` is left out.

A `per_release` entry:

| Key | Type | Meaning |
|---|---|---|
| `name` | string | The image's name in the list. |
| `base` | string | The base's repository, without a tag. |
| `image` | string | `ghcr.io/<owner>/<platform>-<name>:latest` |
| `releases` | list, optional | One entry for each release tag the image has (`latest` and release numbers), `latest` first, then the newest. It is absent before the image is pushed. |

A release has `tag`, `image` and `digest`, as an image entry has them. A release without `tag` or `image` is left out.

A `digest` is also the digest in the `index.json` of an OCI image layout copied by it (`skopeo copy
--preserve-digests docker://<image>@<digest> oci:DIR`). An installer finds an image in an image store by it.

## Install method contract, 3

The installer (psboot-install, psboot-ps5's ps5-install) unpacks the list's `runtime` and runs its method chrooted
into it. The method knows how the images install; the installer knows the platform and its drives.

- The method is `/usr/libexec/psboot-install/method` in the runtime.
- `method contract` prints `3` and exits with 0. The installer refuses a runtime whose method prints another value
  or fails.
- The method runs as root with an empty environment but `PATH=/usr/sbin:/usr/bin`, `HOME=/root`, `TERM` (`dumb`, or
  `linux` at a terminal), `LANG=C.UTF-8`, `METHOD_CONTRACT=3`, `METHOD_PLATFORM` and the installer's own variables
  for `METHOD_PLATFORM`. It refuses to run when `METHOD_CONTRACT` is not its number.
- Mounted in the runtime: the host's `/dev`, a tmpfs on `/dev/shm`, `/proc`, `/sys`, cgroup2 on `/sys/fs/cgroup` and
  a tmpfs on `/tmp`. The runtime has a copy of the host's `/etc/resolv.conf`. The host has `/var/lib/containers`,
  `/var/tmp` and `/run/udev`. The installer takes these mounts away when the method is done.
- `install --image IMAGE [--source oci:DIR] --part PART [--esp ESP | --shared-esp ESP] --filesystem ext4|btrfs|xfs
  --backend ostree|composefs --label LABEL [-- ARGS]` makes the root's file system on PART, installs IMAGE there
  with ARGS, leaves the root mounted writable on `/target`, and writes the path of the installed tree, in the
  runtime, to `/run/psboot-install/tree`. `--esp` is formatted (FAT) for the root's boot files. `--shared-esp`
  (composefs only) keeps the platform's loader: it is not formatted, every file on it before is there after, the
  same, and the root's boot entry and kernel go beside them. The installer sets the root's label last, then writes
  the platform's boot files: a root without its label is an unfinished install.
- `--source oci:DIR`: DIR is `/run/psboot-install/source`, a read-only OCI image layout with IMAGE by the digest the
  catalog names. The method installs from it and fetches nothing for the image. The installed root follows IMAGE on
  its registry all the same.
- `METHOD_PLATFORM` is a program that does the platform's steps. The method asks for these only:
  - `devices DEV`, before anything reads udev's database (`bootc install`, lsblk): the database for DEV's disk where
    udev cannot write it.
  - `devices DEV ESP`, with `--shared-esp`: a database in which ESP is the only ESP of DEV's disk.
  - `esp`, for psboot-ps5's `convert`: the ESP made after the root's shrunk file system.

  A step the installer does not know fails.
- An installer may run the method with other arguments at a terminal (`ps5-install method ARGS`, `psboot-install
  method ARGS`), with `METHOD_COMMAND` naming that command for the method's hints. psboot-ps5's README describes
  `convert` and `--target`.
- Exit status 0 is done, 64 is a usage error, and anything else failed, with the reason in the output.
