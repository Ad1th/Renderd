#!/usr/bin/env bash
# Regenerates the decode test fixtures in this directory.
#
# Each fixture is a short Annex-B elementary stream of a known picture: a
# flat background (Y 60, Cb 90, Cr 170) with a 32x32 block (Y 200, Cb 170,
# Cr 90) that moves 16 pixels right every frame, starting at (16, 40). The
# decode tests check those values, so Cb and Cr are deliberately different
# to catch swapped chroma. One IDR then P-frames only, no B-frames, with an
# access unit delimiter before every frame so the tests can split frames.
#
# The sizes are not multiples of 16 (H.264) or of FFmpeg's row alignment,
# so decoding them exercises cropping and stride removal.
#
# Needs an ffmpeg CLI with libx264 and libx265 (Ubuntu's does) and python3.
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

pattern() {
    python3 -I - "$1" "$2" "$3" > "$work/$4.yuv" <<'EOF'
import sys
w, h, frames = (int(a) for a in sys.argv[1:4])
out = sys.stdout.buffer
for i in range(frames):
    bx, by, size = 16 + 16 * i, 40, 32
    y = bytearray([60]) * (w * h)
    for row in range(by, by + size):
        y[row * w + bx:row * w + bx + size] = bytes([200]) * size
    cw, ch = (w + 1) // 2, (h + 1) // 2
    cb, cr = bytearray([90]) * (cw * ch), bytearray([170]) * (cw * ch)
    for row in range(by // 2, (by + size) // 2):
        cb[row * cw + bx // 2:row * cw + (bx + size) // 2] = bytes([170]) * (size // 2)
        cr[row * cw + bx // 2:row * cw + (bx + size) // 2] = bytes([90]) * (size // 2)
    out.write(y + cb + cr)
EOF
}

pattern 200 120 6 h264
ffmpeg -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuv420p -s 200x120 -r 60 \
    -i "$work/h264.yuv" -c:v libx264 -preset medium -tune zerolatency -qp 12 -bf 0 -g 250 \
    -x264-params repeat-headers=1 -bsf:v h264_metadata=aud=insert,filter_units=remove_types=6 \
    -f h264 pattern_200x120.h264

# A second, smaller H.264 stream, for following a resolution change.
pattern 136 72 2 small
ffmpeg -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuv420p -s 136x72 -r 60 \
    -i "$work/small.yuv" -c:v libx264 -preset medium -tune zerolatency -qp 12 -bf 0 -g 250 \
    -x264-params repeat-headers=1 -bsf:v h264_metadata=aud=insert,filter_units=remove_types=6 \
    -f h264 pattern_136x72.h264

pattern 264 152 6 hevc
ffmpeg -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuv420p -s 264x152 -r 60 \
    -i "$work/hevc.yuv" -c:v libx265 -preset medium -tune zerolatency \
    -x265-params log-level=error:info=0:bframes=0:keyint=250:qp=12:repeat-headers=1:aud=1 \
    -f hevc pattern_264x152.h265

# The same picture in HEVC Main 10, which decodes to a 10-bit layout the
# decoder has to convert rather than copy.
ffmpeg -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuv420p -s 264x152 -r 60 \
    -i "$work/hevc.yuv" -pix_fmt yuv420p10le -c:v libx265 -preset medium -tune zerolatency \
    -x265-params log-level=error:info=0:bframes=0:keyint=250:qp=12:repeat-headers=1:aud=1 \
    -f hevc pattern_264x152_main10.h265

ls -l pattern_*
