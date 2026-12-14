# AUR package: den-mux

The AUR's `den` is an unrelated Python tool that also installs `/usr/bin/den`,
so this project's package is `den-mux` (it declares `conflicts=(den)`). The
installed programs are still `den` and `dend`.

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
(`ssh://aur@aur.archlinux.org/den-mux.git`). `.SRCINFO` in this directory is a
template: its checksum is `SKIP` until `updpkgsums` has run.

## Services

The package installs `/usr/lib/systemd/user/den.service` (from
`packaging/den.service`, `ExecStart=/usr/bin/dend`). dend still needs the niri
session environment; see the [how-to](../../docs/howto.md#first-run).
