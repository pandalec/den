# AUR package: den-session

The AUR's `den` is an unrelated Python tool that also installs `/usr/bin/den`,
so this project's package is `den-session` (it declares `conflicts=(den)`). The
installed programs are still `den` and `dend`.

This directory is the source build (`den-session`); the prebuilt variant
(`den-session-bin`, repackages the release tarball) is in
[../aur-bin](../aur-bin/). Both conflict with each other and with `den`.

`PKGBUILD` builds from the GitHub release tag. `check()` runs the test suite.
`makedepends` is only `cargo`; the toolchain must be Rust 1.88 or newer.

## Release steps

The repository must be public: makepkg downloads the tag archive from GitHub.

```
cd packaging/aur
# bump pkgver in PKGBUILD (and reset pkgrel=1), then:
updpkgsums
makepkg --printsrcinfo > .SRCINFO
makepkg -f          # builds and runs the tests
```

Commit `PKGBUILD` and `.SRCINFO` to the AUR git repository
(`ssh://aur@aur.archlinux.org/den-session.git`). `.SRCINFO` in this directory is a
template: its checksum is `SKIP` until `updpkgsums` has run.

## Services

The package installs `/usr/lib/systemd/user/den.service` (from
`packaging/den.service`, `ExecStart=/usr/bin/dend`). dend still needs the niri
session environment; see the [how-to](../../docs/howto.md#first-run).

## den-session-bin

`../aur-bin/PKGBUILD` downloads `den-vX.Y.Z-linux-{amd64,arm64}.tar.gz` from the
GitHub release (its checksums are in the release's `checksums.txt`). The
tarball must contain `den.service`, `howto.md` and `protocol.md` next to the
binaries; `release.yml` adds them, so the first usable release is the one
after 0.3.1 (the PKGBUILD says 0.3.2 for that reason). Same steps as above:
bump `pkgver`, `updpkgsums`, `makepkg --printsrcinfo > .SRCINFO`, then push to
`ssh://aur@aur.archlinux.org/den-session-bin.git`.
