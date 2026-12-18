#!/usr/bin/env bash
set -euo pipefail

tag="$1"
dist="$(realpath "$2")"
out="$(realpath -m "$3")"
seckey="${4:-}"
if [[ -n "${seckey}" ]]; then
  seckey="$(realpath "${seckey}")"
  [[ -f "${seckey}" ]] || { echo "signing key not found: ${seckey}" >&2; exit 1; }
fi
keyid="${5:-}"
pkgver="${tag#v}"

pass_file=""
if [[ -n "${seckey}" && -n "${SIGN_PASS:-}" ]]; then
  pass_file="$(mktemp)"
  chmod 600 "${pass_file}"
  printf '%s' "${SIGN_PASS}" > "${pass_file}"
  trap 'rm -f "${pass_file}"' EXIT
fi

build_arch() {
  local arch="$1" binarch="$2"
  local dir="${out}/${arch}"
  local tarball="den-${tag}-linux-${binarch}.tar.gz"
  local sum
  sum="$(sha256sum "${dist}/${tarball}" | cut -d' ' -f1)"
  mkdir -p "${dir}"
  cp "${dist}/${tarball}" "${dir}/"

  cp "$(dirname "$0")/../packaging/den-session.install" "${dir}/den.install"

  cat > "${dir}/PKGBUILD" <<EOF
pkgname=den
pkgver=${pkgver}
pkgrel=1
pkgdesc="Durable session environments for niri"
arch=(${arch})
url="https://github.com/pandalec/den"
license=(GPL-3.0-or-later)
# Runtime tools den drives: zmx (sessions), niri (the only compositor
# backend), ghostty (terminal), gdbus from glib2 (present-surface).
# zmx comes from the AUR (zmx-bin provides it).
depends=(glibc zmx niri ghostty glib2)
optdepends=('openssh: remote hosts (den host add, den ssh)'
            'fzf: interactive picker (den pick)')
options=(!strip)
install=den.install
source=("${tarball}")
sha256sums=('${sum}')

package() {
  install -Dm755 "den-${tag}-linux-${binarch}/den" "\$pkgdir/usr/bin/den"
  install -Dm755 "den-${tag}-linux-${binarch}/dend" "\$pkgdir/usr/bin/dend"
  install -Dm644 "den-${tag}-linux-${binarch}/den.bash" "\$pkgdir/usr/share/bash-completion/completions/den"
  install -Dm644 "den-${tag}-linux-${binarch}/den.fish" "\$pkgdir/usr/share/fish/vendor_completions.d/den.fish"
  install -Dm644 "den-${tag}-linux-${binarch}/LICENSE" "\$pkgdir/usr/share/licenses/den/LICENSE"
  install -Dm644 "den-${tag}-linux-${binarch}/README.md" "\$pkgdir/usr/share/doc/den/README.md"
  rm -rf "\$pkgdir/usr/src"
}
EOF

  cat > "${dir}/.build.sh" <<EOF
set -euo pipefail
ARCH='${arch}'
TARBALL='${tarball}'
PKGVER='${pkgver}'
HOST_UID='$(id -u)'
HOST_GID='$(id -g)'
SIGN_KEY='${seckey:+/seckey.asc}'
SIGN_KEYID='${keyid}'
EOF
  cat >> "${dir}/.build.sh" <<'EOF'
useradd -m builder
chown -R builder:builder /work
runuser -u builder -- makepkg -f -A --nodeps --noconfirm
rm -rf /work/pkg /work/src "/work/${TARBALL}"

if [[ "${ARCH}" != x86_64 ]]; then
  # The PKGBUILD only repackages a prebuilt binary, so rewrite the arch
  # metadata instead of cross-building, and regenerate .MTREE checksums.
  pkgfile="den-${PKGVER}-1-x86_64.pkg.tar.zst"
  newfile="den-${PKGVER}-1-${ARCH}.pkg.tar.zst"
  tmp="$(mktemp -d)"
  bsdtar -xf "/work/${pkgfile}" -C "${tmp}"
  sed -i "s/^arch = x86_64$/arch = ${ARCH}/" "${tmp}/.PKGINFO"
  sed -i "s/^pkgarch = x86_64$/pkgarch = ${ARCH}/" "${tmp}/.BUILDINFO"
  (
    cd "${tmp}"
    find . -mindepth 1 -print0 | LC_ALL=C sort -z \
      | LANG=C bsdtar -cnf - --format=mtree \
        --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link' \
        --null --files-from - --exclude .MTREE \
      | gzip -c -f -n > .MTREE
    bsdtar -caf "/work/${newfile}" .PKGINFO .BUILDINFO .MTREE usr
  )
  rm "/work/${pkgfile}"
  rm -rf "${tmp}"
fi

newpkg="den-${PKGVER}-1-${ARCH}.pkg.tar.zst"
find . -maxdepth 1 -name 'den-*.pkg.tar.zst*' ! -name "${newpkg}*" -delete

if [[ -n "${SIGN_KEY}" ]]; then
  # /tmp, not /work: the gnupg home must not leak into the published repo.
  export GNUPGHOME=/tmp/gnupg
  mkdir -p "${GNUPGHOME}"
  chmod 700 "${GNUPGHOME}"
  gpg --batch --import /seckey.asc
  sign=(--batch --yes --detach-sign)
  if [[ -n "${SIGN_KEYID}" ]]; then
    sign+=(--local-user "${SIGN_KEYID}")
  fi
  if [[ -f /run/secret/pass ]]; then
    # Loopback also leaves the key unlocked in the agent so repo-add's
    # gpgme signing succeeds.
    sign+=(--pinentry-mode loopback --passphrase-file /run/secret/pass)
  fi
  for pkg in den-*.pkg.tar.zst; do
    gpg "${sign[@]}" --output "${pkg}.sig" "${pkg}"
  done
  repo_add=(--sign)
  if [[ -n "${SIGN_KEYID}" ]]; then
    repo_add+=(--key "${SIGN_KEYID}")
  fi
  repo-add "${repo_add[@]}" pandale.db.tar.gz den-*.pkg.tar.zst
else
  repo-add pandale.db.tar.gz den-*.pkg.tar.zst
fi

rm -f pandale.db.old pandale.files.old
# GitHub Pages does not reliably serve git symlinks; store the
# databases the symlinks point to as regular files.
for db in pandale.db pandale.files; do
  cp -L "${db}" "${db}.copy" && mv "${db}.copy" "${db}"
done
if [[ -n "${SIGN_KEY}" ]]; then
  for db in pandale.db.sig pandale.files.sig; do
    cp -L "${db}" "${db}.copy" && mv "${db}.copy" "${db}"
  done
fi
chown -R "${HOST_UID}:${HOST_GID}" /work
rm /work/.build.sh
EOF

  local -a run_args=(--rm -v "${dir}":/work -w /work)
  if [[ -n "${seckey}" ]]; then
    run_args+=(-v "${seckey}":/seckey.asc:ro)
    if [[ -n "${pass_file}" ]]; then
      run_args+=(-v "${pass_file}":/run/secret/pass:ro)
    fi
  fi
  docker run "${run_args[@]}" \
    archlinux:base-devel@sha256:77c25013573c376b92eb96021aa0e2920d7430c0cb81c44dcfe98838d4b05b4a \
    bash /work/.build.sh
}

build_arch x86_64 amd64
build_arch aarch64 arm64
