#!/usr/bin/env bash
# build.sh: builds the minimal static FFmpeg that Renderd's Linux release
# binaries link, and installs it into <prefix> with pkg-config files.
#
# Usage: tools/ffmpeg-linux/build.sh <prefix>
#
# Then build against it:
#   FFMPEG_DIR=<prefix> cargo build --release -p renderd-viewer --features static-ffmpeg
#   FFMPEG_DIR=<prefix> cargo build --release -p renderd-host --features static-ffmpeg
#
# The build is LGPL only, with nothing GPL or nonfree in it. It holds the
# H.264 and HEVC decoders with VA-API acceleration, the VA-API and NVENC
# encoders for both codecs, OpenH264 (BSD) for software H.264 encoding, and
# swscale. VA-API is reached through DRM render nodes only, never X11.
# NVENC needs no NVIDIA software to build: FFmpeg loads the driver at run
# time through nv-codec-headers.
#
# The binaries then need only glibc, libva, libva-drm and libdrm (plus what
# winit and wgpu load at run time).
#
# Build dependencies on Ubuntu or Debian:
#   apt-get install -y build-essential curl xz-utils nasm pkg-config clang \
#       libva-dev libdrm-dev
#
# Sources are pinned by version and SHA-256. FFMPEG_URL, OPENH264_URL and
# NV_CODEC_HEADERS_URL override where each comes from (a mirror, say); the
# checksum must match either way. JOBS sets the build parallelism.
set -euo pipefail

FFMPEG_VERSION=7.1.1
FFMPEG_SHA256=733984395e0dbbe5c046abda2dc49a5544e7e0e1e2366bba849222ae9e3a03b1
FFMPEG_URL="${FFMPEG_URL:-https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz}"

# Sources other than FFmpeg itself come from Ubuntu's archive, which keeps
# the upstream source of every package it ships and lists its checksum in
# the archive's signed indexes.
NV_CODEC_HEADERS_VERSION=12.1.14.0
NV_CODEC_HEADERS_SHA256=0ca1a0c85b149646fa6ce4d600584507fdccf5a23d58e668d8701e89cee0c3fb
NV_CODEC_HEADERS_URL="${NV_CODEC_HEADERS_URL:-https://archive.ubuntu.com/ubuntu/pool/universe/n/nv-codec-headers/nv-codec-headers_${NV_CODEC_HEADERS_VERSION}.orig.tar.xz}"

# Ubuntu's "+dfsg" tarball is upstream's source without its prebuilt test
# binaries, which this build does not use.
OPENH264_VERSION=2.6.0
OPENH264_SHA256=52fc65775e03abe70f3f453c3c57fa7b31c71fe240de84da53d75f2ddc7dd519
OPENH264_URL="${OPENH264_URL:-https://archive.ubuntu.com/ubuntu/pool/universe/o/openh264/openh264_${OPENH264_VERSION}+dfsg.orig.tar.xz}"

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <prefix>" >&2
  exit 2
fi
PREFIX="$(realpath -m "$1")"
JOBS="${JOBS:-$(nproc)}"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT
mkdir -p "${PREFIX}"
export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig"

# fetch <name> <url> <sha256>: downloads, verifies and unpacks a source
# tarball into ${WORK}/<name>.
fetch() {
  local name="$1" url="$2" sha256="$3"
  local archive="${WORK}/${name}.tar"
  echo "==> Downloading ${name} from ${url}"
  curl -fsSL --retry 3 -o "${archive}" "${url}"
  echo "${sha256}  ${archive}" | sha256sum --check --quiet
  mkdir "${WORK}/${name}"
  tar -xf "${archive}" -C "${WORK}/${name}" --strip-components=1
}

# The NVENC API headers. FFmpeg's NVENC encoders are built against these
# and load libnvidia-encode with dlopen when they open.
install_nv_codec_headers() {
  fetch nv-codec-headers "${NV_CODEC_HEADERS_URL}" "${NV_CODEC_HEADERS_SHA256}"
  echo "==> Installing nv-codec-headers ${NV_CODEC_HEADERS_VERSION}"
  make -C "${WORK}/nv-codec-headers" PREFIX="${PREFIX}" install
}

# OpenH264, Cisco's BSD-licensed H.264 encoder, as a static library with a
# pkg-config file that lists the C++ runtime it needs. Built from source,
# it is not covered by Cisco's patent licence for its own binaries.
build_openh264() {
  fetch openh264 "${OPENH264_URL}" "${OPENH264_SHA256}"
  echo "==> Building OpenH264 ${OPENH264_VERSION}"
  make -C "${WORK}/openh264" -j"${JOBS}" OS=linux PREFIX="${PREFIX}" install-static
}

# FFmpeg itself: libavcodec, libswscale and libavutil with only the parts
# Renderd uses, static and position independent. Without --enable-gpl and
# --enable-nonfree nothing under those licences can be enabled.
build_ffmpeg() {
  fetch ffmpeg "${FFMPEG_URL}" "${FFMPEG_SHA256}"
  echo "==> Configuring FFmpeg ${FFMPEG_VERSION}"
  local src="${WORK}/ffmpeg"
  (
    cd "${src}"
    ./configure \
      --prefix="${PREFIX}" \
      --pkg-config-flags=--static \
      --enable-static --disable-shared --enable-pic \
      --disable-autodetect --disable-everything \
      --disable-programs --disable-doc --disable-debug --disable-network \
      --disable-avdevice --disable-avformat --disable-avfilter --disable-swresample \
      --enable-vaapi --enable-libdrm \
      --enable-ffnvcodec --enable-nvenc \
      --enable-libopenh264 \
      --enable-decoder=h264,hevc \
      --enable-hwaccel=h264_vaapi,hevc_vaapi \
      --enable-encoder=h264_vaapi,hevc_vaapi,h264_nvenc,hevc_nvenc,libopenh264
  )
  # Fail here, not at run time, if the licence or a hardware path is not
  # what this build promises. VA-API is enabled only if libva was found,
  # and VA-API through DRM only if libva-drm was.
  local check
  for check in \
      '#define FFMPEG_LICENSE "LGPL version 2.1 or later"' \
      '#define CONFIG_GPL 0' \
      '#define CONFIG_NONFREE 0' \
      '#define HAVE_VAAPI_DRM 1' \
      '#define CONFIG_H264_VAAPI_ENCODER 1' \
      '#define CONFIG_HEVC_NVENC_ENCODER 1' \
      '#define CONFIG_LIBOPENH264_ENCODER 1' \
      '#define CONFIG_HEVC_VAAPI_HWACCEL 1'; do
    if ! grep -qF "${check}" "${src}/config.h" "${src}/config_components.h"; then
      echo "FFmpeg configure did not give: ${check}" >&2
      exit 1
    fi
  done
  echo "==> Building FFmpeg ${FFMPEG_VERSION}"
  make -C "${src}" -j"${JOBS}"
  make -C "${src}" install
}

main() {
  install_nv_codec_headers
  build_openh264
  build_ffmpeg
  echo "==> Done: ${PREFIX}"
}

main
