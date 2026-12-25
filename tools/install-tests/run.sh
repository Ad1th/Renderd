#!/usr/bin/env bash
# run.sh - Tests install.sh against a fake release folder.
#
# A release is faked with tools/package-linux/package.sh and three stand-in
# binaries, then served from a local folder through the download override
# variables, so nothing touches the network or the real home folder.
#
#   tools/install-tests/run.sh
#
# Set RENDERD_TEST_SYSTEM=1 to also run a real `--system` install into
# /usr/local (needs root or passwordless sudo). CI does; it is off by default
# so a laptop run never writes outside a temp folder.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
INSTALL="${REPO_ROOT}/install.sh"

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

failures=0
pass() { echo "ok    $1"; }
fail() {
  echo "FAIL  $1" >&2
  failures=$((failures + 1))
}
# check <what> <command...>
check() {
  local what="$1"
  shift
  if "$@" > /dev/null 2>&1; then pass "${what}"; else fail "${what}"; fi
}
# refuses <what> <command...>: passes when the command fails
refuses() {
  local what="$1"
  shift
  if "$@" > /dev/null 2>&1; then fail "${what}"; else pass "${what}"; fi
}
# contains <what> <text> <fixed string>
contains() {
  if grep -qF -- "$3" <<< "$2"; then pass "$1"; else fail "$1: wanted '$3' in: $2"; fi
}

case "$(uname -m)" in
  x86_64 | amd64) ARCH=x86_64 ;;
  aarch64 | arm64) ARCH=aarch64 ;;
  *)
    echo "run.sh: no Linux release for $(uname -m)" >&2
    exit 1
    ;;
esac

# --- a fake release ---------------------------------------------------------

FAKE_BIN="${WORK}/fake-bin"
mkdir -p "${FAKE_BIN}"
for binary in renderd renderd-host renderd-viewer; do
  printf '#!/bin/sh\necho "%s 9.9.9"\n' "${binary}" > "${FAKE_BIN}/${binary}"
  chmod +x "${FAKE_BIN}/${binary}"
done

RELEASES="${WORK}/releases"
TAG_DIR="${RELEASES}/v9.9.9"
mkdir -p "${TAG_DIR}"
"${REPO_ROOT}/tools/package-linux/package.sh" 9.9.9 "${ARCH}" \
  --bin-dir "${FAKE_BIN}" --out-dir "${TAG_DIR}" --formats tar > /dev/null 2>&1
(cd "${TAG_DIR}" && cat ./*.sha256 > SHA256SUMS.txt)
printf '{\n  "tag_name": "v9.9.9",\n  "name": "Renderd v9.9.9"\n}\n' > "${RELEASES}/latest.json"

export RENDERD_DOWNLOAD_BASE="file://${RELEASES}"
export RENDERD_API_URL="file://${RELEASES}/latest.json"
# Pretend every library is present unless a test says otherwise.
export RENDERD_LDCONFIG_CMD="printf libva.so.2\nlibva-drm.so.2\nlibdrm.so.2\nlibpipewire-0.3.so.0\nlibasound.so.2\nlibxkbcommon-x11.so.0\nlibgtk-3.so.0\nlibwebkit2gtk-4.1.so.0\n"
# A clean PATH entry list keeps the PATH advice predictable.
export PATH="/usr/bin:/bin"

new_home() {
  local home="${WORK}/home-$1"
  mkdir -p "${home}"
  echo "${home}"
}

# --- default user install ---------------------------------------------------

HOME_A="$(new_home a)"
mkdir -p "${HOME_A}/.local/share/applications"
echo "keep me" > "${HOME_A}/.local/share/applications/other.desktop"

out="$(HOME="${HOME_A}" sh "${INSTALL}" 2>&1)" || { echo "${out}" >&2; fail "latest install runs"; }
contains "install names the version it found" "${out}" "Installing Renderd 9.9.9"
contains "install verifies the checksum" "${out}" "Checksum OK."
contains "install warns when ~/.local/bin is not on PATH" "${out}" "is not on your PATH"

LOCAL="${HOME_A}/.local"
for path in bin/renderd bin/renderd-host bin/renderd-viewer \
  share/applications/dev.renderd.Renderd.desktop \
  share/icons/hicolor/128x128/apps/dev.renderd.Renderd.png \
  share/metainfo/dev.renderd.Renderd.metainfo.xml \
  share/doc/renderd/README.md share/renderd/install-manifest; do
  check "installed ${path}" test -f "${LOCAL}/${path}"
done
check "binaries are executable" test -x "${LOCAL}/bin/renderd-host"
contains "an installed binary runs" "$("${LOCAL}/bin/renderd-viewer")" "renderd-viewer 9.9.9"
contains "the menu entry points at the full path" \
  "$(cat "${LOCAL}/share/applications/dev.renderd.Renderd.desktop")" "Exec=${LOCAL}/bin/renderd"
contains "the manifest lists the viewer" "$(cat "${LOCAL}/share/renderd/install-manifest")" "file ${LOCAL}/bin/renderd-viewer"

# --- uninstall removes exactly what was installed --------------------------

out="$(HOME="${HOME_A}" sh "${INSTALL}" --uninstall 2>&1)" || fail "uninstall runs"
contains "uninstall reports what it removed" "${out}" "Removed"
check "uninstall removed the binaries" test ! -e "${LOCAL}/bin/renderd"
check "uninstall removed the manifest" test ! -e "${LOCAL}/share/renderd/install-manifest"
check "uninstall left an unrelated file alone" test -f "${LOCAL}/share/applications/other.desktop"
check "uninstall removed the folders it made" test ! -d "${LOCAL}/share/renderd"
check "uninstall removed the icon folders it made" test ! -d "${LOCAL}/share/icons"
remaining="$(cd "${LOCAL}" && find . | sort | tr '\n' ' ')"
if [ "${remaining}" = ". ./share ./share/applications ./share/applications/other.desktop " ]; then
  pass "only the pre-existing folders and file remain"
else
  fail "only the pre-existing folders and file remain: ${remaining}"
fi
refuses "uninstall twice reports nothing to remove" env HOME="${HOME_A}" sh "${INSTALL}" --uninstall

# --- a pinned version, upgrade in place ------------------------------------

HOME_B="$(new_home b)"
check "a pinned version installs" env HOME="${HOME_B}" sh "${INSTALL}" --version v9.9.9
check "installing again replaces the first install" env HOME="${HOME_B}" sh "${INSTALL}" --version 9.9.9
count="$(grep -c '^file .*/bin/renderd$' "${HOME_B}/.local/share/renderd/install-manifest")"
if [ "${count}" -eq 1 ]; then pass "the manifest has no duplicates after a reinstall"; else fail "the manifest has ${count} entries for renderd"; fi
check "uninstall after an upgrade works" env HOME="${HOME_B}" sh "${INSTALL}" --uninstall

# --- a custom prefix --------------------------------------------------------

PREFIX_DIR="${WORK}/custom prefix"
check "a prefix with a space installs" env HOME="${HOME_B}" sh "${INSTALL}" --prefix "${PREFIX_DIR}"
contains "the menu entry quotes a path with a space" \
  "$(cat "${PREFIX_DIR}/share/applications/dev.renderd.Renderd.desktop")" "Exec=\"${PREFIX_DIR}/bin/renderd\""
check "uninstall with the same prefix works" env HOME="${HOME_B}" sh "${INSTALL}" --prefix "${PREFIX_DIR}" --uninstall
check "the custom prefix has no files left" test -z "$(find "${PREFIX_DIR}" -type f)"

# --- bad downloads and bad machines ----------------------------------------

BAD_RELEASES="${WORK}/bad-releases"
cp -r "${RELEASES}" "${BAD_RELEASES}"
echo "tampered" >> "${BAD_RELEASES}/v9.9.9/renderd-stream-9.9.9-linux-${ARCH}.tar.gz"
HOME_C="$(new_home c)"
if out="$(RENDERD_DOWNLOAD_BASE="file://${BAD_RELEASES}" HOME="${HOME_C}" sh "${INSTALL}" 2>&1)"; then fail "a bad checksum is refused"; fi
contains "a bad checksum is named" "${out}" "checksum mismatch"
check "a bad checksum installs nothing" test ! -e "${HOME_C}/.local/bin"

# GitHub refuses API requests from a busy network. latest.json still answers.
printf '{\n  "version": "9.9.9",\n  "tag": "v9.9.9"\n}\n' > "${RELEASES}/manifest.json"
HOME_API="$(new_home api)"
out="$(RENDERD_API_URL="file://${WORK}/refused" RENDERD_LATEST_URL="file://${RELEASES}/manifest.json" HOME="${HOME_API}" sh "${INSTALL}" 2>&1)" || true
contains "a refused API falls back to latest.json" "${out}" "Installing Renderd 9.9.9"
check "the fallback installs" test -x "${HOME_API}/.local/bin/renderd-host"

if out="$(HOME="${HOME_C}" sh "${INSTALL}" --version v0.0.1 2>&1)"; then fail "a missing release is refused"; fi
contains "a missing release is named" "${out}" "could not download"

if out="$(RENDERD_UNAME_M=armv7l HOME="${HOME_C}" sh "${INSTALL}" 2>&1)"; then fail "an unsupported CPU is refused"; fi
contains "an unsupported CPU is named" "${out}" "unsupported CPU 'armv7l'"

refuses "an unknown option is refused" env HOME="${HOME_C}" sh "${INSTALL}" --nonsense
refuses "a relative prefix is refused" env HOME="${HOME_C}" sh "${INSTALL}" --prefix relative/dir

# --- missing libraries ------------------------------------------------------

os_release() {
  printf 'ID=%s\nID_LIKE="%s"\n' "$1" "$2" > "${WORK}/os-release-$1"
  echo "${WORK}/os-release-$1"
}

HOME_D="$(new_home d)"
export RENDERD_LDCONFIG_CMD="true"
out="$(RENDERD_OS_RELEASE="$(os_release ubuntu debian)" HOME="${HOME_D}" sh "${INSTALL}" 2>&1)"
contains "missing libraries get an apt command on Ubuntu" "${out}" "sudo apt install libasound2 libdrm2 libgtk-3-0 libpipewire-0.3-0 libva-drm2 libva2 libwebkit2gtk-4.1-0 libxkbcommon-x11-0"
check "the install still finishes without the libraries" test -x "${HOME_D}/.local/bin/renderd"
out="$(RENDERD_OS_RELEASE="$(os_release fedora '')" HOME="${HOME_D}" sh "${INSTALL}" 2>&1)"
contains "missing libraries get a dnf command on Fedora" "${out}" "sudo dnf install alsa-lib gtk3 libdrm libva libxkbcommon-x11 pipewire-libs webkit2gtk4.1"
out="$(RENDERD_OS_RELEASE="$(os_release arch '')" HOME="${HOME_D}" sh "${INSTALL}" 2>&1)"
contains "missing libraries get a pacman command on Arch" "${out}" "sudo pacman -S alsa-lib gtk3 libdrm libpipewire libva libxkbcommon-x11 webkit2gtk-4.1"
out="$(RENDERD_OS_RELEASE="$(os_release plan9 '')" HOME="${HOME_D}" sh "${INSTALL}" 2>&1)"
contains "an unknown distro gets all three commands" "${out}" "Arch:              sudo pacman -S"
check "cleanup for the library tests" env HOME="${HOME_D}" sh "${INSTALL}" --uninstall
unset RENDERD_LDCONFIG_CMD

# --- a real system install (CI only) ----------------------------------------

if [ "${RENDERD_TEST_SYSTEM:-0}" = "1" ]; then
  export RENDERD_LDCONFIG_CMD="true"
  HOME_E="$(new_home e)"
  check "a --system install runs" env HOME="${HOME_E}" sh "${INSTALL}" --system
  check "--system puts the app in /usr/local/bin" test -x /usr/local/bin/renderd
  check "--system writes the manifest under /usr/local" test -f /usr/local/share/renderd/install-manifest
  check "--system uninstall runs" env HOME="${HOME_E}" sh "${INSTALL}" --system --uninstall
  check "--system uninstall removes the app" test ! -e /usr/local/bin/renderd
fi

if [ "${failures}" -ne 0 ]; then
  echo "${failures} check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
