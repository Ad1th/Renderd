//! The TXT pairs an announcement carries: who the host is, and what it calls itself.
//!
//! The keys are the same on every system: `version`, `id` and `name`, then the caller's own,
//! such as `label`, the name people gave the computer.

use std::collections::HashMap;

use crate::record::ServiceRecord;

/// TXT `version` value, the same on every system.
const TXT_VERSION: &str = "1";

/// Largest `key=value` TXT string; the length prefix on the wire is a single byte.
const TXT_ITEM_MAX: usize = 255;

/// TXT keys that always come from the [`ServiceRecord`] fields, never from `record.txt`.
const RESERVED_TXT_KEYS: [&str; 3] = ["version", "id", "name"];

/// Builds the TXT pairs advertised for `record`.
///
/// `version`, `id` and `name` come first, then the record's own pairs. A key in `record.txt`
/// that repeats one of those three is dropped rather than written twice, because a duplicate
/// key is ambiguous to readers (the host passes its own `id` in `txt`). Pairs that would not
/// fit in one TXT string are skipped instead of failing the whole registration. Own pairs are
/// sorted so the record is stable across restarts.
#[must_use]
pub fn encode_txt(record: &ServiceRecord) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("version".to_string(), TXT_VERSION.to_string()),
        ("id".to_string(), record.host_id.to_string()),
        ("name".to_string(), record.name.clone()),
    ];

    let mut extra: Vec<(&String, &String)> = record
        .txt
        .iter()
        .filter(|(k, _)| !RESERVED_TXT_KEYS.contains(&k.as_str()))
        .collect();
    extra.sort();
    pairs.extend(extra.into_iter().map(|(k, v)| (k.clone(), v.clone())));

    pairs.retain(|(k, v)| is_valid_txt_key(k) && k.len() + 1 + v.len() <= TXT_ITEM_MAX);
    pairs
}

/// Whether `key` may appear in a TXT record (RFC 6763 section 6.4: printable ASCII, no `=`).
fn is_valid_txt_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| (0x20..=0x7e).contains(&b) && b != b'=')
}

/// Decodes TXT properties into a string map.
///
/// A key without a value (a boolean attribute) maps to an empty string. Values that are not
/// valid UTF-8 are converted lossily. If a key repeats, the first occurrence wins, which is
/// what RFC 6763 section 6.4 prescribes.
#[must_use]
pub fn decode_txt<'a, I>(props: I) -> HashMap<String, String>
where
    I: IntoIterator<Item = (&'a str, Option<&'a [u8]>)>,
{
    let mut out = HashMap::new();
    for (key, val) in props {
        out.entry(key.to_string()).or_insert_with(|| {
            val.map_or_else(String::new, |v| String::from_utf8_lossy(v).into_owned())
        });
    }
    out
}

/// Splits a TXT record as it comes off the wire: strings of `key=value`, each after a byte
/// that holds its length.
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub fn split_txt(mut raw: &[u8]) -> Vec<(&str, Option<&[u8]>)> {
    let mut pairs = Vec::new();
    while let Some((&len, rest)) = raw.split_first() {
        let Some((item, next)) = rest.split_at_checked(usize::from(len)) else {
            break;
        };
        raw = next;
        let mut parts = item.splitn(2, |&b| b == b'=');
        let key = parts.next().and_then(|k| std::str::from_utf8(k).ok());
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            pairs.push((key, parts.next()));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use uuid::Uuid;

    fn sample_record() -> ServiceRecord {
        let mut txt = HashMap::new();
        txt.insert("width".to_string(), "1920".to_string());
        txt.insert("height".to_string(), "1080".to_string());
        txt.insert("fps".to_string(), "60".to_string());
        ServiceRecord {
            host_id: Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap(),
            name: "renderd-11111111".to_string(),
            addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: 4433,
            txt,
        }
    }

    #[test]
    fn test_encode_txt_core_keys_first() {
        let pairs = encode_txt(&sample_record());
        assert_eq!(pairs[0], ("version".to_string(), "1".to_string()));
        assert_eq!(
            pairs[1],
            (
                "id".to_string(),
                "11111111-2222-3333-4444-555555555555".to_string()
            )
        );
        assert_eq!(
            pairs[2],
            ("name".to_string(), "renderd-11111111".to_string())
        );
        let keys: Vec<&str> = pairs[3..].iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["fps", "height", "width"]);
    }

    #[test]
    fn test_encode_txt_does_not_duplicate_reserved_keys() {
        let mut rec = sample_record();
        rec.txt
            .insert("id".to_string(), "not-the-real-id".to_string());
        rec.txt.insert("version".to_string(), "9".to_string());
        let pairs = encode_txt(&rec);
        assert_eq!(pairs.iter().filter(|(k, _)| k == "id").count(), 1);
        assert_eq!(pairs.iter().filter(|(k, _)| k == "version").count(), 1);
        assert_eq!(pairs[0].1, "1");
        assert_eq!(pairs[1].1, rec.host_id.to_string());
    }

    #[test]
    fn test_encode_txt_skips_oversized_and_invalid_pairs() {
        let mut rec = sample_record();
        rec.txt.insert("big".to_string(), "x".repeat(300));
        rec.txt.insert("bad=key".to_string(), "v".to_string());
        rec.txt.insert(String::new(), "v".to_string());
        let pairs = encode_txt(&rec);
        assert!(pairs.iter().all(|(k, _)| k != "big" && k != "bad=key"));
        assert!(pairs.iter().all(|(k, _)| !k.is_empty()));
        assert!(pairs.iter().all(|(k, v)| k.len() + 1 + v.len() <= 255));
    }

    #[test]
    fn test_decode_txt_values_and_flags() {
        let raw: Vec<(&str, Option<&[u8]>)> = vec![
            ("version", Some(b"1".as_slice())),
            ("flag", None),
            ("bin", Some(&[0x66, 0xff, 0x6f])),
        ];
        let txt = decode_txt(raw);
        assert_eq!(txt["version"], "1");
        assert_eq!(txt["flag"], "");
        assert_eq!(txt["bin"], "f\u{fffd}o");
    }

    #[test]
    fn test_decode_txt_first_duplicate_wins() {
        let raw: Vec<(&str, Option<&[u8]>)> = vec![
            ("id", Some(b"first".as_slice())),
            ("id", Some(b"second".as_slice())),
        ];
        assert_eq!(decode_txt(raw)["id"], "first");
    }

    #[test]
    fn test_encode_decode_round_trip() {
        let rec = sample_record();
        let pairs = encode_txt(&rec);
        let txt = decode_txt(pairs.iter().map(|(k, v)| (k.as_str(), Some(v.as_bytes()))));
        assert_eq!(txt["id"], rec.host_id.to_string());
        assert_eq!(txt["name"], rec.name);
        assert_eq!(txt["fps"], "60");
    }

    #[test]
    fn test_split_txt_reads_pairs_flags_and_stops_at_a_cut_off_string() {
        let raw = b"\x09version=1\x04flag\x00\x02=x\x05k=a=b\x20cut";
        assert_eq!(
            split_txt(raw),
            [
                ("version", Some(b"1".as_slice())),
                ("flag", None),
                ("k", Some(b"a=b".as_slice())),
            ]
        );
        assert_eq!(split_txt(&[]), Vec::new());
    }
}
