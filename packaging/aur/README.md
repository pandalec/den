# AUR package: den-session

Nothing is published yet: the AUR has no `den-session` and no
`den-session-bin`. These files are ready for the first upload.

The AUR's `den` is an unrelated Python tool. It also installs `/usr/bin/den`.
For this reason the package of this project is called `den-session` (it
declares `conflicts=(den)`). The installed programs are still `den` and
`dend`.

This directory has the source build (`den-session`). The prebuilt variant
(`den-session-bin`, which repackages the release tarball) is in
[../aur-bin](../aur-bin/). Both packages conflict with each other and with
`den`.

`PKGBUILD` builds from the GitHub release tag. `check()` runs the test suite.
`makedepends` is only `cargo`. The toolchain must be Rust 1.88 or newer.

## Release steps

The repository must be public, because makepkg downloads the tag archive from
GitHub.

```
cd packaging/aur
# bump pkgver in PKGBUILD (and reset pkgrel=1), then:
updpkgsums
makepkg --printsrcinfo > .SRCINFO
makepkg -f          # builds and runs the tests
```

Commit `PKGBUILD` and `.SRCINFO` to the AUR git repository
(`ssh://aur@aur.archlinux.org/den-session.git`). The `.SRCINFO` in this
directory carries the checksums of the current `pkgver`, so both files must
be regenerated together in one bump.

## Services

The package installs `/usr/lib/systemd/user/den.service` (from
`packaging/den.service`, `ExecStart=/usr/bin/dend`). dend still needs the niri
session environment. See [First run](../../README.md#first-run).

## den-session-bin

`../aur-bin/PKGBUILD` downloads `den-vX.Y.Z-linux-{amd64,arm64}.tar.gz` from the
GitHub release (its checksums are in the release's `checksums.txt`). The
tarball must contain `den.service`, `howto.md` and `protocol.md` next to the
binaries. `release.yml` adds them. For this reason the first usable release is
the one after 0.3.1 (the PKGBUILD says 0.3.2 for that reason). The steps are
the same as above: bump `pkgver`, run `updpkgsums`, run
`makepkg --printsrcinfo > .SRCINFO`, then push to
`ssh://aur@aur.archlinux.org/den-session-bin.git`.
