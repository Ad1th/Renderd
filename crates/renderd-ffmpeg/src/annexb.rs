//! Reading Annex-B byte streams: NAL units separated by start codes.
//!
//! Every frame on the wire is one access unit in Annex-B form. The decoder
//! side needs to know whether a packet carries parameter sets (so it can tell
//! a resolution change from an ordinary keyframe) and the encoder side needs
//! to make sure every keyframe does.

use crate::Codec;

/// The NAL units in `data`, start codes removed.
#[must_use]
pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &(_, begin))| {
            let mut end = starts.get(n + 1).map_or(data.len(), |&(next, _)| next);
            // A four-byte start code leaves its leading zero on the previous unit.
            while end > begin && data[end - 1] == 0 {
                end -= 1;
            }
            &data[begin..end]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

/// The type field of a NAL unit's header.
const fn nal_type(nal: &[u8], codec: Codec) -> u8 {
    match codec {
        Codec::H264 => nal[0] & 0x1F,
        Codec::Hevc => (nal[0] >> 1) & 0x3F,
    }
}

/// Whether `nal` is a VPS, SPS or PPS.
pub(crate) const fn is_parameter_set(nal: &[u8], codec: Codec) -> bool {
    match codec {
        // SPS (7) and PPS (8).
        Codec::H264 => matches!(nal_type(nal, codec), 7 | 8),
        // VPS (32), SPS (33) and PPS (34).
        Codec::Hevc => matches!(nal_type(nal, codec), 32..=34),
    }
}

/// Whether `nal` is an access unit delimiter, which must come first.
const fn is_delimiter(nal: &[u8], codec: Codec) -> bool {
    match codec {
        Codec::H264 => nal_type(nal, codec) == 9,
        Codec::Hevc => nal_type(nal, codec) == 35,
    }
}

/// `packet` with the NAL units in `sets` added in front of its first unit
/// after any access unit delimiter, every unit with a four-byte start code.
pub(crate) fn with_parameter_sets(packet: &[u8], sets: &[Vec<u8>], codec: Codec) -> Vec<u8> {
    let units = nal_units(packet);
    let lead = usize::from(units.first().is_some_and(|nal| is_delimiter(nal, codec)));
    let added: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
    let mut out =
        Vec::with_capacity(packet.len() + sets.iter().map(|s| s.len() + 4).sum::<usize>());
    for nal in units[..lead].iter().chain(&added).chain(&units[lead..]) {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

/// The parameter-set NAL units in `packet`, concatenated without start
/// codes; empty when it has none.
///
/// Two packets with equal results describe the same stream configuration,
/// which is how a decoder tells a resolution change from a routine keyframe.
#[must_use]
pub fn parameter_sets(packet: &[u8], codec: Codec) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nal_units(packet) {
        if is_parameter_set(nal, codec) {
            out.extend_from_slice(nal);
        }
    }
    out
}

/// Whether `packet` carries a parameter set of its own.
#[must_use]
pub fn has_parameter_sets(packet: &[u8], codec: Codec) -> bool {
    nal_units(packet)
        .iter()
        .any(|nal| is_parameter_set(nal, codec))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HEVC VPS (32), SPS (33), PPS (34), then an IDR slice (19).
    const HEVC_IDR: [u8; 27] = [
        0, 0, 0, 1, 0x40, 1, 0xAA, 0, 0, 0, 1, 0x42, 1, 0xBB, 0, 0, 1, 0x44, 1, 0xCC, 0, 0, 0, 1,
        0x26, 1, 0xDD,
    ];

    /// H.264 SPS (7), PPS (8), then an IDR slice (5).
    const H264_IDR: [u8; 18] = [
        0, 0, 0, 1, 0x67, 0x11, 0, 0, 0, 1, 0x68, 0x22, 0, 0, 0, 1, 0x65, 0x33,
    ];

    #[test]
    fn units_are_split_on_three_and_four_byte_start_codes() {
        let units = nal_units(&HEVC_IDR);
        assert_eq!(units.len(), 4);
        assert_eq!(units[0], [0x40, 1, 0xAA]);
        assert_eq!(units[2], [0x44, 1, 0xCC]);
        assert_eq!(units[3], [0x26, 1, 0xDD]);
        assert_eq!(nal_units(&[0, 0, 0, 0]), [] as [&[u8]; 0]);
    }

    #[test]
    fn parameter_sets_are_found_in_keyframes() {
        assert_eq!(
            parameter_sets(&HEVC_IDR, Codec::Hevc),
            vec![0x40, 1, 0xAA, 0x42, 1, 0xBB, 0x44, 1, 0xCC]
        );
        assert_eq!(
            parameter_sets(&H264_IDR, Codec::H264),
            vec![0x67, 0x11, 0x68, 0x22]
        );
        assert!(has_parameter_sets(&HEVC_IDR, Codec::Hevc));
        assert!(has_parameter_sets(&H264_IDR, Codec::H264));
    }

    #[test]
    fn parameter_sets_go_after_the_delimiter_and_before_the_slice() {
        let sets = [vec![0x67, 0x11], vec![0x68, 0x22]];
        let idr = [0, 0, 1, 0x65, 0x33];
        assert_eq!(with_parameter_sets(&idr, &sets, Codec::H264), H264_IDR);

        let delimited = [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x65, 0x33];
        let out = with_parameter_sets(&delimited, &sets, Codec::H264);
        assert_eq!(nal_units(&out)[0], [0x09, 0xF0]);
        assert_eq!(out[6..], H264_IDR);
    }

    #[test]
    fn a_predicted_frame_carries_none() {
        let hevc_p = [0, 0, 0, 1, 0x02, 1, 0xEE];
        assert_eq!(parameter_sets(&hevc_p, Codec::Hevc), []);
        assert!(!has_parameter_sets(&hevc_p, Codec::Hevc));
        let h264_p = [0, 0, 0, 1, 0x41, 0x9A];
        assert!(!has_parameter_sets(&h264_p, Codec::H264));
    }
}
