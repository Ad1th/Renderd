//! Packing fragment NACKs into control messages that fit the stream 0 cap.

use renderd_frame::receive::NackRequest;
use renderd_proto::generated::renderd::{FrameNack, Nack};

/// Most fragment ids in one `Nack` message.
///
/// A fragment id is below 65,536, so it encodes in at most 3 bytes; 8,192
/// ids stay near 24 KiB, well under the 64 KiB control message cap
/// (`renderd_net::framing::MAX_CONTROL_MESSAGE_SIZE`). A larger NACK would
/// be refused by `send_control` and end the control loop.
pub const MAX_IDS_PER_NACK: usize = 8 * 1024;

/// Packs `requests` into as few `Nack` messages as fit under the cap,
/// splitting one frame's ids across messages when it has more than fit.
#[must_use]
pub fn pack_nacks(requests: Vec<NackRequest>) -> Vec<Nack> {
    let mut out = Vec::new();
    let mut current = Nack { frames: Vec::new() };
    let mut ids_in_current = 0usize;

    let mut push = |frame: FrameNack, cost: usize, out: &mut Vec<Nack>| {
        if ids_in_current + cost > MAX_IDS_PER_NACK && !current.frames.is_empty() {
            out.push(std::mem::replace(&mut current, Nack { frames: Vec::new() }));
            ids_in_current = 0;
        }
        ids_in_current += cost;
        current.frames.push(frame);
    };

    for request in requests {
        if request.frag_ids.is_empty() {
            // "Resend the whole frame": costs one slot, must stay empty.
            push(
                FrameNack {
                    frame_id: request.frame_id,
                    frag_ids: Vec::new(),
                },
                1,
                &mut out,
            );
            continue;
        }
        for chunk in request.frag_ids.chunks(MAX_IDS_PER_NACK) {
            push(
                FrameNack {
                    frame_id: request.frame_id,
                    frag_ids: chunk.iter().copied().map(u32::from).collect(),
                },
                chunk.len(),
                &mut out,
            );
        }
    }
    if !current.frames.is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;
    use renderd_proto::generated::renderd::{envelope::Payload, Envelope};

    fn request(frame_id: u64, n: u16) -> NackRequest {
        NackRequest {
            frame_id,
            frag_ids: (0..n).collect(),
        }
    }

    #[test]
    fn test_small_nack_is_one_message() {
        let nacks = pack_nacks(vec![request(1, 3), request(2, 0)]);
        assert_eq!(nacks.len(), 1);
        assert_eq!(nacks[0].frames.len(), 2);
        assert!(
            nacks[0].frames[1].frag_ids.is_empty(),
            "whole-frame resend kept"
        );
    }

    /// The worst case, every fragment of several maximum-size frames
    /// missing, splits into messages that each fit the control cap and
    /// together ask for every fragment once.
    #[test]
    fn test_huge_nack_splits_under_the_cap() {
        let requests = vec![request(1, u16::MAX), request(2, u16::MAX), request(3, 0)];
        let wanted: usize = requests.iter().map(|r| r.frag_ids.len()).sum();
        let nacks = pack_nacks(requests);
        assert!(nacks.len() > 1);

        let mut asked = 0;
        for nack in &nacks {
            let env = Envelope {
                payload: Some(Payload::Nack(nack.clone())),
            };
            assert!(env.encoded_len() <= renderd_net::framing::MAX_CONTROL_MESSAGE_SIZE);
            asked += nack.frames.iter().map(|f| f.frag_ids.len()).sum::<usize>();
        }
        assert_eq!(asked, wanted);
        assert!(nacks
            .iter()
            .flat_map(|n| &n.frames)
            .any(|f| f.frame_id == 3 && f.frag_ids.is_empty()));
    }

    #[test]
    fn test_no_requests_no_messages() {
        assert_eq!(pack_nacks(Vec::new()).len(), 0);
    }
}
