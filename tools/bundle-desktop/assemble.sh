#!/usr/bin/env bash
# assemble.sh - Builds Renderd.app: the desktop app with the host and viewer inside.
#
#   tools/bundle-desktop/assemble.sh            # release build
#   PROFILE=debug tools/bundle-desktop/assemble.sh
#
# The app looks for renderd-host and renderd-viewer beside its own executable,
# so all three go into Contents/MacOS.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

PROFILE="${PROFILE:-release}"
TARGET="${TARGET:-}"

if [ -n "${TARGET}" ]; then
  BIN_DIR="${WORKSPACE_ROOT}/target/${TARGET}/${PROFILE}"
else
  BIN_DIR="${WORKSPACE_ROOT}/target/${PROFILE}"
fi

BUNDLE_DIR="${WORKSPACE_ROOT}/target/bundle/Renderd.app"
MACOS_DIR="${BUNDLE_DIR}/Contents/MacOS"
RESOURCES_DIR="${BUNDLE_DIR}/Contents/Resources"
CRATE_DIR="${WORKSPACE_ROOT}/crates/renderd-desktop"

echo "==> Assembling Renderd.app"
echo "    Binaries:    ${BIN_DIR}"
echo "    Destination: ${BUNDLE_DIR}"

for binary in renderd renderd-host renderd-viewer; do
  if [ ! -f "${BIN_DIR}/${binary}" ]; then
    echo "Error: ${BIN_DIR}/${binary} not found." >&2
    echo "Build it first: cargo build --${PROFILE} -p renderd-desktop -p renderd-host -p renderd-viewer" >&2
    exit 1
  fi
done

rm -rf "${BUNDLE_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

for binary in renderd renderd-host renderd-viewer; do
  cp "${BIN_DIR}/${binary}" "${MACOS_DIR}/${binary}"
  chmod +x "${MACOS_DIR}/${binary}"
done

cp "${CRATE_DIR}/Info.plist" "${BUNDLE_DIR}/Contents/Info.plist"

# Finder, macOS and the in-app updater read the version from Info.plist, so
# it follows the workspace version (or VERSION when set by a release).
if [ -z "${VERSION:-}" ]; then
  VERSION="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "${WORKSPACE_ROOT}/Cargo.toml" | head -n 1)"
fi
if [ -n "${VERSION}" ] && [ -x /usr/libexec/PlistBuddy ]; then
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${BUNDLE_DIR}/Contents/Info.plist"
  /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${BUNDLE_DIR}/Contents/Info.plist"
fi
cp "${CRATE_DIR}/icons/icon.icns" "${RESOURCES_DIR}/icon.icns"

# An ad-hoc signature is enough to run locally. It changes with every build,
# though, and macOS ties Screen Recording and Accessibility to it, so each new
# build has to be allowed again. Releases set SIGN_IDENTITY to Renderd's
# free self-signed certificate (tools/bundle-desktop/make-signing-cert.sh),
# which keeps the same identity across updates.
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign "${SIGN_IDENTITY}" "${BUNDLE_DIR}"
  echo "==> Signed with identity '${SIGN_IDENTITY}'"
fi

echo "==> Renderd.app assembled at ${BUNDLE_DIR}"
