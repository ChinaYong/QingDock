//! Bounded preview sampler for packed, uncompressed Windows DIBs.
//!
//! The source is borrowed and never copied or decoded in full. The returned
//! top-down 32-bit pixel buffer can be painted directly with a signed DIB height.
use crate::host_input::{MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS};
use std::fmt;

pub const MAX_THUMBNAIL_WIDTH: u32 = 128;
pub const MAX_THUMBNAIL_HEIGHT: u32 = 76;
/// Maximum borrowed bytes for a clipboard DIB preview, including its header.
pub const MAX_DIB_BYTES: usize = 64 * 1024 * 1024;
const INFO_HEADER: usize = 40;
const V4_HEADER: usize = 108;
const V5_HEADER: usize = 124;
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_WINDOWS_COLOR_SPACE: u32 = 0x5769_6e20;

#[derive(Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    /// Top-down, packed blue/green/red/opaque pixels, four bytes per pixel.
    pub pixels: Vec<u8>,
}

impl fmt::Debug for Thumbnail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Thumbnail")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Thumbnail {
    /// Reads only the supported header and a bounded grid of source pixels.
    /// Pass the dimensions shown for this paste, if known, to reject mismatches.
    pub fn from_dib(data: &[u8], expected_dimensions: Option<(u32, u32)>) -> Option<Self> {
        if data.len() > MAX_DIB_BYTES {
            return None;
        }
        let header = read_u32(data, 0)? as usize;
        if !matches!(header, INFO_HEADER | V4_HEADER | V5_HEADER) || data.len() < header {
            return None;
        }

        let width = u32::try_from(read_u32(data, 4)? as i32).ok()?;
        let signed_height = read_u32(data, 8)? as i32;
        let height = signed_height.unsigned_abs();
        if !(1..=MAX_IMAGE_DIMENSION).contains(&width)
            || !(1..=MAX_IMAGE_DIMENSION).contains(&height)
            || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
            || expected_dimensions.is_some_and(|size| size != (width, height))
        {
            return None;
        }

        let components: usize = match read_u16(data, 14)? {
            24 => 3,
            32 => 4,
            _ => return None,
        };
        // No indexed/palette inputs, mask/bitfield compression, or external profiles.
        if read_u16(data, 12)? != 1 || read_u32(data, 16)? != 0 || read_u32(data, 32)? != 0 {
            return None;
        }
        if header >= V4_HEADER && !matches!(read_u32(data, 56)?, LCS_SRGB | LCS_WINDOWS_COLOR_SPACE)
        {
            return None; // Do not interpret calibrated, embedded or linked profiles.
        }
        if header == V5_HEADER
            && (read_u32(data, 112)? != 0 || read_u32(data, 116)? != 0 || read_u32(data, 120)? != 0)
        {
            return None;
        }

        let row_bytes = (width as usize).checked_mul(components)?;
        let stride = row_bytes.checked_add(3)? & !3;
        let source_size = stride.checked_mul(height as usize)?;
        let end = header.checked_add(source_size)?;
        // For BI_RGB the field may be zero. Pixel bounds never depend on it.
        let declared = read_u32(data, 20)? as usize;
        if end > MAX_DIB_BYTES || (declared != 0 && declared != source_size) {
            return None;
        }
        let source = data.get(header..end)?;

        let (thumb_width, thumb_height) = fitted_size(width, height);
        let capacity = thumb_width as usize * thumb_height as usize * 4;
        let mut pixels = Vec::with_capacity(capacity);
        for y in 0..thumb_height {
            let row = sample_at(y, height, thumb_height);
            let source_row = if signed_height < 0 {
                row
            } else {
                height - 1 - row
            };
            let top = (source_row as usize).checked_mul(stride)?;
            for x in 0..thumb_width {
                let column = sample_at(x, width, thumb_width) as usize;
                let pos = top.checked_add(column.checked_mul(components)?)?;
                pixels.extend_from_slice(source.get(pos..pos.checked_add(3)?)?);
                // The fourth source byte of a BI_RGB pixel is not reliable alpha.
                pixels.push(255);
            }
        }

        Some(Self {
            width: thumb_width,
            height: thumb_height,
            pixels,
        })
    }
}

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn fitted_size(width: u32, height: u32) -> (u32, u32) {
    fitted_size_in(width, height, MAX_THUMBNAIL_WIDTH, MAX_THUMBNAIL_HEIGHT)
}

pub(crate) fn fitted_size_in(
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    // Callers already bound source dimensions and extents.
    if width <= max_width && height <= max_height {
        (width, height)
    } else if width * max_height >= height * max_width {
        let h = (height * max_width + width / 2) / width;
        (max_width, h.clamp(1, max_height))
    } else {
        let w = (width * max_height + height / 2) / height;
        (w.clamp(1, max_width), max_height)
    }
}

pub(crate) fn sample_at(position: u32, source: u32, extent: u32) -> u32 {
    // Pick the source pixel nearest the center of this thumbnail cell.
    ((position * 2 + 1) * source) / (extent * 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_u32(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn header(size: usize, width: i32, signed_height: i32, bits: u16) -> Vec<u8> {
        let mut data = vec![0; size];
        set_u32(&mut data, 0, size as u32);
        set_u32(&mut data, 4, width as u32);
        set_u32(&mut data, 8, signed_height as u32);
        data[12..14].copy_from_slice(&1u16.to_le_bytes());
        data[14..16].copy_from_slice(&bits.to_le_bytes());
        if size >= V4_HEADER {
            set_u32(&mut data, 56, LCS_SRGB);
        }
        data
    }

    #[test]
    fn rgb24_bottom_up_honors_stride_and_reverse_rows() {
        let mut data = header(INFO_HEADER, 2, 2, 24);
        set_u32(&mut data, 20, 16);
        data.extend([255, 0, 0, 255, 255, 255, 11, 12]); // bottom: blue, white, padding
        data.extend([0, 0, 255, 0, 255, 0, 13, 14]); // top: red, green, padding
        let result = Thumbnail::from_dib(&data, Some((2, 2))).unwrap();
        assert_eq!((result.width, result.height), (2, 2));
        assert_eq!(
            result.pixels,
            [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255]
        );
        assert!(Thumbnail::from_dib(&data, Some((1, 2))).is_none());
    }

    #[test]
    fn rgb32_top_down_v5_reads_bgr_and_ignores_unused_alpha_byte() {
        let mut data = header(V5_HEADER, 2, -2, 32);
        data.extend([1, 2, 3, 0, 4, 5, 6, 21, 7, 8, 9, 42, 10, 11, 12, 255]);
        let result = Thumbnail::from_dib(&data, None).unwrap();
        assert_eq!(
            result.pixels,
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
        assert!(!format!("{result:?}").contains("pixels"));
    }

    #[test]
    fn aspect_fit_is_bounded_and_samples_from_expected_coordinates() {
        let mut data = header(INFO_HEADER, 256, -152, 32);
        for y in 0..152 {
            for x in 0..256 {
                data.extend([x as u8, y as u8, 0, 0]);
            }
        }
        let result = Thumbnail::from_dib(&data, None).unwrap();
        assert_eq!((result.width, result.height), (128, 76));
        assert_eq!(result.pixels.len(), 128 * 76 * 4);
        assert_eq!(result.pixels[..4], [1, 1, 0, 255]);
        assert_eq!(result.pixels[result.pixels.len() - 4..], [255, 151, 0, 255]);
        assert_eq!(fitted_size(1, 4096), (1, 76));
        assert_eq!(fitted_size(4096, 1), (128, 1));
        assert_eq!(fitted_size(800, 600), (101, 76));
        assert_eq!(fitted_size(20, 10), (20, 10));
    }

    #[test]
    fn rejects_ambiguous_headers_formats_and_profiles() {
        let mut src = header(V5_HEADER, 1, 1, 32);
        src.extend([0, 0, 0, 0]);
        assert!(Thumbnail::from_dib(&src, None).is_some());
        for (offset, value) in [
            (0, 0),
            (0, 104),
            (0, u32::MAX),
            (4, 0),
            (4, u32::MAX),
            (8, 1 << 31),
            (16, 3),
            (20, 3),
            (32, 1),
            (56, 0),
            (56, 0x4d42_4544),
            (56, 0x4c49_4e4b),
            (112, 124),
            (116, 4),
            (120, 1),
        ] {
            let mut altered = src.clone();
            set_u32(&mut altered, offset, value);
            assert!(
                Thumbnail::from_dib(&altered, None).is_none(),
                "offset {offset}, value {value}"
            );
        }
        let mut bad_layout = src.clone();
        bad_layout[12] = 2;
        assert!(Thumbnail::from_dib(&bad_layout, None).is_none());
        bad_layout[12] = 1;
        bad_layout[14] = 16;
        assert!(Thumbnail::from_dib(&bad_layout, None).is_none());
    }

    #[test]
    fn rejects_each_truncation_including_padding_and_caps_large_source_stride() {
        let mut data = header(INFO_HEADER, 1, 2, 24);
        data.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        for end in 0..data.len() {
            assert!(
                Thumbnail::from_dib(&data[..end], None).is_none(),
                "prefix length {end}"
            );
        }
        assert!(Thumbnail::from_dib(&data, None).is_some());
        assert!(Thumbnail::from_dib(&header(INFO_HEADER, 16_384, 1024, 32), None).is_none());
        assert!(Thumbnail::from_dib(&header(INFO_HEADER, 16_385, 1, 32), None).is_none());
    }
}
