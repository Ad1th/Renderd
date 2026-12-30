//! The packed NV12 layout the viewer's renderers read.
//!
//! A full-size luma plane of `width` bytes per row, then a half-height plane
//! of interleaved Cb, Cr pairs whose rows are `width` rounded up to even
//! bytes. No padding between rows or planes. FFmpeg pads every row out to
//! its own alignment (`linesize`), so decoded pictures are copied into this
//! layout row by row.

use crate::Error;

/// Bytes per row of the packed chroma plane.
#[must_use]
pub const fn chroma_row_len(width: usize) -> usize {
    width.div_ceil(2) * 2
}

/// Rows of the packed chroma plane.
#[must_use]
pub const fn chroma_rows(height: usize) -> usize {
    height.div_ceil(2)
}

/// Total bytes of a packed NV12 picture.
#[must_use]
pub const fn packed_len(width: usize, height: usize) -> usize {
    let luma = width * height;
    luma + chroma_row_len(width) * chroma_rows(height)
}

/// One plane of a strided picture: its bytes, starting at the first pixel,
/// and the distance from one row to the next.
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    /// The plane's bytes. Only the last row may stop short of a full stride.
    pub data: &'a [u8],
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
}

impl<'a> Plane<'a> {
    /// The first `len` bytes of row `row`.
    fn row(&self, row: usize, len: usize) -> Result<&'a [u8], Error> {
        let start = row * self.stride;
        self.data.get(start..start + len).ok_or_else(|| {
            Error::InvalidInput(format!(
                "plane of {} bytes at stride {} has no {len}-byte row {row}",
                self.data.len(),
                self.stride
            ))
        })
    }
}

/// Copies a strided NV12 picture into `out` in the packed layout.
pub fn pack_nv12(
    luma: Plane<'_>,
    chroma: Plane<'_>,
    width: usize,
    height: usize,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    out.resize(packed_len(width, height), 0);
    pack_nv12_into(luma, chroma, width, height, out)
}

/// Like [`pack_nv12`], into memory that is [`packed_len`] bytes long.
pub fn pack_nv12_into(
    luma: Plane<'_>,
    chroma: Plane<'_>,
    width: usize,
    height: usize,
    out: &mut [u8],
) -> Result<(), Error> {
    let (luma_out, chroma_out) = out.split_at_mut(width * height);
    for (row, out) in luma_out.chunks_exact_mut(width).enumerate() {
        out.copy_from_slice(luma.row(row, width)?);
    }
    let chroma_len = chroma_row_len(width);
    for (row, out) in chroma_out.chunks_exact_mut(chroma_len).enumerate() {
        out.copy_from_slice(chroma.row(row, chroma_len)?);
    }
    Ok(())
}

/// Copies a strided planar 4:2:0 picture (separate Cb and Cr planes) into
/// `out` as packed NV12, interleaving the two chroma planes.
pub fn pack_yuv420p(
    luma: Plane<'_>,
    cb: Plane<'_>,
    cr: Plane<'_>,
    width: usize,
    height: usize,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    out.clear();
    out.reserve(packed_len(width, height));
    for row in 0..height {
        out.extend_from_slice(luma.row(row, width)?);
    }
    let samples = width.div_ceil(2);
    for row in 0..chroma_rows(height) {
        let blue = cb.row(row, samples)?;
        let red = cr.row(row, samples)?;
        for (&b, &r) in blue.iter().zip(red) {
            out.push(b);
            out.push(r);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_the_software_renderer() {
        // renderer.rs: y_len = w*h, uv_width = ceil(w/2)*2, uv_rows = ceil(h/2).
        assert_eq!(packed_len(4, 2), 8 + 4);
        assert_eq!(packed_len(5, 3), 15 + 6 * 2);
        assert_eq!(packed_len(1920, 1080), 1920 * 1080 * 3 / 2);
    }

    #[test]
    fn nv12_rows_lose_their_padding() {
        // 3x3 picture, luma stride 8, chroma stride 6 (two Cb/Cr pairs + pad).
        let luma: Vec<u8> = (0..24).collect();
        let chroma: Vec<u8> = (100..112).collect();
        let mut out = Vec::new();
        pack_nv12(
            Plane {
                data: &luma,
                stride: 8,
            },
            Plane {
                data: &chroma,
                stride: 6,
            },
            3,
            3,
            &mut out,
        )
        .unwrap();
        assert_eq!(
            out,
            [0, 1, 2, 8, 9, 10, 16, 17, 18, 100, 101, 102, 103, 106, 107, 108, 109]
        );
        assert_eq!(out.len(), packed_len(3, 3));
    }

    #[test]
    fn planar_chroma_is_interleaved_cb_first() {
        // 4x2 picture: one chroma row of two samples per plane.
        let luma = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0];
        let cb = [10, 11, 0, 0];
        let cr = [20, 21, 0, 0];
        let mut out = Vec::new();
        pack_yuv420p(
            Plane {
                data: &luma,
                stride: 6,
            },
            Plane {
                data: &cb,
                stride: 4,
            },
            Plane {
                data: &cr,
                stride: 4,
            },
            4,
            2,
            &mut out,
        )
        .unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);
    }

    #[test]
    fn odd_sizes_round_the_chroma_plane_up() {
        // 5x3: chroma is 3 samples wide (6 bytes interleaved) and 2 rows tall.
        let luma = [7u8; 5 * 3];
        let cb = [1u8; 3 * 2];
        let cr = [2u8; 3 * 2];
        let mut out = Vec::new();
        pack_yuv420p(
            Plane {
                data: &luma,
                stride: 5,
            },
            Plane {
                data: &cb,
                stride: 3,
            },
            Plane {
                data: &cr,
                stride: 3,
            },
            5,
            3,
            &mut out,
        )
        .unwrap();
        assert_eq!(out.len(), packed_len(5, 3));
        assert_eq!(&out[15..], [1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2]);
    }

    #[test]
    fn a_short_plane_is_an_error_not_a_panic() {
        let mut out = Vec::new();
        let short = Plane {
            data: &[0; 10],
            stride: 4,
        };
        assert!(pack_nv12(short, short, 4, 4, &mut out).is_err());
    }
}
