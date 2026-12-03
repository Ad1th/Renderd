//! Software decode of the known streams in `tests/fixtures` (see
//! `make_fixtures.sh` there for what they contain and how they were made).

#![cfg(target_os = "linux")]

use renderd_ffmpeg::{nv12, Codec, Decoder, Picture};

const H264: &[u8] = include_bytes!("fixtures/pattern_200x120.h264");
const H264_SMALL: &[u8] = include_bytes!("fixtures/pattern_136x72.h264");
const HEVC: &[u8] = include_bytes!("fixtures/pattern_264x152.h265");
const HEVC_MAIN10: &[u8] = include_bytes!("fixtures/pattern_264x152_main10.h265");

/// Background and block colours, as (Y, Cb, Cr).
const BACKGROUND: (u8, u8, u8) = (60, 90, 170);
const BLOCK: (u8, u8, u8) = (200, 170, 90);

/// Splits an Annex-B stream into access units at its delimiters.
fn access_units(stream: &[u8], codec: Codec) -> Vec<&[u8]> {
    let is_aud = |nal: u8| match codec {
        Codec::H264 => nal & 0x1F == 9,
        Codec::Hevc => (nal >> 1) & 0x3F == 35,
    };
    let mut starts = Vec::new();
    for i in 0..stream.len().saturating_sub(4) {
        if stream[i..i + 3] == [0, 0, 1] && is_aud(stream[i + 3]) {
            // Keep a four-byte start code's leading zero with its unit.
            starts.push(if i > 0 && stream[i - 1] == 0 {
                i - 1
            } else {
                i
            });
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| &stream[s..starts.get(n + 1).copied().unwrap_or(stream.len())])
        .collect()
}

/// The (Y, Cb, Cr) sample at `(x, y)` of a packed NV12 picture.
fn sample(picture: &Picture, x: usize, y: usize) -> (u8, u8, u8) {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let chroma = w * h + (y / 2) * nv12::chroma_row_len(w) + (x / 2) * 2;
    (
        picture.data[y * w + x],
        picture.data[chroma],
        picture.data[chroma + 1],
    )
}

fn assert_close(got: (u8, u8, u8), want: (u8, u8, u8), what: &str) {
    let near = |a: u8, b: u8| a.abs_diff(b) <= 6;
    assert!(
        near(got.0, want.0) && near(got.1, want.1) && near(got.2, want.2),
        "{what}: got {got:?}, want {want:?}"
    );
}

fn decode_all(stream: &[u8], codec: Codec) -> Vec<Picture> {
    let mut decoder = Decoder::new(codec).unwrap();
    let mut pictures = Vec::new();
    for (pts, unit) in (0_i64..).zip(access_units(stream, codec)) {
        let out = decoder.decode(unit, pts).unwrap();
        assert_eq!(out.len(), 1, "frame {pts} must come out without delay");
        pictures.extend(out);
    }
    pictures
}

fn check_pattern(pictures: &[Picture], width: u32, height: u32) {
    assert_eq!(pictures.len(), 6);
    for (i, picture) in pictures.iter().enumerate() {
        assert_eq!((picture.width, picture.height), (width, height));
        assert_eq!(picture.pts, i64::try_from(i).unwrap());
        assert_eq!(
            picture.data.len(),
            nv12::packed_len(width as usize, height as usize)
        );
        assert_close(sample(picture, 4, 4), BACKGROUND, "top-left background");
        let last = (width as usize - 4, height as usize - 4);
        assert_close(sample(picture, last.0, last.1), BACKGROUND, "bottom-right");
        let centre = (16 + 16 * i + 16, 40 + 16);
        assert_close(sample(picture, centre.0, centre.1), BLOCK, "moving block");
    }
}

#[test]
fn h264_decodes_with_cropping_and_strides_removed() {
    let units = access_units(H264, Codec::H264);
    assert_eq!(units.len(), 6);
    check_pattern(&decode_all(H264, Codec::H264), 200, 120);
}

#[test]
fn hevc_decodes_with_strides_removed() {
    assert_eq!(access_units(HEVC, Codec::Hevc).len(), 6);
    check_pattern(&decode_all(HEVC, Codec::Hevc), 264, 152);
}

/// A 10-bit stream decodes to a layout the renderer cannot read, so it is
/// converted down to 8-bit NV12 with the same picture.
#[test]
fn hevc_main10_is_converted_to_eight_bit_nv12() {
    check_pattern(&decode_all(HEVC_MAIN10, Codec::Hevc), 264, 152);
}

/// Asking for hardware decode must still decode correctly when there is no
/// usable VA-API device (as in CI), and report where the pictures came from.
#[test]
fn hardware_requested_decodes_the_same_picture() {
    for (stream, codec, size) in [
        (H264, Codec::H264, (200, 120)),
        (HEVC, Codec::Hevc, (264, 152)),
    ] {
        let mut decoder = Decoder::with_hardware(codec).unwrap();
        let mut pictures = Vec::new();
        for (pts, unit) in (0_i64..).zip(access_units(stream, codec)) {
            pictures.extend(decoder.decode(unit, pts).unwrap());
        }
        check_pattern(&pictures, size.0, size.1);
        assert!(pictures.iter().all(|p| p.hardware == decoder.is_hardware()));
    }
}

#[test]
fn software_pictures_say_so() {
    let pictures = decode_all(H264, Codec::H264);
    assert!(pictures.iter().all(|p| !p.hardware));
}

/// The host changes resolution by sending a keyframe with new parameter
/// sets; the same decoder must follow it.
#[test]
fn a_keyframe_with_new_parameter_sets_changes_the_size() {
    let big = access_units(H264, Codec::H264);
    let small = access_units(H264_SMALL, Codec::H264);
    let mut decoder = Decoder::new(Codec::H264).unwrap();
    let mut sizes = Vec::new();
    for (pts, unit) in (0_i64..).zip([big[0], big[1], small[0], small[1]]) {
        for picture in decoder.decode(unit, pts).unwrap() {
            sizes.push((picture.width, picture.height));
        }
    }
    assert_eq!(sizes, [(200, 120), (200, 120), (136, 72), (136, 72)]);
}

#[test]
fn empty_packets_are_ignored() {
    let mut decoder = Decoder::new(Codec::H264).unwrap();
    assert_eq!(decoder.decode(&[], 0).unwrap(), []);
}

#[test]
fn a_flushed_decoder_restarts_at_a_keyframe() {
    let units = access_units(H264, Codec::H264);
    let mut decoder = Decoder::new(Codec::H264).unwrap();
    assert_eq!(decoder.decode(units[0], 0).unwrap().len(), 1);
    decoder.flush();
    assert_eq!(decoder.decode(units[0], 1).unwrap().len(), 1);
    assert_eq!(decoder.decode(units[1], 2).unwrap().len(), 1);
}
