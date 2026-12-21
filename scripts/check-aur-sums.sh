#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

fail() {
    printf 'check-aur-sums: %s\n' "$1" >&2
    exit "${2:-1}"
}

pkgver=$(grep -m1 '^pkgver=' packaging/aur/PKGBUILD | cut -d= -f2)
bin_pkgver=$(grep -m1 '^pkgver=' packaging/aur-bin/PKGBUILD | cut -d= -f2)
[[ "$pkgver" == "$bin_pkgver" ]] \
    || fail "pkgver differs: packaging/aur=$pkgver packaging/aur-bin=$bin_pkgver"

aur_sum=$(grep -m1 '^sha256sums=' packaging/aur/PKGBUILD | sed "s/.*('\([0-9a-f]*\)'.*/\1/")
bin_amd64=$(grep -m1 '^sha256sums_x86_64=' packaging/aur-bin/PKGBUILD | sed "s/.*('\([0-9a-f]*\)'.*/\1/")
bin_arm64=$(grep -m1 '^sha256sums_aarch64=' packaging/aur-bin/PKGBUILD | sed "s/.*('\([0-9a-f]*\)'.*/\1/")
for sum in "$aur_sum" "$bin_amd64" "$bin_arm64"; do
    [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || fail "not a sha256 in the PKGBUILDs: $sum"
done

if ! gh release view "v$pkgver" >/dev/null 2>&1; then
    printf 'check-aur-sums: no release v%s yet; sums are verified once it exists\n' "$pkgver"
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

gh release download "v$pkgver" --pattern '*.tar.gz' --dir "$work" >/dev/null
(
    cd "$work"
    printf '%s  %s\n' \
        "$bin_amd64" "den-v${pkgver}-linux-amd64.tar.gz" \
        "$bin_arm64" "den-v${pkgver}-linux-arm64.tar.gz" \
        | sha256sum -c - \
        || fail "packaging/aur-bin sums do not match the release v$pkgver assets"
)

# the PKGBUILD builds from its source= URL, so the sum must match those bytes
url=$(grep -m1 '^url=' packaging/aur/PKGBUILD | cut -d= -f2 | tr -d '"')
curl -fsSL "$url/archive/refs/tags/v$pkgver.tar.gz" > "$work/source.tar.gz"
(
    cd "$work"
    printf '%s  %s\n' "$aur_sum" source.tar.gz \
        | sha256sum -c - \
        || fail "packaging/aur sum does not match the v$pkgver source tarball"
)

printf 'check-aur-sums: both PKGBUILDs match release v%s\n' "$pkgver"
