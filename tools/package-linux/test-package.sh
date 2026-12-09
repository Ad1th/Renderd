#!/usr/bin/env bash
# test-package.sh - Checks that package.sh makes valid packages.
#
# It packs three fake binaries, so no build is needed, then looks inside the
# tarball, the .deb and the .rpm. Needs dpkg-deb and rpmbuild (apt-get install
# dpkg rpm). desktop-file-validate and appstreamcli are used when installed.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGE="${SCRIPT_DIR}/package.sh"

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

failures=0
pass() { echo "ok    $1"; }
fail() {
  echo "FAIL  $1" >&2
  failures=$((failures + 1))
}
check() {
  local what="$1"
  shift
  if "$@" > /dev/null 2>&1; then pass "${what}"; else fail "${what}"; fi
}

# contains <what> <text> <pattern>: passes when the text has a line matching.
# The text is passed as a value so an early-exiting grep cannot break a pipe.
contains() {
  if grep -q -- "$3" <<< "$2"; then pass "$1"; else fail "$1"; fi
}

mkdir -p "${WORK}/bin"
for binary in renderd renderd-host renderd-viewer; do
  printf '#!/bin/sh\necho "%s 9.8.7"\n' "${binary}" > "${WORK}/bin/${binary}"
  chmod +x "${WORK}/bin/${binary}"
done

# A fixed clock keeps the output stable between runs.
export SOURCE_DATE_EPOCH=1767225600

for arch in x86_64 aarch64; do
  out="${WORK}/out-${arch}"
  case "${arch}" in
    x86_64) deb_arch=amd64 ;;
    aarch64) deb_arch=arm64 ;;
  esac
  "${PACKAGE}" "v9.8.7" "${arch}" --bin-dir "${WORK}/bin" --out-dir "${out}" > /dev/null

  tarball="${out}/renderd-stream-9.8.7-linux-${arch}.tar.gz"
  deb="${out}/renderd-stream_9.8.7_${deb_arch}.deb"
  rpm="${out}/renderd-stream-9.8.7-1.${arch}.rpm"

  for file in "${tarball}" "${deb}" "${rpm}"; do
    check "${arch}: $(basename "${file}") exists" test -s "${file}"
    check "${arch}: $(basename "${file}").sha256 verifies" \
      bash -c "cd '${out}' && sha256sum -c '$(basename "${file}").sha256'"
  done

  listing="$(tar -tzf "${tarball}")"
  for path in bin/renderd bin/renderd-host bin/renderd-viewer \
    share/applications/dev.renderd.Renderd.desktop \
    share/metainfo/dev.renderd.Renderd.metainfo.xml \
    share/icons/hicolor/128x128/apps/dev.renderd.Renderd.png README.md; do
    if grep -q "/${path}\$" <<< "${listing}"; then
      pass "${arch}: tarball has ${path}"
    else
      fail "${arch}: tarball has ${path}"
    fi
  done

  info="$(dpkg-deb --info "${deb}")"
  contains "${arch}: deb package name" "${info}" "^ Package: renderd-stream\$"
  contains "${arch}: deb conflicts with the unrelated renderd" "${info}" "^ Conflicts: renderd\$"
  contains "${arch}: deb architecture" "${info}" "^ Architecture: ${deb_arch}\$"
  contains "${arch}: deb depends" "${info}" "Depends: libc6 (>= 2.35), libva2"
  contains "${arch}: deb depends on the X11 keyboard library" "${info}" "libxkbcommon-x11-0"
  contains "${arch}: deb depends on ALSA for sound" "${info}" "libasound2t64 | libasound2"
  contains "${arch}: deb recommends" "${info}" "Recommends: xdg-desktop-portal"
  contents="$(dpkg-deb --contents "${deb}")"
  contains "${arch}: deb has the host" "${contents}" "/usr/bin/renderd-host"
  contains "${arch}: deb has the desktop file" "${contents}" "/usr/share/applications/dev.renderd.Renderd.desktop"
  contains "${arch}: deb docs follow the package name" "${contents}" "/usr/share/doc/renderd-stream/copyright"

  check "${arch}: rpm metadata reads" rpm -qpi "${rpm}"
  contains "${arch}: rpm package name" "$(rpm -qp --qf '%{NAME}\n' "${rpm}")" "^renderd-stream\$"
  requires="$(rpm -qpR "${rpm}")"
  for need in libva webkit2gtk4.1 gtk3 pipewire-libs alsa-lib libxkbcommon-x11; do
    if grep -qx "${need}" <<< "${requires}"; then
      pass "${arch}: rpm requires ${need}"
    else
      fail "${arch}: rpm requires ${need}"
    fi
  done
  files="$(rpm -qpl "${rpm}")"
  contains "${arch}: rpm has the viewer" "${files}" "^/usr/bin/renderd-viewer\$"
done

# A pre-release must sort before the final release in both formats.
pre="${WORK}/out-pre"
"${PACKAGE}" 9.8.7-rc.1 x86_64 --bin-dir "${WORK}/bin" --out-dir "${pre}" > /dev/null
contains "pre-release deb version uses a tilde" \
  "$(dpkg-deb --field "${pre}/renderd-stream_9.8.7-rc.1_amd64.deb" Version)" "^9.8.7~rc.1\$"
check "tilde version sorts first" dpkg --compare-versions 9.8.7~rc.1 lt 9.8.7
contains "pre-release rpm release starts at 0" \
  "$(rpm -qp --qf '%{VERSION} %{RELEASE}\n' "${pre}"/*.rpm)" "^9.8.7 0.rc.1.1\$"

# Metadata files should pass their validators when those are installed.
tree="${WORK}/tree"
mkdir -p "${tree}"
tar -xzf "${WORK}/out-x86_64/renderd-stream-9.8.7-linux-x86_64.tar.gz" -C "${tree}" --strip-components=1
if command -v desktop-file-validate > /dev/null; then
  check "desktop file validates" desktop-file-validate "${tree}/share/applications/dev.renderd.Renderd.desktop"
fi
if command -v appstreamcli > /dev/null; then
  check "metainfo validates" appstreamcli validate --no-net "${tree}/share/metainfo/dev.renderd.Renderd.metainfo.xml"
fi

# Bad input is refused with a message, not a half-made package.
check "an unknown arch is refused" bash -c "! '${PACKAGE}' 1.0.0 riscv64 --bin-dir '${WORK}/bin' --out-dir '${WORK}/x'"
check "a bad version is refused" bash -c "! '${PACKAGE}' one.two x86_64 --bin-dir '${WORK}/bin' --out-dir '${WORK}/x'"
check "a missing binary is refused" bash -c "! '${PACKAGE}' 1.0.0 x86_64 --bin-dir '${WORK}/nothing' --out-dir '${WORK}/x'"

if [ "${failures}" -ne 0 ]; then
  echo "${failures} check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
