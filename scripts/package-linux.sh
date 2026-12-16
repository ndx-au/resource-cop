#!/usr/bin/env bash
set -euo pipefail

PROFILE="release"
OUT_DIR="dist"
SKIP_BUILD=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      PROFILE="$2"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
if [[ -z "$VERSION" ]]; then
  echo "Failed to determine workspace version from Cargo.toml" >&2
  exit 1
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  if [[ "$PROFILE" == "release" ]]; then
    cargo build --release --locked -p resource-copd -p rcop -p resource-cop-tray -p resource-cop-ui
  else
    cargo build --locked -p resource-copd -p rcop -p resource-cop-tray -p resource-cop-ui
  fi
fi

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BIN_DIR="${TARGET_DIR}/${PROFILE}"
for bin in resource-copd rcop resource-cop-tray resource-cop-ui; do
  if [[ ! -x "${BIN_DIR}/${bin}" ]]; then
    echo "Missing binary: ${BIN_DIR}/${bin}" >&2
    exit 1
  fi
done

mkdir -p "$OUT_DIR"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# 1. Stage .deb package
DEB_ROOT="${WORK_DIR}/deb"
install -d -m 0755 \
  "${DEB_ROOT}/DEBIAN" \
  "${DEB_ROOT}/usr/bin" \
  "${DEB_ROOT}/lib/systemd/system" \
  "${DEB_ROOT}/usr/lib/systemd/user" \
  "${DEB_ROOT}/usr/share/polkit-1/actions" \
  "${DEB_ROOT}/usr/share/resource-cop/skills/resource-cop" \
  "${DEB_ROOT}/usr/share/doc/resource-cop"

for bin in resource-copd rcop resource-cop-tray resource-cop-ui; do
  install -m 0755 "${BIN_DIR}/${bin}" "${DEB_ROOT}/usr/bin/${bin}"
done

install -m 0644 packaging/systemd/resource-copd.service "${DEB_ROOT}/lib/systemd/system/"
install -m 0644 packaging/systemd/workstation-containers.slice "${DEB_ROOT}/lib/systemd/system/"
install -m 0644 packaging/systemd/rcop-builds.slice "${DEB_ROOT}/lib/systemd/system/"
install -m 0644 packaging/systemd/rcop-ai-local.slice "${DEB_ROOT}/lib/systemd/system/"
install -m 0644 packaging/systemd/resource-copd-user.service "${DEB_ROOT}/usr/lib/systemd/user/"
install -m 0644 packaging/polkit/au.ndx.resource-cop.policy "${DEB_ROOT}/usr/share/polkit-1/actions/"
install -m 0644 skills/resource-cop/SKILL.md "${DEB_ROOT}/usr/share/resource-cop/skills/resource-cop/SKILL.md"

install -m 0644 LICENSE "${DEB_ROOT}/usr/share/doc/resource-cop/copyright"

sed "s/@VERSION@/${VERSION}/g" packaging/deb/control.in > "${DEB_ROOT}/DEBIAN/control"
chmod 0644 "${DEB_ROOT}/DEBIAN/control"

DEB_FILE="${OUT_DIR}/resource-cop_${VERSION}_amd64.deb"
dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB_FILE"

# 2. Stage release tarball
TAR_NAME="resource-cop-${VERSION}-x86_64-unknown-linux-gnu"
TAR_ROOT="${WORK_DIR}/${TAR_NAME}"
install -d -m 0755 \
  "${TAR_ROOT}/bin" \
  "${TAR_ROOT}/packaging/systemd" \
  "${TAR_ROOT}/packaging/polkit" \
  "${TAR_ROOT}/skills/resource-cop"

for bin in resource-copd rcop resource-cop-tray resource-cop-ui; do
  install -m 0755 "${BIN_DIR}/${bin}" "${TAR_ROOT}/bin/${bin}"
done
install -m 0644 packaging/systemd/* "${TAR_ROOT}/packaging/systemd/"
install -m 0644 packaging/polkit/au.ndx.resource-cop.policy "${TAR_ROOT}/packaging/polkit/"
install -m 0644 skills/resource-cop/SKILL.md "${TAR_ROOT}/skills/resource-cop/SKILL.md"

install -m 0644 LICENSE "${TAR_ROOT}/LICENSE"

TAR_FILE="${OUT_DIR}/${TAR_NAME}.tar.gz"
tar -C "$WORK_DIR" -czf "$TAR_FILE" "$TAR_NAME"

# 3. Generate SHA256SUMS
(
  cd "$OUT_DIR"
  sha256sum "$(basename "$DEB_FILE")" "$(basename "$TAR_FILE")" > SHA256SUMS
)

echo "=== .deb info ==="
dpkg-deb -I "$DEB_FILE"
echo "=== .deb contents ==="
dpkg-deb -c "$DEB_FILE"
echo "=== SHA256SUMS ==="
cat "${OUT_DIR}/SHA256SUMS"
