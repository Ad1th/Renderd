#!/usr/bin/env bash
# package.sh - Builds the Linux release files from already built binaries.
#
#   tools/package-linux/package.sh <version> <arch> [options]
#
#   version   1.2.3 or v1.2.3 (a pre-release like 1.2.3-rc.1 is fine)
#   arch      x86_64 or aarch64
#
# Options:
#   --bin-dir DIR   where renderd, renderd-host and renderd-viewer are
#                   (default: target/release)
#   --out-dir DIR   where the packages go (default: dist)
#   --formats LIST  comma separated: tar,deb,rpm (default: all three)
#
# Output, for version 1.2.3 on x86_64:
#   renderd-stream-1.2.3-linux-x86_64.tar.gz   for install.sh and a manual install
#   renderd-stream_1.2.3_amd64.deb             Debian, Ubuntu and friends
#   renderd-stream-1.2.3-1.x86_64.rpm          Fedora, openSUSE and friends
# Each file gets a .sha256 next to it, in `sha256sum` format.
#
# The script only packs. Build the binaries first (see docs/LINUX.md).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

# The package name. Debian and Ubuntu already have an unrelated package
# called renderd (a map tile server), so the files and packages carry this
# name. The app and its commands are still renderd.
PACKAGE="renderd-stream"

usage() {
  sed -n '2,24p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
  echo "package.sh: $*" >&2
  exit 1
}

BIN_DIR="${REPO_ROOT}/target/release"
OUT_DIR="${REPO_ROOT}/dist"
FORMATS="tar,deb,rpm"
POSITIONAL=()

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) [ $# -ge 2 ] || die "--bin-dir needs a value"; BIN_DIR="$2"; shift 2 ;;
    --out-dir) [ $# -ge 2 ] || die "--out-dir needs a value"; OUT_DIR="$2"; shift 2 ;;
    --formats) [ $# -ge 2 ] || die "--formats needs a value"; FORMATS="$2"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    -*) die "unknown option: $1" ;;
    *) POSITIONAL+=("$1"); shift ;;
  esac
done

[ "${#POSITIONAL[@]}" -eq 2 ] || { usage >&2; exit 2; }
VERSION="${POSITIONAL[0]#v}"
ARCH="${POSITIONAL[1]}"

if ! [[ "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]]; then
  die "version must look like 1.2.3 or 1.2.3-rc.1, got '${VERSION}'"
fi

case "${ARCH}" in
  x86_64) DEB_ARCH="amd64"; RPM_ARCH="x86_64" ;;
  aarch64) DEB_ARCH="arm64"; RPM_ARCH="aarch64" ;;
  *) die "arch must be x86_64 or aarch64, got '${ARCH}'" ;;
esac

want() {
  case ",${FORMATS}," in *",$1,"*) return 0 ;; *) return 1 ;; esac
}

for format in ${FORMATS//,/ }; do
  case "${format}" in
    tar | deb | rpm) ;;
    *) die "unknown format '${format}' (use tar, deb or rpm)" ;;
  esac
done

BINARIES=(renderd renderd-host renderd-viewer)
for binary in "${BINARIES[@]}"; do
  [ -f "${BIN_DIR}/${binary}" ] || die "${BIN_DIR}/${binary} not found, build it first"
done

ICON_DIR="${REPO_ROOT}/crates/renderd-desktop/icons"
for icon in 32x32.png 128x128.png 128x128@2x.png icon.png; do
  [ -f "${ICON_DIR}/${icon}" ] || die "icon ${ICON_DIR}/${icon} not found"
done

# One timestamp for everything, so a rebuild of the same commit matches.
EPOCH="${SOURCE_DATE_EPOCH:-$(date -u +%s)}"
ISO_DATE="$(date -u -d "@${EPOCH}" +%Y-%m-%d)"
RPM_DATE="$(LC_ALL=C date -u -d "@${EPOCH}" +"%a %b %d %Y")"

# Pre-releases must sort before the final release. Debian uses ~ for that, and
# rpm cannot have a dash in its version, so the suffix moves into the release.
BASE_VERSION="${VERSION%%-*}"
PRERELEASE=""
if [ "${BASE_VERSION}" != "${VERSION}" ]; then
  PRERELEASE="${VERSION#*-}"
fi
if [ -n "${PRERELEASE}" ]; then
  DEB_VERSION="${BASE_VERSION}~${PRERELEASE}"
  RPM_RELEASE="0.${PRERELEASE//-/.}.1"
else
  DEB_VERSION="${VERSION}"
  RPM_RELEASE="1"
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

# The tree every format starts from. Paths are relative to the install prefix.
TREE="${WORK}/tree"
mkdir -p "${TREE}/bin" "${TREE}/share/applications" "${TREE}/share/metainfo" \
  "${TREE}/share/doc/${PACKAGE}"

for binary in "${BINARIES[@]}"; do
  install -m 0755 "${BIN_DIR}/${binary}" "${TREE}/bin/${binary}"
done

install -m 0644 "${SCRIPT_DIR}/dev.renderd.Renderd.desktop" \
  "${TREE}/share/applications/dev.renderd.Renderd.desktop"

sed -e "s/@VERSION@/${VERSION}/g" -e "s/@DATE@/${ISO_DATE}/g" \
  "${SCRIPT_DIR}/dev.renderd.Renderd.metainfo.xml.in" \
  > "${TREE}/share/metainfo/dev.renderd.Renderd.metainfo.xml"
chmod 0644 "${TREE}/share/metainfo/dev.renderd.Renderd.metainfo.xml"

install_icon() {
  local size="$1" source="$2"
  mkdir -p "${TREE}/share/icons/hicolor/${size}/apps"
  install -m 0644 "${ICON_DIR}/${source}" \
    "${TREE}/share/icons/hicolor/${size}/apps/dev.renderd.Renderd.png"
}
install_icon 32x32 32x32.png
install_icon 128x128 128x128.png
install_icon 256x256 "128x128@2x.png"
install_icon 512x512 icon.png

install -m 0644 "${REPO_ROOT}/README.md" "${TREE}/share/doc/${PACKAGE}/README.md"

HAVE_LICENSE=0
if [ -f "${REPO_ROOT}/LICENSE" ]; then
  HAVE_LICENSE=1
  install -m 0644 "${REPO_ROOT}/LICENSE" "${TREE}/share/doc/${PACKAGE}/LICENSE"
else
  echo "package.sh: warning: no LICENSE file in the repository, packing without it" >&2
fi

mkdir -p "${OUT_DIR}"
OUT_DIR="$(cd "${OUT_DIR}" && pwd)"

checksum() {
  (cd "$(dirname "$1")" && sha256sum "$(basename "$1")" > "$(basename "$1").sha256")
}

# --- tar.gz -----------------------------------------------------------------
build_tar() {
  local name="${PACKAGE}-${VERSION}-linux-${ARCH}"
  local top="${WORK}/tar/${name}"
  mkdir -p "${top}"
  cp -a "${TREE}/bin" "${TREE}/share" "${top}/"
  # The licence and readme sit at the top of the archive as well.
  install -m 0644 "${REPO_ROOT}/README.md" "${top}/README.md"
  if [ "${HAVE_LICENSE}" -eq 1 ]; then
    install -m 0644 "${REPO_ROOT}/LICENSE" "${top}/LICENSE"
  fi
  rm -rf "${top}/share/doc"
  tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${EPOCH}" \
    -C "${WORK}/tar" -cf - "${name}" | gzip -9n > "${OUT_DIR}/${name}.tar.gz"
  checksum "${OUT_DIR}/${name}.tar.gz"
  echo "==> ${OUT_DIR}/${name}.tar.gz"
}

# --- deb --------------------------------------------------------------------
build_deb() {
  command -v dpkg-deb > /dev/null || die "dpkg-deb not found (apt-get install dpkg)"
  local root="${WORK}/deb"
  mkdir -p "${root}/usr" "${root}/DEBIAN"
  cp -a "${TREE}/bin" "${TREE}/share" "${root}/usr/"

  # Debian wants a copyright file in the doc folder.
  if [ "${HAVE_LICENSE}" -eq 1 ]; then
    install -m 0644 "${REPO_ROOT}/LICENSE" "${root}/usr/share/doc/${PACKAGE}/copyright"
  else
    printf 'Renderd is released under the MIT license.\nSee https://github.com/Ad1th/Renderd for the full text.\n' \
      > "${root}/usr/share/doc/${PACKAGE}/copyright"
    chmod 0644 "${root}/usr/share/doc/${PACKAGE}/copyright"
  fi
  rm -f "${root}/usr/share/doc/${PACKAGE}/LICENSE"

  local size
  size="$(du -sk "${root}/usr" | cut -f1)"
  sed -e "s/@DEB_VERSION@/${DEB_VERSION}/g" -e "s/@DEB_ARCH@/${DEB_ARCH}/g" \
    -e "s/@INSTALLED_SIZE@/${size}/g" \
    "${SCRIPT_DIR}/deb-control.in" > "${root}/DEBIAN/control"

  local file="${OUT_DIR}/${PACKAGE}_${VERSION}_${DEB_ARCH}.deb"
  # xz because older dpkg versions cannot read the zstd default of newer ones.
  dpkg-deb --root-owner-group -Zxz --build "${root}" "${file}" > /dev/null
  checksum "${file}"
  echo "==> ${file}"
}

# --- rpm --------------------------------------------------------------------
build_rpm() {
  command -v rpmbuild > /dev/null || die "rpmbuild not found (apt-get install rpm)"
  local top="${WORK}/rpm"
  local stage="${WORK}/rpm-stage"
  mkdir -p "${top}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS} "${stage}/usr"
  cp -a "${TREE}/bin" "${TREE}/share" "${stage}/usr/"

  local license_line=""
  if [ "${HAVE_LICENSE}" -eq 1 ]; then
    license_line="%license /usr/share/doc/${PACKAGE}/LICENSE"
  fi

  sed -e "s|@RPM_VERSION@|${BASE_VERSION}|g" -e "s|@RPM_RELEASE@|${RPM_RELEASE}|g" \
    -e "s|@RPM_ARCH@|${RPM_ARCH}|g" -e "s|@STAGE_DIR@|${stage}|g" \
    -e "s|@RPM_DATE@|${RPM_DATE}|g" -e "s|@VERSION@|${VERSION}|g" \
    -e "s|@LICENSE_LINE@|${license_line}|g" \
    "${SCRIPT_DIR}/${PACKAGE}.spec.in" > "${top}/SPECS/${PACKAGE}.spec"

  rpmbuild -bb --quiet --target "${RPM_ARCH}" \
    --define "_topdir ${top}" \
    --define "_build_id_links none" \
    --define "source_date_epoch_from_changelog 0" \
    "${top}/SPECS/${PACKAGE}.spec"

  local built
  built="$(find "${top}/RPMS" -name '*.rpm' | head -n 1)"
  [ -n "${built}" ] || die "rpmbuild produced no package"
  local file="${OUT_DIR}/${PACKAGE}-${BASE_VERSION}-${RPM_RELEASE}.${RPM_ARCH}.rpm"
  cp "${built}" "${file}"
  checksum "${file}"
  echo "==> ${file}"
}

if want tar; then build_tar; fi
if want deb; then build_deb; fi
if want rpm; then build_rpm; fi
