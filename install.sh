#!/bin/sh
# Renderd installer for Linux and macOS.
#
#   curl -fsSL https://renderd.adith.xyz/install.sh | sh
#   curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --version v1.1.0
#   curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --system
#   sh install.sh --uninstall
#
# It downloads the release archive for this machine, checks it against the
# published SHA256SUMS.txt, and copies the files into place. Nothing outside
# the install prefix is touched, and every file it writes is listed in a
# manifest so --uninstall removes exactly those and nothing else.
#
# On a Mac it installs Renderd.app into /Applications (or ~/Applications when
# /Applications is not writable). An app fetched this way is not marked as
# downloaded, so macOS opens it without the "unidentified developer" block.
#
# Options:
#   --version TAG   install a specific release (v1.1.0 or 1.1.0), default latest
#   --system        install under /usr/local instead of ~/.local (uses sudo)
#   --prefix DIR    install under DIR instead
#   --uninstall     remove what an earlier run installed
#   -h, --help      show this text
#
# For tests and mirrors these environment variables are read:
#   RENDERD_REPO           GitHub repository, default Ad1th/Renderd
#   RENDERD_API_URL        URL that answers like the "latest release" API
#   RENDERD_LATEST_URL     release manifest to read when the API refuses
#   RENDERD_DOWNLOAD_BASE  folder that holds one sub-folder per release tag
#   RENDERD_UNAME_M        machine name to use instead of `uname -m`
#   RENDERD_LDCONFIG_CMD   command that lists libraries, default `ldconfig -p`
#   RENDERD_OS_RELEASE     file to read the distribution from
#   RENDERD_APP_DIR        macOS: folder to put Renderd.app in

set -eu

REPO="${RENDERD_REPO:-Ad1th/Renderd}"
API_URL="${RENDERD_API_URL:-https://api.github.com/repos/${REPO}/releases/latest}"
LATEST_URL="${RENDERD_LATEST_URL:-https://github.com/${REPO}/releases/latest/download/latest.json}"
DOWNLOAD_BASE="${RENDERD_DOWNLOAD_BASE:-https://github.com/${REPO}/releases/download}"

say() { printf '%s\n' "$*"; }
die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat << 'EOF2'
Renderd installer for Linux and macOS.

  curl -fsSL https://renderd.adith.xyz/install.sh | sh
  curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --version v1.1.0
  curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --system
  sh install.sh --uninstall

Options:
  --version TAG   install a specific release (v1.1.0 or 1.1.0), default latest
  --system        install under /usr/local instead of ~/.local (uses sudo)
  --prefix DIR    install under DIR instead
  --uninstall     remove what an earlier run installed
  -h, --help      show this text
EOF2
}

# --- arguments --------------------------------------------------------------

WANT_VERSION=""
SYSTEM=0
PREFIX=""
UNINSTALL=0
MANIFEST=""
SUDO=""
TMP=""

run() {
  if [ -n "$SUDO" ]; then
    sudo "$@"
  else
    "$@"
  fi
}

setup() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --version)
        [ $# -ge 2 ] || die "--version needs a value such as v1.1.0"
        WANT_VERSION="$2"
        shift 2
        ;;
      --system)
        SYSTEM=1
        shift
        ;;
      --prefix)
        [ $# -ge 2 ] || die "--prefix needs a folder"
        PREFIX="$2"
        shift 2
        ;;
      --uninstall)
        UNINSTALL=1
        shift
        ;;
      -h | --help)
        usage
        exit 0
        ;;
      *)
        die "unknown option: $1 (try --help)"
        ;;
    esac
  done

  if [ -z "$PREFIX" ]; then
    if [ "$SYSTEM" -eq 1 ]; then
      PREFIX=/usr/local
    else
      [ -n "${HOME:-}" ] || die "HOME is not set, so there is no place to install to. Use --prefix."
      PREFIX="$HOME/.local"
    fi
  fi
  case "$PREFIX" in
    /*) ;;
    *) die "the prefix must be an absolute path, got: $PREFIX" ;;
  esac
  PREFIX="${PREFIX%/}"

  MANIFEST="$PREFIX/share/renderd/install-manifest"

  # Writing under /usr/local needs root. Everything that writes goes through
  # `run`, so a user install never touches sudo.
  SUDO=""
  if [ "$SYSTEM" -eq 1 ] || { [ ! -w "$PREFIX" ] && [ -d "$PREFIX" ]; }; then
    if [ "$(id -u)" -ne 0 ]; then
      command -v sudo > /dev/null 2>&1 || die "$PREFIX needs root and sudo is not installed. Run as root or use the default user install."
      SUDO="sudo"
    fi
  fi

  TMP="$(mktemp -d)"
  trap 'rm -rf "$TMP"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
}

# --- uninstall --------------------------------------------------------------

uninstall() {
  [ -f "$MANIFEST" ] || die "nothing to uninstall: $MANIFEST does not exist. Pass the same --system or --prefix you installed with."

  # The manifest lists itself, so work from a copy.
  cp "$MANIFEST" "$TMP/uninstall-list"

  count=0
  while IFS= read -r line; do
    case "$line" in
      "file "*)
        path="${line#file }"
        case "$path" in
          "$PREFIX"/*) ;;
          *) die "the manifest names $path, which is outside $PREFIX. Not removing anything." ;;
        esac
        if [ -e "$path" ] || [ -L "$path" ]; then
          run rm -f "$path"
          count=$((count + 1))
        fi
        ;;
    esac
  done < "$TMP/uninstall-list"

  # Folders we created, deepest first. rmdir leaves a folder alone if anything
  # else has since been put in it.
  grep '^dir ' "$TMP/uninstall-list" | sort -r | while IFS= read -r line; do
    path="${line#dir }"
    case "$path" in
      "$PREFIX"/*) run rmdir "$path" 2> /dev/null || true ;;
    esac
  done

  refresh_caches
  say "Removed $count files from $PREFIX."
}

# --- download ---------------------------------------------------------------

fetch() {
  # fetch URL DEST
  if command -v curl > /dev/null 2>&1; then
    curl -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget > /dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    die "curl or wget is needed to download Renderd"
  fi
}

sha256_of() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  elif command -v shasum > /dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d ' ' -f 1
  else
    die "sha256sum is needed to check the download"
  fi
}

machine_arch() {
  machine="${RENDERD_UNAME_M:-$(uname -m)}"
  case "$machine" in
    x86_64 | amd64) echo x86_64 ;;
    aarch64 | arm64) echo aarch64 ;;
    *) die "unsupported CPU '$machine'. Renderd has Linux builds for x86_64 and aarch64 only." ;;
  esac
}

latest_tag() {
  # GitHub answers 60 API requests an hour for each network, so on a shared
  # one the API can refuse. The release's own latest.json has no such limit.
  fetch "$API_URL" "$TMP/latest.json" 2> /dev/null ||
    fetch "$LATEST_URL" "$TMP/latest.json" ||
    die "could not ask GitHub for the latest release. Try again later, or pass --version vX.Y.Z."
  tag="$(sed -n 's/.*"tag\(_name\)\{0,1\}"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\2/p' "$TMP/latest.json" | head -n 1)"
  [ -n "$tag" ] || die "the release answer had no tag name. Try --version vX.Y.Z."
  echo "$tag"
}

# --- libraries --------------------------------------------------------------

# Whether the system knows a shared library by this file name.
have_lib() {
  lib="$1"
  ldconfig_cmd="${RENDERD_LDCONFIG_CMD:-}"
  if [ -z "$ldconfig_cmd" ]; then
    if command -v ldconfig > /dev/null 2>&1; then
      ldconfig_cmd="ldconfig -p"
    elif [ -x /sbin/ldconfig ]; then
      ldconfig_cmd="/sbin/ldconfig -p"
    fi
  fi
  if [ -n "$ldconfig_cmd" ]; then
    # shellcheck disable=SC2086
    $ldconfig_cmd 2> /dev/null | grep -q "$lib"
    return $?
  fi
  for dir in /usr/lib /usr/lib64 /lib /lib64 /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu; do
    [ -e "$dir/$lib" ] && return 0
  done
  return 1
}

distro_family() {
  file="${RENDERD_OS_RELEASE:-/etc/os-release}"
  [ -r "$file" ] || { echo unknown; return; }
  ids="$(sed -n 's/^ID=//p;s/^ID_LIKE=//p' "$file" | tr -d '"' | tr '\n' ' ')"
  case " $ids " in
    *" debian "* | *" ubuntu "*) echo apt ;;
    *" fedora "* | *" rhel "* | *" centos "*) echo dnf ;;
    *" arch "*) echo pacman ;;
    *) echo unknown ;;
  esac
}

# Tells the user which libraries are missing. It never installs anything.
check_libraries() {
  need_apt=""
  need_dnf=""
  need_pacman=""
  missing=0

  # soname, apt package, dnf package, pacman package
  while IFS='|' read -r soname apt dnf pacman; do
    [ -n "$soname" ] || continue
    if ! have_lib "$soname"; then
      missing=1
      need_apt="$need_apt $apt"
      need_dnf="$need_dnf $dnf"
      need_pacman="$need_pacman $pacman"
    fi
  done << 'EOF'
libva.so.2|libva2|libva|libva
libva-drm.so.2|libva-drm2|libva|libva
libdrm.so.2|libdrm2|libdrm|libdrm
libpipewire-0.3.so.0|libpipewire-0.3-0|pipewire-libs|libpipewire
libasound.so.2|libasound2|alsa-lib|alsa-lib
libxkbcommon-x11.so.0|libxkbcommon-x11-0|libxkbcommon-x11|libxkbcommon-x11
libgtk-3.so.0|libgtk-3-0|gtk3|gtk3
libwebkit2gtk-4.1.so.0|libwebkit2gtk-4.1-0|webkit2gtk4.1|webkit2gtk-4.1
EOF

  [ "$missing" -eq 1 ] || return 0

  say ""
  say "Some libraries Renderd uses were not found on this system."
  say "Install them with your package manager (this script does not do it):"
  say ""
  case "$(distro_family)" in
    apt) say "  sudo apt install$(unique_words "$need_apt")" ;;
    dnf) say "  sudo dnf install$(unique_words "$need_dnf")" ;;
    pacman) say "  sudo pacman -S$(unique_words "$need_pacman")" ;;
    *)
      say "  Debian and Ubuntu: sudo apt install$(unique_words "$need_apt")"
      say "  Fedora:            sudo dnf install$(unique_words "$need_dnf")"
      say "  Arch:              sudo pacman -S$(unique_words "$need_pacman")"
      ;;
  esac
  say ""
  say "libva and libdrm are used for video decoding and encoding, PipeWire for"
  say "capturing the screen and its sound when sharing, ALSA for playing sound in the"
  say "viewer, and libxkbcommon-x11 for the viewer window on X11. GTK and WebKit"
  say "are only needed by the desktop app (renderd), not by renderd-host or"
  say "renderd-viewer."
}

unique_words() {
  for word in $1; do
    echo "$word"
  done | sort -u | while IFS= read -r word; do printf ' %s' "$word"; done
}

refresh_caches() {
  # Only refresh a cache that is already there, so this never leaves a new
  # file behind that uninstall does not know about.
  if command -v update-desktop-database > /dev/null 2>&1 && [ -f "$PREFIX/share/applications/mimeinfo.cache" ]; then
    run update-desktop-database "$PREFIX/share/applications" > /dev/null 2>&1 || true
  fi
  if command -v gtk-update-icon-cache > /dev/null 2>&1 && [ -d "$PREFIX/share/icons/hicolor" ] \
    && [ -f "$PREFIX/share/icons/hicolor/index.theme" ]; then
    run gtk-update-icon-cache -q -f -t "$PREFIX/share/icons/hicolor" > /dev/null 2>&1 || true
  fi
}

# --- install ----------------------------------------------------------------

# Creates DIR and any missing parents, noting each new folder in the manifest.
make_dir() {
  dir="$1"
  todo=""
  while [ ! -d "$dir" ]; do
    todo="$dir
$todo"
    dir="$(dirname "$dir")"
  done
  [ -n "$todo" ] || return 0
  printf '%s' "$todo" | while IFS= read -r new; do
    run mkdir -m 755 "$new"
    echo "dir $new" >> "$TMP/manifest"
  done
}

# Copies one file into place and notes it in the manifest.
put_file() {
  # put_file SOURCE DEST MODE
  make_dir "$(dirname "$2")"
  run install -m "$3" "$1" "$2"
  echo "file $2" >> "$TMP/manifest"
}

install_release() {
  arch="$(machine_arch)"

  if [ -n "$WANT_VERSION" ]; then
    tag="v${WANT_VERSION#v}"
  else
    say "Looking up the latest release..."
    tag="$(latest_tag)"
  fi
  version="${tag#v}"
  asset="renderd-stream-${version}-linux-${arch}.tar.gz"

  say "Installing Renderd $version for $arch into $PREFIX"
  fetch "$DOWNLOAD_BASE/$tag/$asset" "$TMP/$asset" || die "could not download $DOWNLOAD_BASE/$tag/$asset. Check that release $tag has a Linux build for $arch."
  fetch "$DOWNLOAD_BASE/$tag/SHA256SUMS.txt" "$TMP/SHA256SUMS.txt" || die "could not download SHA256SUMS.txt for $tag"

  expected="$(grep "  $asset\$" "$TMP/SHA256SUMS.txt" | head -n 1 | cut -d ' ' -f 1)"
  [ -n "$expected" ] || die "SHA256SUMS.txt has no entry for $asset"
  actual="$(sha256_of "$TMP/$asset")"
  if [ "$expected" != "$actual" ]; then
    die "checksum mismatch for $asset (expected $expected, got $actual). Nothing was installed."
  fi
  say "Checksum OK."

  mkdir "$TMP/extract"
  tar -xzf "$TMP/$asset" -C "$TMP/extract"
  top=""
  for entry in "$TMP"/extract/*; do
    [ -d "$entry" ] || continue
    [ -z "$top" ] || die "the archive has more than one top folder"
    top="$entry"
  done
  [ -n "$top" ] || die "the archive is empty"
  [ -f "$top/bin/renderd" ] || die "the archive has no bin/renderd, so it is not a Renderd release"

  # An earlier install is replaced, so no stale files stay behind.
  if [ -f "$MANIFEST" ]; then
    say "Replacing the existing install."
    uninstall > /dev/null
  fi

  : > "$TMP/manifest"
  echo "# Renderd install manifest, read by install.sh --uninstall" > "$TMP/manifest.head"
  {
    echo "version $version"
    echo "prefix $PREFIX"
  } >> "$TMP/manifest.head"

  (cd "$top" && find bin share -type f | sort) > "$TMP/files"
  while IFS= read -r rel; do
    case "$rel" in
      bin/*)
        put_file "$top/$rel" "$PREFIX/$rel" 755
        ;;
      share/applications/*.desktop)
        # Launchers do not always have ~/.local/bin on their PATH, so point the
        # menu entry at the installed app by its full path.
        exec_path="$PREFIX/bin/renderd"
        case "$exec_path" in *" "*) exec_path="\"$exec_path\"" ;; esac
        sed "s|^Exec=.*|Exec=$exec_path|" "$top/$rel" > "$TMP/desktop"
        put_file "$TMP/desktop" "$PREFIX/$rel" 644
        ;;
      *)
        put_file "$top/$rel" "$PREFIX/$rel" 644
        ;;
    esac
  done < "$TMP/files"

  for doc in README.md LICENSE; do
    if [ -f "$top/$doc" ]; then
      put_file "$top/$doc" "$PREFIX/share/doc/renderd/$doc" 644
    fi
  done

  # The manifest is written last, and lists itself so it is removed too.
  make_dir "$(dirname "$MANIFEST")"
  echo "file $MANIFEST" >> "$TMP/manifest"
  cat "$TMP/manifest.head" "$TMP/manifest" > "$TMP/manifest.final"
  run install -m 644 "$TMP/manifest.final" "$MANIFEST"

  refresh_caches

  say ""
  say "Renderd $version is installed."
  say "  Desktop app:  $PREFIX/bin/renderd"
  say "  Host:         $PREFIX/bin/renderd-host"
  say "  Viewer:       $PREFIX/bin/renderd-viewer"
  hint="sh install.sh --uninstall"
  if [ "$SYSTEM" -eq 1 ]; then
    hint="$hint --system"
  elif [ "$PREFIX" != "${HOME:-}/.local" ]; then
    hint="$hint --prefix $PREFIX"
  fi
  say "To remove it later: $hint"

  case ":${PATH:-}:" in
    *":$PREFIX/bin:"*) ;;
    *)
      say ""
      say "$PREFIX/bin is not on your PATH. Add this line to ~/.profile (or your shell's"
      say "startup file) and open a new terminal:"
      say ""
      say "  export PATH=\"$PREFIX/bin:\$PATH\""
      ;;
  esac

  check_libraries
}

# --- macOS -------------------------------------------------------------------

mac_app_dir() {
  if [ -n "${RENDERD_APP_DIR:-}" ]; then
    echo "$RENDERD_APP_DIR"
  elif [ -w /Applications ]; then
    echo /Applications
  else
    echo "$HOME/Applications"
  fi
}

install_mac() {
  machine="${RENDERD_UNAME_M:-$(uname -m)}"
  [ "$machine" = "arm64" ] || [ "$machine" = "aarch64" ] || die "Renderd for Mac needs Apple silicon (M1 or newer). This Mac is $machine."

  if [ -n "$WANT_VERSION" ]; then
    tag="v${WANT_VERSION#v}"
  else
    say "Looking up the latest release..."
    tag="$(latest_tag)"
  fi
  version="${tag#v}"
  asset="renderd-macos-v${version}-aarch64.zip"
  app_dir="$(mac_app_dir)"

  say "Installing Renderd $version into $app_dir"
  fetch "$DOWNLOAD_BASE/$tag/$asset" "$TMP/$asset" || die "could not download $DOWNLOAD_BASE/$tag/$asset. Releases before v1.3.0 have no Mac app."
  fetch "$DOWNLOAD_BASE/$tag/SHA256SUMS.txt" "$TMP/SHA256SUMS.txt" || die "could not download SHA256SUMS.txt for $tag"
  expected="$(grep "  $asset\$" "$TMP/SHA256SUMS.txt" | head -n 1 | cut -d ' ' -f 1)"
  [ -n "$expected" ] || die "SHA256SUMS.txt has no entry for $asset"
  actual="$(sha256_of "$TMP/$asset")"
  [ "$expected" = "$actual" ] || die "checksum mismatch for $asset (expected $expected, got $actual). Nothing was installed."
  say "Checksum OK."

  mkdir "$TMP/extract"
  ditto -x -k "$TMP/$asset" "$TMP/extract" || die "could not unpack $asset"
  [ -x "$TMP/extract/Renderd.app/Contents/MacOS/renderd" ] || die "the archive has no Renderd.app, so it is not a Renderd release"
  codesign --verify --deep --strict "$TMP/extract/Renderd.app" 2> /dev/null || die "the app's signature is broken. Nothing was installed."
  # A file fetched by curl is not quarantined, but a proxy or tool may add the
  # flag; without it macOS opens the app without the Gatekeeper block.
  xattr -dr com.apple.quarantine "$TMP/extract/Renderd.app" 2> /dev/null || true

  mkdir -p "$app_dir"
  if [ -e "$app_dir/Renderd.app" ]; then
    say "Replacing the existing Renderd.app."
    rm -rf "$app_dir/Renderd.app"
  fi
  ditto "$TMP/extract/Renderd.app" "$app_dir/Renderd.app"

  say ""
  say "Renderd $version is installed in $app_dir/Renderd.app"
  say "Open it with:  open \"$app_dir/Renderd.app\""
  say "The app updates itself from now on."
}

uninstall_mac() {
  app_dir="$(mac_app_dir)"
  if [ -e "$app_dir/Renderd.app" ]; then
    rm -rf "$app_dir/Renderd.app"
    say "Removed $app_dir/Renderd.app"
  else
    say "Renderd.app is not in $app_dir. Nothing to remove."
  fi
}

main() {
  setup "$@"
  case "$(uname -s)" in
    Linux)
      if [ "$UNINSTALL" -eq 1 ]; then
        uninstall
      else
        install_release
      fi
      ;;
    Darwin)
      if [ "$UNINSTALL" -eq 1 ]; then
        uninstall_mac
      else
        install_mac
      fi
      ;;
    *)
      die "this installer is for Linux and macOS. See https://github.com/$REPO/releases for Windows."
      ;;
  esac
}

# Everything is defined above and only runs here, so a download that is cut
# short does nothing.
main "$@"
