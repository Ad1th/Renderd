//! Receiving the screen from a `PipeWire` stream.
//!
//! The screencast portal hands over a `PipeWire` remote and the node to read.
//! This module says what the host can take (the stream's parameters).

use pipewire::spa;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::ParamType;
use spa::pod::{ChoiceValue, Object, Property, Value};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};

use super::convert::OFFERED_FORMATS;

/// Largest picture the host asks for: the most any compositor allocates.
const MAX_SIZE: Rectangle = Rectangle {
    width: 16_384,
    height: 16_384,
};

/// What the host wants from the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRequest {
    /// The `PipeWire` node the portal granted.
    pub node_id: u32,
    /// The size the viewer shows the picture at.
    pub width: u32,
    /// See `width`.
    pub height: u32,
    /// The session's frame rate: the compositor need not draw faster.
    pub fps: u32,
    /// Whether the node is a virtual monitor, whose size the host chooses.
    pub virtual_monitor: bool,
}

/// The formats the host accepts, as `EnumFormat` parameters, best first.
///
/// A monitor has the size it has, so any size is accepted, and the viewer's
/// size is only a hint. A virtual monitor takes its size from the stream, so
/// for one the viewer's exact size comes first; it is the same idea
/// gnome-remote-desktop uses to size its virtual monitors. Should the
/// compositor not offer that size, the second parameter still accepts any.
///
/// No `DMA-BUF` modifiers are offered, so the compositor shares system
/// memory that the host can copy from directly.
pub fn format_params(request: &StreamRequest) -> Vec<Object> {
    let wanted = Rectangle {
        width: request.width.max(1),
        height: request.height.max(1),
    };
    let any_size = Value::Choice(ChoiceValue::Rectangle(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: wanted,
            min: Rectangle {
                width: 1,
                height: 1,
            },
            max: MAX_SIZE,
        },
    )));
    let mut params = Vec::with_capacity(2);
    if request.virtual_monitor {
        params.push(enum_format(Value::Rectangle(wanted), request.fps));
    }
    params.push(enum_format(any_size, request.fps));
    params
}

/// One `EnumFormat` parameter: raw video in an offered format, at `size`,
/// at a variable rate up to `fps`.
fn enum_format(size: Value, fps: u32) -> Object {
    let fps = fps.max(1);
    let formats = OFFERED_FORMATS.map(|format| Id(format.as_raw()));
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            Property::new(
                FormatProperties::MediaType.as_raw(),
                Value::Id(Id(MediaType::Video.as_raw())),
            ),
            Property::new(
                FormatProperties::MediaSubtype.as_raw(),
                Value::Id(Id(MediaSubtype::Raw.as_raw())),
            ),
            Property::new(
                FormatProperties::VideoFormat.as_raw(),
                Value::Choice(ChoiceValue::Id(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: formats[0],
                        alternatives: formats.to_vec(),
                    },
                ))),
            ),
            Property::new(FormatProperties::VideoSize.as_raw(), size),
            // Zero means frames come when the screen changes, not on a clock.
            Property::new(
                FormatProperties::VideoFramerate.as_raw(),
                Value::Fraction(Fraction { num: 0, denom: 1 }),
            ),
            Property::new(
                FormatProperties::VideoMaxFramerate.as_raw(),
                Value::Choice(ChoiceValue::Fraction(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: Fraction { num: fps, denom: 1 },
                        min: Fraction { num: 1, denom: 1 },
                        max: Fraction { num: fps, denom: 1 },
                    },
                ))),
            ),
        ],
    }
}

/// The buffer parameters the host sets once the format is agreed: memory it
/// can read (a shared file or plain memory, not `DMA-BUF`), with a header for
/// flags and a crop region for compositors that share part of a buffer.
pub fn buffer_params() -> Vec<Object> {
    let readable = (1 << spa::sys::SPA_DATA_MemFd) | (1 << spa::sys::SPA_DATA_MemPtr);
    vec![
        Object {
            type_: SpaTypes::ObjectParamBuffers.as_raw(),
            id: ParamType::Buffers.as_raw(),
            properties: vec![Property::new(
                spa::sys::SPA_PARAM_BUFFERS_dataType,
                Value::Int(readable),
            )],
        },
        meta_param(
            spa::sys::SPA_META_Header,
            std::mem::size_of::<spa::sys::spa_meta_header>(),
        ),
        meta_param(
            spa::sys::SPA_META_VideoCrop,
            std::mem::size_of::<spa::sys::spa_meta_region>(),
        ),
    ]
}

/// Asks for metadata of `kind`, `size` bytes, on every buffer.
fn meta_param(kind: u32, size: usize) -> Object {
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(spa::sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            Property::new(
                spa::sys::SPA_PARAM_META_size,
                Value::Int(i32::try_from(size).unwrap_or(i32::MAX)),
            ),
        ],
    }
}

/// `param` as the bytes of a `PipeWire` pod.
pub fn serialize(param: Object) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(param),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use spa::param::video::VideoFormat;
    use spa::pod::deserialize::PodDeserializer;

    fn request(virtual_monitor: bool) -> StreamRequest {
        StreamRequest {
            node_id: 42,
            width: 1920,
            height: 1080,
            fps: 60,
            virtual_monitor,
        }
    }

    /// Serializes and parses back, as `PipeWire` would read it.
    fn round_trip(param: Object) -> Object {
        let bytes = serialize(param);
        match PodDeserializer::deserialize_any_from(&bytes).unwrap().1 {
            Value::Object(object) => object,
            other => panic!("not an object: {other:?}"),
        }
    }

    fn property(object: &Object, key: u32) -> &Value {
        &object
            .properties
            .iter()
            .find(|p| p.key == key)
            .unwrap_or_else(|| panic!("no property {key}"))
            .value
    }

    #[test]
    fn test_formats_offered_are_raw_video_in_four_byte_layouts() {
        let format = round_trip(format_params(&request(false)).remove(0));
        assert_eq!(format.id, ParamType::EnumFormat.as_raw());
        assert_eq!(
            property(&format, FormatProperties::MediaSubtype.as_raw()),
            &Value::Id(Id(MediaSubtype::Raw.as_raw()))
        );
        let Value::Choice(ChoiceValue::Id(Choice(
            _,
            ChoiceEnum::Enum {
                default,
                alternatives,
            },
        ))) = property(&format, FormatProperties::VideoFormat.as_raw())
        else {
            panic!("formats are not an enum");
        };
        assert_eq!(*default, Id(VideoFormat::BGRx.as_raw()));
        let offered: Vec<_> = OFFERED_FORMATS.iter().map(|f| Id(f.as_raw())).collect();
        assert_eq!(alternatives, &offered);
        // No modifier property: shared memory, not DMA-BUF.
        assert!(format
            .properties
            .iter()
            .all(|p| p.key != FormatProperties::VideoModifier.as_raw()));
    }

    #[test]
    fn test_monitor_accepts_any_size_with_the_viewers_as_a_hint() {
        let params = format_params(&request(false));
        assert_eq!(params.len(), 1);
        let format = round_trip(params.into_iter().next().unwrap());
        let Value::Choice(ChoiceValue::Rectangle(Choice(_, ChoiceEnum::Range { default, .. }))) =
            property(&format, FormatProperties::VideoSize.as_raw())
        else {
            panic!("size is not a range");
        };
        assert_eq!((default.width, default.height), (1920, 1080));
    }

    #[test]
    fn test_virtual_monitor_asks_for_the_viewers_size_first() {
        let params = format_params(&request(true));
        assert_eq!(params.len(), 2);
        let first = round_trip(params.into_iter().next().unwrap());
        let Value::Rectangle(size) = property(&first, FormatProperties::VideoSize.as_raw()) else {
            panic!("size is not fixed");
        };
        assert_eq!((size.width, size.height), (1920, 1080));
    }

    #[test]
    fn test_frame_rate_is_capped_at_the_session_rate() {
        let format = round_trip(format_params(&request(false)).remove(0));
        let Value::Choice(ChoiceValue::Fraction(Choice(_, ChoiceEnum::Range { max, .. }))) =
            property(&format, FormatProperties::VideoMaxFramerate.as_raw())
        else {
            panic!("max frame rate is not a range");
        };
        assert_eq!((max.num, max.denom), (60, 1));
    }

    #[test]
    fn test_buffers_are_shared_memory_with_header_and_crop() {
        let params: Vec<_> = buffer_params().into_iter().map(round_trip).collect();
        let Value::Int(types) = property(&params[0], spa::sys::SPA_PARAM_BUFFERS_dataType) else {
            panic!("data type is not an int");
        };
        assert_eq!(*types, 0b110, "MemPtr and MemFd");
        let metas: Vec<_> = params[1..]
            .iter()
            .map(|p| property(p, spa::sys::SPA_PARAM_META_type).clone())
            .collect();
        assert_eq!(
            metas,
            [
                Value::Id(Id(spa::sys::SPA_META_Header)),
                Value::Id(Id(spa::sys::SPA_META_VideoCrop))
            ]
        );
    }
}
