//! What can be on the clipboard, how it goes on the wire, and the limits.

use std::fmt;
use std::hash::{Hash, Hasher};

use renderd_proto::generated::renderd::{clipboard_update::Content, ClipboardImage};

/// The most clipboard bytes one `ClipboardUpdate` carries: the UTF-8 text, or
/// the PNG file of an image.
///
/// A Stream 0 message is at most 64 KiB; this leaves room for the envelope.
pub const MAX_WIRE_BYTES: usize = 60 * 1024;

/// The widest and tallest clipboard image either side takes.
pub const MAX_IMAGE_SIDE: u32 = 8192;

/// The most RGBA bytes a clipboard image may have once decoded (64 MiB, for
/// example 4096 x 4096). A small PNG of one colour can decode to far more than
/// its own size, so this is checked before decoding.
pub const MAX_DECODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Clipboard content Renderd syncs.
#[derive(Clone, PartialEq, Eq)]
pub enum ClipContent {
    /// Plain text.
    Text(String),
    /// An image, as 8-bit RGBA rows, top row first.
    Image {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// `width * height * 4` bytes.
        rgba: Vec<u8>,
    },
}

impl fmt::Debug for ClipContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never log what the user copied, only its shape.
        match self {
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Image { width, height, .. } => write!(f, "Image({width}x{height})"),
        }
    }
}

/// Why clipboard content was not sent or not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// The update had no content, or the text was empty.
    Empty,
    /// The text or PNG is over the byte limit.
    TooLarge {
        /// Bytes it has.
        bytes: usize,
        /// Bytes allowed.
        limit: usize,
    },
    /// The image is empty, over [`MAX_IMAGE_SIDE`] on a side, or over
    /// [`MAX_DECODED_IMAGE_BYTES`] decoded.
    BadDimensions {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// The pixel data is not `width * height * 4` bytes, or the PNG does not
    /// decode to the stated size.
    BadImage(String),
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty clipboard content"),
            Self::TooLarge { bytes, limit } => {
                write!(f, "{bytes} bytes is over the {limit}-byte limit")
            }
            Self::BadDimensions { width, height } => {
                write!(f, "a {width}x{height} image is not allowed")
            }
            Self::BadImage(reason) => write!(f, "bad image: {reason}"),
        }
    }
}

impl std::error::Error for Rejected {}

/// The byte limit for one update: `configured`, but never more than
/// [`MAX_WIRE_BYTES`].
#[must_use]
pub fn wire_limit(configured: u64) -> usize {
    usize::try_from(configured).map_or(MAX_WIRE_BYTES, |c| c.min(MAX_WIRE_BYTES))
}

/// The RGBA size of a `width` x `height` image, if both sides are in
/// `1..=MAX_IMAGE_SIDE` and it is at most [`MAX_DECODED_IMAGE_BYTES`].
fn checked_rgba_len(width: u32, height: u32) -> Result<usize, Rejected> {
    let bad = Rejected::BadDimensions { width, height };
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(bad);
    }
    let len = usize::try_from(u64::from(width) * u64::from(height) * 4).map_err(|_| bad.clone())?;
    if len > MAX_DECODED_IMAGE_BYTES {
        return Err(bad);
    }
    Ok(len)
}

impl ClipContent {
    /// A hash of the content, to tell one clipboard from another.
    #[must_use]
    pub fn digest(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match self {
            Self::Text(text) => {
                0u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            Self::Image {
                width,
                height,
                rgba,
            } => {
                1u8.hash(&mut hasher);
                width.hash(&mut hasher);
                height.hash(&mut hasher);
                rgba.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// The content as a `ClipboardUpdate` carries it. An image goes as PNG.
    ///
    /// # Errors
    /// [`Rejected`] when the text is empty, the text or PNG is over `limit`
    /// bytes, or the image is outside the size limits.
    pub fn to_wire(&self, limit: usize) -> Result<Content, Rejected> {
        match self {
            Self::Text(text) if text.is_empty() => Err(Rejected::Empty),
            Self::Text(text) if text.len() > limit => Err(Rejected::TooLarge {
                bytes: text.len(),
                limit,
            }),
            Self::Text(text) => Ok(Content::Text(text.clone())),
            Self::Image {
                width,
                height,
                rgba,
            } => {
                let len = checked_rgba_len(*width, *height)?;
                if rgba.len() != len {
                    return Err(Rejected::BadImage(format!(
                        "{} bytes of pixels for {width}x{height}",
                        rgba.len()
                    )));
                }
                let png = encode_png(*width, *height, rgba)?;
                if png.len() > limit {
                    return Err(Rejected::TooLarge {
                        bytes: png.len(),
                        limit,
                    });
                }
                Ok(Content::Image(ClipboardImage {
                    width: *width,
                    height: *height,
                    rgba: Vec::new(),
                    png,
                }))
            }
        }
    }

    /// The content of a received `ClipboardUpdate`, checked against `limit`
    /// and the image limits before anything is decoded.
    ///
    /// # Errors
    /// [`Rejected`] when there is no content, it is over a limit, or the image
    /// does not decode to its stated size.
    pub fn from_wire(content: Option<Content>, limit: usize) -> Result<Self, Rejected> {
        match content {
            None => Err(Rejected::Empty),
            Some(Content::Text(text)) if text.is_empty() => Err(Rejected::Empty),
            Some(Content::Text(text)) if text.len() > limit => Err(Rejected::TooLarge {
                bytes: text.len(),
                limit,
            }),
            Some(Content::Text(text)) => Ok(Self::Text(text)),
            Some(Content::Image(image)) => {
                let len = checked_rgba_len(image.width, image.height)?;
                let data = if image.png.is_empty() {
                    &image.rgba
                } else {
                    &image.png
                };
                if data.len() > limit {
                    return Err(Rejected::TooLarge {
                        bytes: data.len(),
                        limit,
                    });
                }
                let rgba = if image.png.is_empty() {
                    if image.rgba.len() != len {
                        return Err(Rejected::BadImage(format!(
                            "{} bytes of pixels for {}x{}",
                            image.rgba.len(),
                            image.width,
                            image.height
                        )));
                    }
                    image.rgba
                } else {
                    decode_png(&image.png, image.width, image.height)?
                };
                Ok(Self::Image {
                    width: image.width,
                    height: image.height,
                    rgba,
                })
            }
        }
    }
}

/// Encodes RGBA pixels as a PNG file.
fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, Rejected> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder
        .write_header()
        .map_err(|e| Rejected::BadImage(e.to_string()))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| Rejected::BadImage(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| Rejected::BadImage(e.to_string()))?;
    Ok(out)
}

/// Decodes a PNG file to RGBA pixels. It must be `width` x `height`.
fn decode_png(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>, Rejected> {
    let bad = |e: &dyn fmt::Display| Rejected::BadImage(e.to_string());
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(data),
        png::Limits {
            bytes: MAX_DECODED_IMAGE_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| bad(&e))?;
    let (png_width, png_height) = (reader.info().width, reader.info().height);
    if (png_width, png_height) != (width, height) {
        return Err(Rejected::BadImage(format!(
            "PNG is {png_width}x{png_height}, update says {width}x{height}"
        )));
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| Rejected::BadImage("PNG too large".to_string()))?;
    if size > MAX_DECODED_IMAGE_BYTES {
        return Err(Rejected::BadDimensions { width, height });
    }
    let mut buf = vec![0; size];
    let frame = reader.next_frame(&mut buf).map_err(|e| bad(&e))?;
    buf.truncate(frame.buffer_size());
    let pixels = (width as usize) * (height as usize);
    let rgba = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 0xFF])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 0xFF]).collect(),
        png::ColorType::Indexed => {
            return Err(Rejected::BadImage("indexed PNG not expanded".to_string()));
        }
    };
    if rgba.len() != pixels * 4 {
        return Err(Rejected::BadImage(format!(
            "PNG decoded to {} bytes for {width}x{height}",
            rgba.len()
        )));
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32) -> ClipContent {
        let rgba = (0..width * height * 4)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        ClipContent::Image {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn test_wire_limit_never_passes_the_frame_cap() {
        assert_eq!(wire_limit(16 * 1024 * 1024), MAX_WIRE_BYTES);
        assert_eq!(wire_limit(100), 100);
    }

    #[test]
    fn test_png_round_trip() {
        let original = image(37, 21);
        let wire = original.to_wire(MAX_WIRE_BYTES).unwrap();
        let Content::Image(ref img) = wire else {
            panic!("expected an image");
        };
        assert!(img.rgba.is_empty() && img.png.starts_with(b"\x89PNG"));
        assert_eq!(
            ClipContent::from_wire(Some(wire), MAX_WIRE_BYTES).unwrap(),
            original
        );
    }

    #[test]
    fn test_rgb_png_gets_an_opaque_alpha() {
        let mut png_bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut png_bytes, 2, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4, 5, 6]).unwrap();
        writer.finish().unwrap();
        let content = Content::Image(ClipboardImage {
            width: 2,
            height: 1,
            rgba: Vec::new(),
            png: png_bytes,
        });
        assert_eq!(
            ClipContent::from_wire(Some(content), MAX_WIRE_BYTES).unwrap(),
            ClipContent::Image {
                width: 2,
                height: 1,
                rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
            }
        );
    }

    #[test]
    fn test_text_size_caps() {
        let at_cap = ClipContent::Text("a".repeat(10));
        assert!(at_cap.to_wire(10).is_ok());
        assert_eq!(
            ClipContent::Text("a".repeat(11)).to_wire(10),
            Err(Rejected::TooLarge {
                bytes: 11,
                limit: 10
            })
        );
        assert_eq!(
            ClipContent::from_wire(Some(Content::Text("a".repeat(11))), 10),
            Err(Rejected::TooLarge {
                bytes: 11,
                limit: 10
            })
        );
        assert_eq!(
            ClipContent::Text(String::new()).to_wire(10),
            Err(Rejected::Empty)
        );
        assert_eq!(ClipContent::from_wire(None, 10), Err(Rejected::Empty));
    }

    #[test]
    fn test_png_over_the_cap_is_not_sent() {
        // Noise does not compress, so 128x128 is far over 1 KiB as PNG.
        let mut state = 7u32;
        let rgba = (0..128 * 128 * 4)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16).to_le_bytes()[0]
            })
            .collect();
        let noise = ClipContent::Image {
            width: 128,
            height: 128,
            rgba,
        };
        assert!(matches!(
            noise.to_wire(1024),
            Err(Rejected::TooLarge { limit: 1024, .. })
        ));
    }

    #[test]
    fn test_image_dimension_caps_on_receive() {
        let big = |width, height| {
            Some(Content::Image(ClipboardImage {
                width,
                height,
                rgba: Vec::new(),
                png: vec![0x89, b'P', b'N', b'G'],
            }))
        };
        for (w, h) in [(0, 1), (8193, 1), (1, 8193), (8192, 8192)] {
            assert_eq!(
                ClipContent::from_wire(big(w, h), MAX_WIRE_BYTES),
                Err(Rejected::BadDimensions {
                    width: w,
                    height: h
                }),
                "{w}x{h}"
            );
        }
    }

    #[test]
    fn test_png_size_must_match_the_update() {
        let Content::Image(mut img) = image(4, 4).to_wire(MAX_WIRE_BYTES).unwrap() else {
            panic!("expected an image");
        };
        img.width = 5;
        assert!(matches!(
            ClipContent::from_wire(Some(Content::Image(img)), MAX_WIRE_BYTES),
            Err(Rejected::BadImage(_))
        ));
    }

    #[test]
    fn test_raw_rgba_is_accepted_when_it_fits() {
        let content = Content::Image(ClipboardImage {
            width: 1,
            height: 1,
            rgba: vec![9, 8, 7, 6],
            png: Vec::new(),
        });
        assert_eq!(
            ClipContent::from_wire(Some(content), MAX_WIRE_BYTES).unwrap(),
            ClipContent::Image {
                width: 1,
                height: 1,
                rgba: vec![9, 8, 7, 6]
            }
        );
        let short = Content::Image(ClipboardImage {
            width: 2,
            height: 1,
            rgba: vec![9, 8, 7, 6],
            png: Vec::new(),
        });
        assert!(ClipContent::from_wire(Some(short), MAX_WIRE_BYTES).is_err());
    }

    #[test]
    fn test_debug_hides_the_text() {
        let secret = ClipContent::Text("hunter2".to_string());
        assert_eq!(format!("{secret:?}"), "Text(7 bytes)");
    }
}
