//! Bounded single-image normalization for Anywhere and local image copies.
//! No file, Clipboard, preset or request sender is called here.
//! Do not use path, Explorer kind, suffix, MIME or thumbnail as a decode proof.
//! Call with bytes already deliberately acquired by an authorized, bounded
//! worker. This module does not grant permission to read a file or send data.
//! The boundary caps encoded input at 8 MiB, the raster at 2,073,600 pixels,
//! and new compressed output at 4 MiB (at most 5,592,408 base64 bytes).
//! It normalizes to 8 bits per channel and does not preserve source ICC/DPI;
//! it does not claim an exact color-managed preview or cancellable WIC calls.
use crate::{
    host_input::{ImageFormat, ImageMetadata},
    image_thumbnail::{fitted_size_in, sample_at, Thumbnail},
};
use std::ptr::null;
use windows::{
    core::{Interface, PWSTR},
    Win32::{
        Foundation::{HGLOBAL, S_OK},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, CLSID_WICJpegDecoder, CLSID_WICJpegEncoder,
            CLSID_WICPngDecoder, CLSID_WICPngEncoder, GUID_ContainerFormatJpeg,
            GUID_ContainerFormatPng, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA,
            GUID_WICPixelFormat8bppGray, IWICBitmapDecoder, IWICBitmapEncoder,
            IWICBitmapSourceTransform, IWICImagingFactory, IWICPalette, IWICStream,
            WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
            WICBitmapTransformRotate0, WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, IStream,
                StructuredStorage::{CreateStreamOnHGlobal, PROPBAG2},
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STATFLAG_NONAME, STATSTG,
                STREAM_SEEK_SET,
            },
            Variant::{VARIANT, VT_R4},
        },
    },
};

pub(crate) const MAX_ENCODED_PNG_INPUT: usize = 8 * 1024 * 1024;
pub(crate) const MAX_ENCODED_JPEG_INPUT: usize = MAX_ENCODED_PNG_INPUT;
const MAX_INPUT: usize = MAX_ENCODED_PNG_INPUT;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_AXIS: u32 = 4_096;
const MAX_PIXELS: u64 = 1_920 * 1_080;
const MAX_PNG_CHUNKS: usize = 1_024;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaError {
    UnsupportedContainer,
    InputLimit,
    RasterLimit,
    NativeUnavailable,
    Decode,
    Encode,
    OutputLimit,
}

// No Debug/Serialize. The typed sender deliberately consumes this newly
// compressed PNG, never an input container, filename or thumbnail.
pub(crate) struct NormalizedPng {
    metadata: ImageMetadata,
    bytes: Vec<u8>,
    // Local disclosure only; present solely when a JPEG was actually scaled.
    scaled_jpeg_original: Option<(u32, u32)>,
    progressive_jpeg: bool,
}

impl NormalizedPng {
    pub(crate) fn metadata(&self) -> ImageMetadata {
        self.metadata
    }
    pub(crate) fn encoded(&self) -> &[u8] {
        &self.bytes
    }
    pub(crate) fn scaled_jpeg_original(&self) -> Option<(u32, u32)> {
        self.scaled_jpeg_original
    }
    pub(crate) fn is_progressive_jpeg(&self) -> bool {
        self.progressive_jpeg
    }
    #[cfg(test)]
    pub(crate) fn into_encoded(self) -> Vec<u8> {
        self.bytes
    }
    #[cfg(test)]
    pub(crate) fn fixture_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, MediaError> {
        // Dedicated caller thread. S_FALSE is a balanced successful re-entry;
        // a thread with an incompatible prior COM mode fails closed.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| MediaError::NativeUnavailable)?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Raster {
    metadata: ImageMetadata,
    stride: u32,
    pixels: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalCopyFormat {
    Png,
    Jpeg,
}

impl LocalCopyFormat {
    pub(crate) fn action_label(self) -> &'static str {
        match self {
            Self::Png => "压缩并另存副本…",
            Self::Jpeg => "有损压缩 JPEG 并另存…",
        }
    }
}

/// The dimensions are in display orientation. Only a strictly smaller local
/// copy exposes bytes to Save; no source metadata, path or model grant travels.
pub(crate) struct LocalImageCopy {
    pub(crate) format: LocalCopyFormat,
    pub(crate) size: (u32, u32),
    pub(crate) original_bytes: usize,
    pub(crate) output_bytes: usize,
    pub(crate) smaller: Option<Vec<u8>>,
}

impl LocalImageCopy {
    fn new(
        format: LocalCopyFormat,
        size: (u32, u32),
        original_bytes: usize,
        bytes: Vec<u8>,
    ) -> Self {
        let output_bytes = bytes.len();
        Self {
            format,
            size,
            original_bytes,
            output_bytes,
            smaller: (output_bytes < original_bytes).then_some(bytes),
        }
    }
}

pub(crate) fn compress_local_png(encoded: Vec<u8>) -> Result<LocalImageCopy, MediaError> {
    let original_bytes = encoded.len();
    let png = normalize_png_with_policy(encoded, true)?;
    Ok(LocalImageCopy::new(
        LocalCopyFormat::Png,
        (png.metadata.width(), png.metadata.height()),
        original_bytes,
        png.bytes,
    ))
}

pub(crate) fn compress_local_jpeg(mut encoded: Vec<u8>) -> Result<LocalImageCopy, MediaError> {
    let original_bytes = encoded.len();
    if original_bytes == 0 || original_bytes > MAX_ENCODED_JPEG_INPUT {
        return Err(MediaError::InputLimit);
    }
    // The original exact baseline envelope rejects progressive, ICC/Adobe,
    // multi-picture/thumbnail and CMYK input. No large-image route here.
    let JpegEnvelope { size, exif } =
        jpeg_envelope(&encoded).ok_or(MediaError::UnsupportedContainer)?;
    if !raster_fits(size.0, size.1) {
        return Err(MediaError::RasterLimit);
    }
    let orientation = strip_primary_exif(&mut encoded, exif);
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode_frame(&factory, &encoded, Some(size))?;
    drop(encoded);
    let raster = orient_primary_raster(raster, orientation)?;
    let size = (raster.metadata.width(), raster.metadata.height());
    // Fresh opaque BGR samples only, not a compressed source or its metadata.
    let mut bgr = Vec::with_capacity((size.0 * size.1 * 3) as usize);
    for pixel in raster.pixels.chunks_exact(4) {
        bgr.extend_from_slice(&pixel[..3]);
    }
    drop(raster);
    let bytes = encode_pixels(&factory, LocalCopyFormat::Jpeg, size, size.0 * 3, &bgr)?;
    if !jpeg_envelope(&bytes).is_some_and(|out| out.size == size && out.exif.is_none()) {
        return Err(MediaError::Encode);
    }
    Ok(LocalImageCopy::new(
        LocalCopyFormat::Jpeg,
        size,
        original_bytes,
        bytes,
    ))
}

/// Accept only bytes already explicitly acquired by the source worker. The
/// eventual caller checks the model declaration *before* reading/decoding.
pub(crate) fn normalize_png(encoded: Vec<u8>) -> Result<NormalizedPng, MediaError> {
    normalize_png_with_policy(encoded, false)
}

fn normalize_png_with_policy(
    encoded: Vec<u8>,
    preserve_unprofiled_samples: bool,
) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_INPUT {
        return Err(MediaError::InputLimit);
    }
    if !encoded.starts_with(PNG_SIGNATURE)
        || !png_envelope_valid(&encoded, preserve_unprofiled_samples)
    {
        return Err(MediaError::UnsupportedContainer);
    }
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode(&factory, &encoded)?;
    drop(encoded); // the decoder and its borrowed stream have already gone away.
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) {
        return Err(MediaError::Encode);
    }
    Ok(NormalizedPng {
        metadata: raster.metadata,
        bytes,
        scaled_jpeg_original: None,
        progressive_jpeg: false,
    })
}

/// Only for the explicitly authorized Explorer JPEG source. Preflight the
/// length-delimited JPEG envelope before creating any decoder; WIC still
/// validates/decodes the whole raster. This is not a general JPEG decoder.
pub(crate) fn normalize_jpeg(encoded: Vec<u8>) -> Result<NormalizedPng, MediaError> {
    normalize_jpeg_for_scope(encoded, false)
}

pub(crate) fn normalize_jpeg_for_scope(
    mut encoded: Vec<u8>,
    allow_downsample: bool,
) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_ENCODED_JPEG_INPUT {
        return Err(MediaError::InputLimit);
    }
    let JpegEnvelope { size, exif } =
        jpeg_envelope(&encoded).ok_or(MediaError::UnsupportedContainer)?;
    let scaled = !raster_fits(size.0, size.1);
    if scaled
        && (!allow_downsample
            || size.0 == 0
            || size.1 == 0
            || size.0 > 6_000
            || size.1 > 6_000
            || u64::from(size.0) * u64::from(size.1) > 16_000_000)
    {
        return Err(MediaError::RasterLimit);
    }
    let orientation = strip_primary_exif(&mut encoded, exif);
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = if scaled {
        decode_scaled_jpeg(&factory, &encoded, size)?
    } else {
        decode_frame(&factory, &encoded, Some(size))?
    };
    drop(encoded);
    let raster = orient_primary_raster(raster, orientation)?;
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) {
        return Err(MediaError::Encode);
    }
    let scaled_jpeg_original = scaled.then(|| {
        if orientation.swaps_axes() {
            (size.1, size.0)
        } else {
            size
        }
    });
    Ok(NormalizedPng {
        metadata: raster.metadata,
        bytes,
        scaled_jpeg_original,
        progressive_jpeg: false,
    })
}

fn decode_scaled_jpeg(
    factory: &IWICImagingFactory,
    encoded: &[u8],
    size: (u32, u32),
) -> Result<Raster, MediaError> {
    // Exact native JPEG divisors only, no crop/upscale, no fallback to a
    // source-sized application buffer. Codec-internal memory is not measured.
    let wanted = [2u32, 4, 8]
        .into_iter()
        .map(|n| (size.0.div_ceil(n), size.1.div_ceil(n)))
        .find(|&(w, h)| raster_fits(w, h) && w < size.0 && h < size.1)
        .ok_or(MediaError::RasterLimit)?;
    unsafe {
        let stream = factory
            .CreateStream()
            .map_err(|_| MediaError::NativeUnavailable)?;
        stream
            .InitializeFromMemory(encoded)
            .map_err(|_| MediaError::Decode)?;
        let decoder: IWICBitmapDecoder =
            CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| MediaError::NativeUnavailable)?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .map_err(|_| MediaError::Decode)?;
        if decoder.GetContainerFormat().ok() != Some(GUID_ContainerFormatJpeg)
            || decoder.GetFrameCount().ok() != Some(1)
        {
            return Err(MediaError::Decode);
        }
        let frame = decoder.GetFrame(0).map_err(|_| MediaError::Decode)?;
        let (mut w, mut h) = (0, 0);
        frame
            .GetSize(&mut w, &mut h)
            .map_err(|_| MediaError::Decode)?;
        if (w, h) != size {
            return Err(MediaError::Decode);
        }
        let scale: IWICBitmapSourceTransform =
            frame.cast().map_err(|_| MediaError::NativeUnavailable)?;
        if !scale
            .DoesSupportTransform(WICBitmapTransformRotate0)
            .map_err(|_| MediaError::Decode)?
            .as_bool()
        {
            return Err(MediaError::Decode);
        }
        let (mut w, mut h) = wanted;
        scale
            .GetClosestSize(&mut w, &mut h)
            .map_err(|_| MediaError::Decode)?;
        if (w, h) != wanted || !raster_fits(w, h) {
            return Err(MediaError::RasterLimit);
        }
        let frame_format = frame.GetPixelFormat().map_err(|_| MediaError::Decode)?;
        let components = if frame_format == GUID_WICPixelFormat8bppGray {
            1
        } else if frame_format == GUID_WICPixelFormat24bppBGR {
            3
        } else {
            return Err(MediaError::UnsupportedContainer);
        };
        // Request the exact native format. The JPEG transform can report
        // a different output GUID if seeded with BGRA instead.
        let mut negotiated = frame_format;
        scale
            .GetClosestPixelFormat(&mut negotiated)
            .map_err(|_| MediaError::Decode)?;
        if negotiated != frame_format {
            return Err(MediaError::Decode);
        }
        let native_stride = w.checked_mul(components).ok_or(MediaError::RasterLimit)?;
        let count = native_stride
            .checked_mul(h)
            .ok_or(MediaError::RasterLimit)?;
        let mut native = vec![0u8; count as usize];
        scale
            .CopyPixels(
                null(),
                w,
                h,
                &negotiated,
                WICBitmapTransformRotate0,
                native_stride,
                &mut native,
            )
            .map_err(|_| MediaError::Decode)?;
        let stride = w * 4;
        let mut pixels = Vec::with_capacity((stride * h) as usize);
        for sample in native.chunks_exact(components as usize) {
            if components == 1 {
                pixels.extend_from_slice(&[sample[0]; 3]);
            } else {
                pixels.extend_from_slice(sample);
            }
            pixels.push(255);
        }
        let metadata =
            ImageMetadata::new(w, h, ImageFormat::Png).map_err(|_| MediaError::RasterLimit)?;
        Ok(Raster {
            metadata,
            stride,
            pixels,
        })
    }
}

fn raster_fits(width: u32, height: u32) -> bool {
    width != 0
        && height != 0
        && width <= MAX_AXIS
        && height <= MAX_AXIS
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Orientation {
    Normal,
    FlipX,
    Rotate180,
    FlipY,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
}

impl Orientation {
    fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Transpose | Self::Rotate90 | Self::Transverse | Self::Rotate270
        )
    }

    fn from_exif(value: u16) -> Option<Self> {
        Some(match value {
            1 => Self::Normal,
            2 => Self::FlipX,
            3 => Self::Rotate180,
            4 => Self::FlipY,
            5 => Self::Transpose,
            6 => Self::Rotate90,
            7 => Self::Transverse,
            8 => Self::Rotate270,
            _ => return None,
        })
    }
}

// CIPA DC-008 Orientation. Raster and output have equal pixel counts; only
// the last four transforms swap axes. Inverse-map each destination BGRA
// pixel to the owned primary raster without interpolation or other metadata.
fn orient_primary_raster(raster: Raster, orientation: Orientation) -> Result<Raster, MediaError> {
    if orientation == Orientation::Normal {
        return Ok(raster);
    }
    let (source_w, source_h) = (raster.metadata.width(), raster.metadata.height());
    let (width, height) = if orientation.swaps_axes() {
        (source_h, source_w)
    } else {
        (source_w, source_h)
    };
    if !raster_fits(width, height) {
        return Err(MediaError::RasterLimit);
    }
    let metadata =
        ImageMetadata::new(width, height, ImageFormat::Png).map_err(|_| MediaError::RasterLimit)?;
    let stride = width * 4;
    let mut pixels = Vec::with_capacity((stride * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let (sx, sy) = match orientation {
                Orientation::Normal => (x, y),
                Orientation::FlipX => (source_w - 1 - x, y),
                Orientation::Rotate180 => (source_w - 1 - x, source_h - 1 - y),
                Orientation::FlipY => (x, source_h - 1 - y),
                Orientation::Transpose => (y, x),
                Orientation::Rotate90 => (y, source_h - 1 - x),
                Orientation::Transverse => (source_w - 1 - y, source_h - 1 - x),
                Orientation::Rotate270 => (source_w - 1 - y, x),
            };
            let at = (sy * raster.stride + sx * 4) as usize;
            pixels.extend_from_slice(raster.pixels.get(at..at + 4).ok_or(MediaError::Decode)?);
        }
    }
    Ok(Raster {
        metadata,
        stride,
        pixels,
    })
}

// Only the primary TIFF IFD's inline SHORT Orientation, never any offset
// value, GPS data, nested IFD or embedded thumbnail. Reject a linked IFD
// (e.g. EXIF thumbnail), duplicate/unsorted entries and malformed orientation.
fn primary_exif_orientation(payload: &[u8]) -> Option<Orientation> {
    let tiff = payload.strip_prefix(b"Exif\0\0")?;
    let be = match tiff.get(..4) {
        Some(b"II*\0") => false,
        Some(b"MM\0*") => true,
        _ => return None,
    };
    let word = |bytes: &[u8]| -> Option<u16> {
        let value = bytes.try_into().ok()?;
        Some(if be {
            u16::from_be_bytes(value)
        } else {
            u16::from_le_bytes(value)
        })
    };
    let long = |bytes: &[u8]| -> Option<u32> {
        let value = bytes.try_into().ok()?;
        Some(if be {
            u32::from_be_bytes(value)
        } else {
            u32::from_le_bytes(value)
        })
    };
    let ifd = tiff
        .get(4..8)
        .and_then(long)
        .map(|n| n as usize)
        .filter(|&n| n >= 8 && n % 2 == 0)
        .and_then(|n| tiff.get(n..))?;
    let count = ifd
        .get(..2)
        .and_then(word)
        .map(usize::from)
        .filter(|&n| n > 0 && n <= 256)?;
    let entries = ifd.get(2..2 + count * 12)?;
    if ifd.get(2 + count * 12..6 + count * 12).and_then(long) != Some(0) {
        return None;
    }
    let mut previous = None;
    let mut orientation = Orientation::Normal;
    for entry in entries.chunks_exact(12) {
        let tag = word(&entry[..2])?;
        if previous.is_some_and(|last| last >= tag) || matches!(tag, 0x014a | 0x0201 | 0x0202) {
            return None;
        }
        previous = Some(tag);
        if tag == 0x0112 {
            if word(&entry[2..4]) != Some(3)
                || long(&entry[4..8]) != Some(1)
                || entry[10..12] != [0, 0]
            {
                return None;
            }
            orientation = Orientation::from_exif(word(&entry[8..10])?)?;
        }
    }
    Some(orientation)
}

struct JpegEnvelope {
    size: (u32, u32),
    exif: Option<(std::ops::Range<usize>, Orientation)>,
}

fn strip_primary_exif(
    encoded: &mut Vec<u8>,
    exif: Option<(std::ops::Range<usize>, Orientation)>,
) -> Orientation {
    // WIC sees no source EXIF and cannot apply the orientation itself.
    let Some((segment, orientation)) = exif else {
        return Orientation::Normal;
    };
    drop(encoded.drain(segment));
    orientation
}

// ITU-T T.81 Annex B: distinguish marker-segment lengths from byte-stuffed
// entropy. Keep one 8-bit baseline frame, one all-component scan, one actual
// EOI at EOF. No progressive/other coding modes, MPF, ICC, XMP, JFXX, CMYK,
// conflicting APP markers, or linked/declared thumbnails. Native validation
// remains authoritative for table codes and actual decoded pixels.
fn jpeg_envelope(bytes: &[u8]) -> Option<JpegEnvelope> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut cursor = 2;
    let mut frame = None;
    let mut exif = None;
    let mut jfif = false;
    let mut restart = None;
    for _ in 0..256 {
        let begin = cursor;
        if bytes.get(cursor) != Some(&0xff) {
            return None;
        }
        while bytes.get(cursor) == Some(&0xff) {
            cursor += 1;
        }
        let marker = *bytes.get(cursor)?;
        cursor += 1;
        let len = usize::from(u16::from_be_bytes(
            bytes.get(cursor..cursor + 2)?.try_into().ok()?,
        ));
        if len < 2 {
            return None;
        }
        let end = cursor.checked_add(len)?;
        let segment = bytes.get(cursor + 2..end)?;
        cursor = end;
        match marker {
            0xe0 if !jfif
                && frame.is_none()
                && segment.len() == 14
                && segment.starts_with(b"JFIF\0\x01")
                && segment[6] <= 2
                && segment[7] <= 2
                && segment[12..14] == [0, 0] =>
            {
                jfif = true;
            }
            0xe1 if exif.is_none() && frame.is_none() => {
                exif = Some((begin..end, primary_exif_orientation(segment)?));
            }
            0xdb | 0xc4 if !segment.is_empty() => {} // quantization/Huffman tables
            0xdd if restart.is_none() && segment.len() == 2 => {
                restart = Some(u16::from_be_bytes(segment.try_into().ok()?));
            }
            0xc0 if frame.is_none() && segment.len() >= 6 && segment[0] == 8 => {
                let height = u32::from(u16::from_be_bytes([segment[1], segment[2]]));
                let width = u32::from(u16::from_be_bytes([segment[3], segment[4]]));
                let components = usize::from(segment[5]);
                if !matches!(components, 1 | 3) || segment.len() != 6 + 3 * components {
                    return None;
                }
                let mut ids = [0u8; 3];
                for (i, part) in segment[6..].chunks_exact(3).enumerate() {
                    if ids[..i].contains(&part[0])
                        || !(1..=4).contains(&(part[1] >> 4))
                        || !(1..=4).contains(&(part[1] & 15))
                        || part[2] > 3
                    {
                        return None;
                    }
                    ids[i] = part[0];
                }
                frame = Some(((width, height), ids, components));
            }
            0xda => {
                let (size, ids, components) = frame?;
                if segment.len() != 4 + 2 * components
                    || usize::from(segment[0]) != components
                    || segment[1 + 2 * components..] != [0, 63, 0]
                {
                    return None;
                }
                for (i, part) in segment[1..1 + 2 * components].chunks_exact(2).enumerate() {
                    if part[0] != ids[i] || part[1] >> 4 > 1 || part[1] & 15 > 1 {
                        return None;
                    }
                }
                let mut data = false;
                let mut next_restart = 0xd0;
                while let Some(&byte) = bytes.get(cursor) {
                    cursor += 1;
                    if byte != 0xff {
                        data = true;
                        continue;
                    }
                    let fill = bytes.get(cursor) == Some(&0xff);
                    while bytes.get(cursor) == Some(&0xff) {
                        cursor += 1;
                    }
                    let marker = *bytes.get(cursor)?;
                    cursor += 1;
                    match marker {
                        0 if !fill => {
                            data = true;
                        }
                        0xd0..=0xd7
                            if restart.unwrap_or(0) > 0 && data && marker == next_restart =>
                        {
                            next_restart = 0xd0 + ((next_restart - 0xd0 + 1) % 8);
                            data = false;
                        }
                        0xd9 if data && cursor == bytes.len() => {
                            return Some(JpegEnvelope { size, exif })
                        }
                        _ => return None,
                    }
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

// SOF2 Compose admission. This checks one complete bounded scan envelope,
// not entropy/table validity. Native decoding remains authoritative.
fn progressive_jpeg_envelope(bytes: &[u8]) -> Option<JpegEnvelope> {
    const UNSEEN: u8 = u8::MAX;
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let (mut cursor, mut frame, mut exif) = (2usize, None, None);
    let (mut jfif, mut restart, mut scans) = (false, None, 0);
    let mut approximation = [[UNSEEN; 64]; 3];
    for _ in 0..256 {
        let begin = cursor;
        if bytes.get(cursor) != Some(&0xff) {
            return None;
        }
        while bytes.get(cursor) == Some(&0xff) {
            cursor += 1;
        }
        let marker = *bytes.get(cursor)?;
        cursor += 1;
        if marker == 0xd9 {
            let (size, _, components) = frame?;
            return (cursor == bytes.len()
                && scans >= 2
                && approximation[..components]
                    .iter()
                    .flatten()
                    .all(|&bit| bit == 0))
            .then_some(JpegEnvelope { size, exif });
        }
        let len = usize::from(u16::from_be_bytes(
            bytes.get(cursor..cursor + 2)?.try_into().ok()?,
        ));
        if len < 2 {
            return None;
        }
        let end = cursor.checked_add(len)?;
        let segment = bytes.get(cursor + 2..end)?;
        cursor = end;
        match marker {
            0xe0 if !jfif
                && frame.is_none()
                && segment.len() == 14
                && segment.starts_with(b"JFIF\0\x01")
                && segment[6] <= 2
                && segment[7] <= 2
                && segment[12..14] == [0, 0] =>
            {
                jfif = true;
            }
            0xe1 if exif.is_none() && frame.is_none() => {
                exif = Some((begin..end, primary_exif_orientation(segment)?));
            }
            // Progressive encoders can redefine Huffman tables between scans.
            0xc4 if !segment.is_empty() => {}
            0xdb if scans == 0 && !segment.is_empty() => {}
            0xdd if scans == 0 && restart.is_none() && segment.len() == 2 => {
                restart = Some(u16::from_be_bytes(segment.try_into().ok()?));
            }
            0xc2 if frame.is_none() && segment.len() >= 6 && segment[0] == 8 => {
                let h = u32::from(u16::from_be_bytes([segment[1], segment[2]]));
                let w = u32::from(u16::from_be_bytes([segment[3], segment[4]]));
                let components = usize::from(segment[5]);
                if !matches!(components, 1 | 3) || segment.len() != 6 + 3 * components {
                    return None;
                }
                let mut ids = [0u8; 3];
                for (i, part) in segment[6..].chunks_exact(3).enumerate() {
                    if ids[..i].contains(&part[0])
                        || !(1..=4).contains(&(part[1] >> 4))
                        || !(1..=4).contains(&(part[1] & 15))
                        || part[2] > 3
                    {
                        return None;
                    }
                    ids[i] = part[0];
                }
                frame = Some(((w, h), ids, components));
            }
            0xda if scans < 32 => {
                let (_, ids, components) = frame?;
                let n = usize::from(*segment.first()?);
                if !(1..=components).contains(&n) || segment.len() != 4 + 2 * n {
                    return None;
                }
                let [first, last, bits] = <[u8; 3]>::try_from(&segment[1 + 2 * n..]).ok()?;
                let (high, low) = (bits >> 4, bits & 15);
                if first > last
                    || last > 63
                    || high > 13
                    || low > 13
                    || (first == 0 && last != 0)
                    || (first != 0 && n != 1)
                    || (high != 0 && low + 1 != high)
                {
                    return None;
                }
                let mut chosen = [false; 3];
                for pair in segment[1..1 + 2 * n].chunks_exact(2) {
                    let (id, tables) = (pair[0], pair[1]);
                    let component = ids[..components].iter().position(|&known| known == id)?;
                    let slots = &mut approximation[component];
                    if chosen[component]
                        || tables >> 4 > 1
                        || tables & 15 > 1
                        || (first != 0 && slots[0] == UNSEEN)
                    {
                        return None;
                    }
                    chosen[component] = true;
                    let band = &mut slots[usize::from(first)..=usize::from(last)];
                    let prior = if high == 0 { UNSEEN } else { high };
                    if !band.iter().all(|&bit| bit == prior) {
                        return None;
                    }
                    band.fill(low);
                }
                scans += 1;
                cursor = progressive_scan_boundary(bytes, cursor, restart.unwrap_or(0))?;
            }
            _ => return None,
        }
    }
    None
}

fn progressive_scan_boundary(bytes: &[u8], mut cursor: usize, restart: u16) -> Option<usize> {
    let (mut data, mut next_restart) = (false, 0xd0);
    while let Some(&byte) = bytes.get(cursor) {
        let begin = cursor;
        cursor += 1;
        if byte != 0xff {
            data = true;
            continue;
        }
        let fill = bytes.get(cursor) == Some(&0xff);
        while bytes.get(cursor) == Some(&0xff) {
            cursor += 1;
        }
        let marker = *bytes.get(cursor)?;
        cursor += 1;
        match marker {
            0 if !fill => {
                data = true;
            }
            0xd0..=0xd7 if restart != 0 && data && marker == next_restart => {
                next_restart = 0xd0 + ((next_restart - 0xd0 + 1) % 8);
                data = false;
            }
            0xc4 | 0xda | 0xd9 if data => return Some(begin),
            _ => return None,
        }
    }
    None
}

/// Only the exact already-authorized Explorer JPEG Compose source can
/// select this entry. Existing baseline permissions still apply to SOF0;
/// SOF2 cannot enter the high-resolution path regardless of those options.
pub(crate) fn normalize_compose_jpeg(
    mut encoded: Vec<u8>,
    allow_baseline_downsample: bool,
) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_ENCODED_JPEG_INPUT {
        return Err(MediaError::InputLimit);
    }
    let Some(JpegEnvelope { size, exif }) = progressive_jpeg_envelope(&encoded) else {
        return normalize_jpeg_for_scope(encoded, allow_baseline_downsample);
    };
    // Never pass over-budget progressive source dimensions to WIC.
    if !raster_fits(size.0, size.1) {
        return Err(MediaError::RasterLimit);
    }
    let orientation = if let Some((segment, orientation)) = exif {
        drop(encoded.drain(segment));
        orientation
    } else {
        Orientation::Normal
    };
    let _apt = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode_frame_prepared(&factory, &encoded, Some(size), |frame| unsafe {
        use windows::Win32::Graphics::Imaging::IWICProgressiveLevelControl;
        let levels: IWICProgressiveLevelControl =
            frame.cast().map_err(|_| MediaError::NativeUnavailable)?;
        let count = levels.GetLevelCount().map_err(|_| MediaError::Decode)?;
        if !(2..=32).contains(&count) {
            return Err(MediaError::Decode);
        }
        let last = count - 1;
        levels
            .SetCurrentLevel(last)
            .map_err(|_| MediaError::Decode)?;
        if levels.GetCurrentLevel().ok() != Some(last) {
            return Err(MediaError::Decode);
        }
        Ok(())
    })?;
    drop(encoded);
    let raster = orient_primary_raster(raster, orientation)?;
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) {
        return Err(MediaError::Encode);
    }
    Ok(NormalizedPng {
        metadata: raster.metadata,
        bytes,
        scaled_jpeg_original: None,
        progressive_jpeg: true,
    })
}

/// Decode only the immutable normalized image already owned by the draft.
/// Call on the preview worker, never during paint or normal draft creation.
pub(crate) fn draft_thumbnail(image: &NormalizedPng) -> Result<Thumbnail, MediaError> {
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode(&factory, image.encoded())?;
    let (source_w, source_h) = (image.metadata.width(), image.metadata.height());
    if (raster.metadata.width(), raster.metadata.height()) != (source_w, source_h) {
        return Err(MediaError::Decode);
    }
    let (width, height) = fitted_size_in(source_w, source_h, 384, 240);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let row = sample_at(y, source_h, height) * raster.stride;
        for x in 0..width {
            let at = (row + 4 * sample_at(x, source_w, width)) as usize;
            let alpha = u32::from(raster.pixels[at + 3]);
            for &channel in &raster.pixels[at..at + 3] {
                // GDI's opaque blit must not expose invisible source RGB.
                pixels.push(((u32::from(channel) * alpha + 236 * (255 - alpha) + 127) / 255) as u8);
            }
            pixels.push(255);
        }
    }
    Ok(Thumbnail {
        width,
        height,
        pixels,
    })
}

/// A separately verified native paste may carry a plain packed DIB instead
/// of registered PNG. Read every supported source pixel; never use preview.
pub(crate) fn normalize_plain_dib(encoded: Vec<u8>) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_INPUT {
        return Err(MediaError::InputLimit);
    }
    let raster = plain_dib_raster(&encoded)?;
    drop(encoded);
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) {
        return Err(MediaError::Encode);
    }
    Ok(NormalizedPng {
        metadata: raster.metadata,
        bytes,
        scaled_jpeg_original: None,
        progressive_jpeg: false,
    })
}

fn plain_dib_raster(bytes: &[u8]) -> Result<Raster, MediaError> {
    let invalid = MediaError::UnsupportedContainer;
    fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
        Some(u16::from_le_bytes(
            bytes.get(offset..offset + 2)?.try_into().ok()?,
        ))
    }
    fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    }
    let header = u32_at(bytes, 0).ok_or(invalid)? as usize;
    if !matches!(header, 40 | 108 | 124) || bytes.len() < header
        || u16_at(bytes, 12) != Some(1) || u32_at(bytes, 16) != Some(0) // BI_RGB
        || u32_at(bytes, 32) != Some(0) || u32_at(bytes, 36) != Some(0)
    // no palette/table
    {
        return Err(invalid);
    }
    if header >= 108
        && ([40, 44, 48, 52]
            .into_iter()
            .any(|a| u32_at(bytes, a) != Some(0))
            || !matches!(u32_at(bytes, 56), Some(0x7352_4742 | 0x5769_6e20)))
    {
        return Err(invalid); // no masks, alpha convention, or calibrated/linked/embedded profiles.
    }
    if header == 124
        && [112, 116, 120]
            .into_iter()
            .any(|a| u32_at(bytes, a) != Some(0))
    {
        return Err(invalid);
    }
    let components = match u16_at(bytes, 14) {
        Some(24) => 3,
        Some(32) => 4,
        _ => return Err(invalid),
    };
    let width = u32::try_from(u32_at(bytes, 4).ok_or(invalid)? as i32).map_err(|_| invalid)?;
    let signed_height = u32_at(bytes, 8).ok_or(invalid)? as i32;
    let height = signed_height.unsigned_abs();
    if width == 0
        || height == 0
        || width > MAX_AXIS
        || height > MAX_AXIS
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(MediaError::RasterLimit);
    }
    let row_bytes = width as usize * components;
    let source_stride = (row_bytes + 3) & !3;
    let size = source_stride * height as usize;
    let declared = u32_at(bytes, 20).ok_or(invalid)? as usize;
    if header + size > MAX_INPUT || (declared != 0 && declared != size) {
        return Err(invalid);
    }
    let source = bytes.get(header..header + size).ok_or(invalid)?;
    let stride = width * 4;
    let mut pixels = Vec::with_capacity((stride * height) as usize);
    for y in 0..height as usize {
        let source_y = if signed_height < 0 {
            y
        } else {
            height as usize - 1 - y
        };
        let start = source_y * source_stride;
        for pixel in source[start..start + row_bytes].chunks_exact(components) {
            pixels.extend_from_slice(&pixel[..3]);
            // The high byte is reserved in an accepted plain 32-bit BI_RGB
            // pixel. Never treat it as an alpha mask or leak a padding byte.
            pixels.push(255);
        }
    }
    let metadata =
        ImageMetadata::new(width, height, ImageFormat::Png).map_err(|_| MediaError::RasterLimit)?;
    Ok(Raster {
        metadata,
        stride,
        pixels,
    })
}

// PNG uses the IEEE CRC-32 over the chunk's four type bytes and data.
const PNG_CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn png_crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc = (crc >> 8) ^ PNG_CRC_TABLE[usize::from((crc as u8) ^ byte)];
    }
    !crc
}

// Verify the envelope and zlib wrapper header, not the DEFLATE bitstream.
// WIC still decodes every pixel. Reject animation and PNG EXIF so a single
// frame cannot silently discard animation or change declared orientation.
fn png_envelope_is_single(bytes: &[u8]) -> bool {
    png_envelope_valid(bytes, false)
}

fn png_envelope_valid(bytes: &[u8], preserve_unprofiled_samples: bool) -> bool {
    let mut at = PNG_SIGNATURE.len();
    let mut idat = false;
    let mut after_idat = false;
    let mut idat_bytes = 0usize;
    let mut zlib_header = [0u8; 2];
    for index in 0..MAX_PNG_CHUNKS {
        let Some(head) = bytes.get(at..at + 8) else {
            return false;
        };
        let n = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(end) = (at + 12).checked_add(n).filter(|&end| end <= bytes.len()) else {
            return false;
        };
        let crc_at = end - 4;
        let expected = u32::from_be_bytes([
            bytes[crc_at],
            bytes[crc_at + 1],
            bytes[crc_at + 2],
            bytes[crc_at + 3],
        ]);
        if png_crc(&bytes[at + 4..crc_at]) != expected {
            return false;
        }
        let tag = &head[4..8];
        if index == 0 && (tag != b"IHDR" || n != 13) {
            return false;
        }
        if preserve_unprofiled_samples {
            // First local scope: 8-bit RGB or straight RGBA only. Refuse
            // color profiles/transfer/HDR, keyed transparency and unknown
            // pixel semantics rather than stripping them and changing color.
            if index == 0 && (bytes[at + 16] != 8 || !matches!(bytes[at + 17], 2 | 6)) {
                return false;
            }
            if !matches!(
                tag,
                b"IHDR" | b"IDAT" | b"IEND" | b"tEXt" | b"iTXt" | b"zTXt" | b"pHYs" | b"tIME"
            ) {
                return false;
            }
        }
        match tag {
            b"IHDR" if index != 0 => return false,
            b"eXIf" | b"acTL" | b"fcTL" | b"fdAT" => return false,
            b"IDAT" => {
                if after_idat {
                    return false;
                }
                idat = true;
                let take = 2usize.saturating_sub(idat_bytes).min(n);
                if take != 0 {
                    zlib_header[idat_bytes..idat_bytes + take]
                        .copy_from_slice(&bytes[at + 8..at + 8 + take]);
                }
                idat_bytes += n;
            }
            b"IEND" => {
                let [cmf, flg] = zlib_header;
                return n == 0
                    && end == bytes.len()
                    && idat_bytes >= 8
                    && cmf & 0x0f == 8
                    && cmf >> 4 <= 7
                    && flg & 0x20 == 0
                    && u16::from_be_bytes(zlib_header) % 31 == 0;
            }
            _ => after_idat |= idat,
        }
        at = end;
    }
    false
}

fn decode(factory: &IWICImagingFactory, encoded: &[u8]) -> Result<Raster, MediaError> {
    decode_frame(factory, encoded, None)
}

fn decode_frame(
    factory: &IWICImagingFactory,
    encoded: &[u8],
    jpeg_size: Option<(u32, u32)>,
) -> Result<Raster, MediaError> {
    decode_frame_prepared(factory, encoded, jpeg_size, |_| Ok(()))
}

fn decode_frame_prepared(
    factory: &IWICImagingFactory,
    encoded: &[u8],
    jpeg_size: Option<(u32, u32)>,
    prepare: impl FnOnce(
        &windows::Win32::Graphics::Imaging::IWICBitmapFrameDecode,
    ) -> Result<(), MediaError>,
) -> Result<Raster, MediaError> {
    unsafe {
        // InitializeFromMemory borrows this slice. All native objects are local,
        // released in reverse order before return, and receive read-only access.
        let source = factory
            .CreateStream()
            .map_err(|_| MediaError::NativeUnavailable)?;
        source
            .InitializeFromMemory(encoded)
            .map_err(|_| MediaError::Decode)?;
        // Select Microsoft's exact decoder, never arbitrate across installed
        // third-party decoders for attacker-controlled signatures.
        let (codec, container) = if jpeg_size.is_some() {
            (&CLSID_WICJpegDecoder, GUID_ContainerFormatJpeg)
        } else {
            (&CLSID_WICPngDecoder, GUID_ContainerFormatPng)
        };
        let decoder: IWICBitmapDecoder = CoCreateInstance(codec, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| MediaError::NativeUnavailable)?;
        decoder
            .Initialize(&source, WICDecodeMetadataCacheOnDemand)
            .map_err(|_| MediaError::Decode)?;
        if decoder.GetContainerFormat().ok() != Some(container)
            || decoder.GetFrameCount().ok() != Some(1)
        {
            return Err(MediaError::Decode);
        }
        let frame = decoder.GetFrame(0).map_err(|_| MediaError::Decode)?;
        let (mut width, mut height) = (0, 0);
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|_| MediaError::Decode)?;
        if jpeg_size.is_some_and(|size| size != (width, height)) {
            return Err(MediaError::Decode);
        }
        if !raster_fits(width, height) {
            return Err(MediaError::RasterLimit);
        }
        let metadata = ImageMetadata::new(width, height, ImageFormat::Png)
            .map_err(|_| MediaError::RasterLimit)?;
        prepare(&frame)?;
        let format = GUID_WICPixelFormat32bppBGRA;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|_| MediaError::NativeUnavailable)?;
        converter
            .Initialize(
                &frame,
                &format,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|_| MediaError::Decode)?;
        if converter.GetPixelFormat().ok() != Some(format) {
            return Err(MediaError::Decode);
        }
        let mut actual = (0, 0);
        converter
            .GetSize(&mut actual.0, &mut actual.1)
            .map_err(|_| MediaError::Decode)?;
        if actual != (width, height) {
            return Err(MediaError::Decode);
        }
        let stride = width * 4;
        let mut pixels = vec![0u8; (stride * height) as usize];
        // Decode the entire validated frame, not a thumb or header probe.
        converter
            .CopyPixels(null(), stride, &mut pixels)
            .map_err(|_| MediaError::Decode)?;
        if jpeg_size.is_some() && pixels.chunks_exact(4).any(|pixel| pixel[3] != 255) {
            return Err(MediaError::Decode);
        }
        Ok(Raster {
            metadata,
            stride,
            pixels,
        })
    }
}

fn bounded_stream(
    factory: &IWICImagingFactory,
    ceiling: usize,
) -> Result<(IStream, IWICStream), MediaError> {
    unsafe {
        let backing = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|_| MediaError::NativeUnavailable)?;
        let region = factory
            .CreateStream()
            .map_err(|_| MediaError::NativeUnavailable)?;
        // Microsoft documents a writable region with its own position and a
        // hard maximum. The encoder only sees the capped region, not backing.
        region
            .InitializeFromIStreamRegion(&backing, 0, ceiling as u64)
            .map_err(|_| MediaError::NativeUnavailable)?;
        Ok((backing, region))
    }
}

fn stream_len(stream: &IStream) -> Result<u64, MediaError> {
    let mut stat = STATSTG::default();
    unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.map_err(|_| MediaError::Encode)?;
    Ok(stat.cbSize)
}

fn encode(factory: &IWICImagingFactory, raster: &Raster) -> Result<Vec<u8>, MediaError> {
    encode_pixels(
        factory,
        LocalCopyFormat::Png,
        (raster.metadata.width(), raster.metadata.height()),
        raster.stride,
        &raster.pixels,
    )
}

fn encode_pixels(
    factory: &IWICImagingFactory,
    format: LocalCopyFormat,
    (width, height): (u32, u32),
    stride: u32,
    pixels: &[u8],
) -> Result<Vec<u8>, MediaError> {
    let (codec, container, pixels_format) = match format {
        LocalCopyFormat::Png => (
            &CLSID_WICPngEncoder,
            GUID_ContainerFormatPng,
            GUID_WICPixelFormat32bppBGRA,
        ),
        LocalCopyFormat::Jpeg => (
            &CLSID_WICJpegEncoder,
            GUID_ContainerFormatJpeg,
            GUID_WICPixelFormat24bppBGR,
        ),
    };
    unsafe {
        let (backing, region) = bounded_stream(factory, MAX_OUTPUT)?;
        {
            let encoder: IWICBitmapEncoder = CoCreateInstance(codec, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| MediaError::NativeUnavailable)?;
            encoder
                .Initialize(&region, WICBitmapEncoderNoCache)
                .map_err(|_| MediaError::Encode)?;
            if encoder.GetContainerFormat().ok() != Some(container) {
                return Err(MediaError::Encode);
            }
            let (mut frame, mut opts) = (None, None);
            encoder
                .CreateNewFrame(&mut frame, &mut opts)
                .map_err(|_| MediaError::Encode)?;
            let frame = frame.ok_or(MediaError::Encode)?;
            if format == LocalCopyFormat::Jpeg {
                // WIC's documented ImageQuality option is a scalar VT_R4.
                // Call before Initialize, fail closed if the option cannot be set.
                let mut name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
                let property = PROPBAG2 {
                    pstrName: PWSTR(name.as_mut_ptr()),
                    vt: VT_R4,
                    ..Default::default()
                };
                let quality = VARIANT::from(0.80f32);
                opts.as_ref()
                    .ok_or(MediaError::Encode)?
                    .Write(1, &property, &quality)
                    .map_err(|_| MediaError::Encode)?;
            }
            frame
                .Initialize(opts.as_ref())
                .map_err(|_| MediaError::Encode)?;
            frame
                .SetSize(width, height)
                .map_err(|_| MediaError::Encode)?;
            let mut assigned = pixels_format;
            frame
                .SetPixelFormat(&mut assigned)
                .map_err(|_| MediaError::Encode)?;
            if assigned != pixels_format {
                return Err(MediaError::Encode);
            }
            // Raw pixels only: no source metadata, profile, or thumbnail.
            frame
                .WritePixels(height, stride, pixels)
                .map_err(|_| MediaError::Encode)?;
            frame.Commit().map_err(|_| MediaError::Encode)?;
            encoder.Commit().map_err(|_| MediaError::Encode)?;
        }
        drop(region);
        let n = stream_len(&backing)?;
        if n == 0 || n > MAX_OUTPUT as u64 {
            return Err(MediaError::OutputLimit);
        }
        let mut bytes = vec![0u8; n as usize];
        let mut read = 0;
        backing
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|_| MediaError::Encode)?;
        if backing.Read(bytes.as_mut_ptr().cast(), n as u32, Some(&mut read)) != S_OK
            || u64::from(read) != n
        {
            return Err(MediaError::Encode);
        }
        Ok(bytes)
    }
}

/// Worker-only offline color sampling from the already-normalized image.
/// Decode exactly once using existing WIC limits. Making many rectangular
/// copies can ask a codec to decode repeatedly; no second raster is allocated.
pub(crate) fn sample_normalized_bgra(
    image: &NormalizedPng,
) -> Result<(ImageMetadata, Vec<[u8; 4]>), MediaError> {
    let encoded = image.encoded();
    if encoded.len() > MAX_OUTPUT {
        return Err(MediaError::InputLimit);
    }
    let declared = image.metadata();
    if declared.format() != ImageFormat::Png
        || !raster_fits(declared.width(), declared.height())
        || !png_envelope_is_single(encoded)
    {
        return Err(MediaError::UnsupportedContainer);
    }
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode(&factory, encoded)?;
    if raster.metadata != declared {
        return Err(MediaError::Decode);
    }

    const SIDE: u32 = 16;
    let columns = declared.width().min(SIDE);
    let rows = declared.height().min(SIDE);
    let at = |i: u32, length: u32, samples: u32| {
        if samples == 1 {
            0
        } else {
            i * (length - 1) / (samples - 1)
        }
    };
    let mut samples = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        let start = at(row, declared.height(), rows) * raster.stride;
        for column in 0..columns {
            let p = (start + at(column, declared.width(), columns) * 4) as usize;
            let sample = raster.pixels.get(p..p + 4).ok_or(MediaError::Decode)?;
            samples.push([sample[0], sample[1], sample[2], sample[3]]);
        }
    }
    Ok((declared, samples))
}

// Independent zlib/PIL fixture. Straight alpha plus an input-only comment.
// Shared only by locally owned tests; this never supplies a user's input.
pub(crate) const PNG_FIXTURE: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f,
    0x8a, 0x00, 0x00, 0x00, 0x1d, 0x74, 0x45, 0x58, 0x74, 0x43, 0x6f, 0x6d, 0x6d, 0x65, 0x6e, 0x74,
    0x00, 0x4c, 0x4f, 0x43, 0x41, 0x4c, 0x2d, 0x50, 0x52, 0x49, 0x56, 0x41, 0x54, 0x45, 0x2d, 0x46,
    0x49, 0x58, 0x54, 0x55, 0x52, 0x45, 0x02, 0x33, 0x4b, 0xc2, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44,
    0x41, 0x54, 0x78, 0x9c, 0x63, 0x10, 0x54, 0x32, 0x76, 0x79, 0xbf, 0x6a, 0xf7, 0x7f, 0x00, 0x0c,
    0x34, 0x03, 0xfe, 0x63, 0x34, 0xf9, 0xa4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

// Owned baseline 3×2 grayscale JPEG for unit and hosted native smoke.
// Encoded independently of Windows/WIC; never used for real input.
pub(crate) const JPEG_FIXTURE: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x02, 0x03, 0x02, 0x02, 0x02, 0x02, 0x02, 0x04, 0x03,
    0x03, 0x02, 0x03, 0x05, 0x04, 0x05, 0x05, 0x05, 0x04, 0x04, 0x04, 0x05, 0x06, 0x07, 0x06, 0x05,
    0x05, 0x07, 0x06, 0x04, 0x04, 0x06, 0x09, 0x06, 0x07, 0x08, 0x08, 0x08, 0x08, 0x08, 0x05, 0x06,
    0x09, 0x0a, 0x09, 0x08, 0x0a, 0x07, 0x08, 0x08, 0x08, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x02,
    0x00, 0x03, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xff, 0xc4, 0x00, 0x1e,
    0x10, 0x00, 0x00, 0x07, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x11, 0x00, 0x21, 0x31, 0xff, 0xda, 0x00, 0x08,
    0x01, 0x01, 0x00, 0x00, 0x3f, 0x00, 0x70, 0x62, 0xfa, 0x0d, 0xf7, 0x27, 0xa5, 0x3d, 0xce, 0x32,
    0xcb, 0xbd, 0xbf, 0x34, 0xcf, 0x21, 0xec, 0x96, 0x36, 0x71, 0x10, 0x35, 0xf9, 0x25, 0xa3, 0xa3,
    0xa2, 0xdb, 0x84, 0xcb, 0xc1, 0x04, 0x9b, 0x35, 0x40, 0xc4, 0x49, 0x24, 0xc3, 0xa3, 0xc2, 0x90,
    0xa0, 0x1e, 0xfe, 0x79, 0xff, 0xd9,
];

// Owned in-memory baseline fixture for unit tests and hosted native smoke.
// One scan, gray luma quadrants or two color bands; no source-sized raster.
pub(crate) fn scaled_jpeg_baseline_fixture(color: bool) -> Vec<u8> {
    fn segment(bytes: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        bytes.extend_from_slice(&[0xff, marker]);
        bytes.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        bytes.extend_from_slice(payload);
    }
    fn bits(bytes: &mut Vec<u8>, byte: &mut u8, used: &mut u32, value: u16, width: u32) {
        for shift in (0..width).rev() {
            *byte = (*byte << 1) | ((value >> shift) & 1) as u8;
            *used += 1;
            if *used == 8 {
                bytes.push(*byte);
                if *byte == 0xff {
                    bytes.push(0);
                }
                *byte = 0;
                *used = 0;
            }
        }
    }
    let (w, h) = if color {
        (4032u16, 3024u16)
    } else {
        (4000, 3360)
    };
    let mut bytes = JPEG_FIXTURE[..20].to_vec(); // SOI plus standard JFIF header
    segment(
        &mut bytes,
        0xe1,
        b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0",
    );
    let mut quantization = [8u8; 65];
    quantization[0] = 0;
    segment(&mut bytes, 0xdb, &quantization);
    let [hh, hl] = h.to_be_bytes();
    let [wh, wl] = w.to_be_bytes();
    let components = if color { 3 } else { 1 };
    // The JFIF Y/Cb/Cr components use equal 1×1 sampling and table 0.
    let frame = [
        8,
        hh,
        hl,
        wh,
        wl,
        components as u8,
        1,
        0x11,
        0,
        2,
        0x11,
        0,
        3,
        0x11,
        0,
    ];
    segment(&mut bytes, 0xc0, &frame[..6 + 3 * components]);
    let mut huffman = [0u8; 47]; // 17+12 DC entries and 17+1 AC entries
    huffman[4] = 12; // categories 0..11, all four-bit DC codes
    for (i, b) in huffman[17..29].iter_mut().enumerate() {
        *b = i as u8;
    }
    huffman[29] = 0x10;
    huffman[30] = 1; // one one-bit AC EOB
    segment(&mut bytes, 0xc4, &huffman);
    if color {
        segment(&mut bytes, 0xda, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    } else {
        segment(&mut bytes, 0xda, &[1, 1, 0, 0, 63, 0]);
    }
    let (mut byte, mut used, mut previous) = (0u8, 0, [0i16; 3]);
    for y in 0..h / 8 {
        for x in 0..w / 8 {
            let right = x >= w / 16;
            let samples = if color {
                if right {
                    [128, 180, 80]
                } else {
                    [128, 80, 180]
                }
            } else {
                [
                    32 + if right { 64 } else { 0 } + if y >= h / 16 { 128 } else { 0 },
                    0,
                    0,
                ]
            };
            for (channel, &pixel) in samples[..components].iter().enumerate() {
                let dc = pixel - 128; // quantized flat-block DC with Q=8
                let diff: i16 = dc - previous[channel];
                previous[channel] = dc;
                let n = diff.unsigned_abs().checked_ilog2().map_or(0, |n| n + 1);
                bits(&mut bytes, &mut byte, &mut used, n as u16, 4);
                let amplitude = if diff < 0 {
                    ((1i16 << n) - 1 + diff) as u16
                } else {
                    diff as u16
                };
                bits(&mut bytes, &mut byte, &mut used, amplitude, n);
                bits(&mut bytes, &mut byte, &mut used, 0, 1);
            }
        }
    }
    if used != 0 {
        let pad = 8 - used;
        bits(&mut bytes, &mut byte, &mut used, (1 << pad) - 1, pad);
    }
    bytes.extend_from_slice(&[0xff, 0xd9]);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    // Owned 16x8 4:4:4 JFIF: one SOF2, initial DC, one AC scan per
    // component, then four Y refinements to Al=0. The blocks have opposite
    // Cb/Cr and a horizontal AC coefficient refined from ±16 to ±31.
    // SOI/JFIF, DQT, SOF2, DHT, eight SOS, then a single terminal EOI.
    const PROGRESSIVE_COLOR: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0xff,
        0xc2, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x10, 0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00,
        0x03, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x10, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xda, 0x00, 0x0c, 0x03,
        0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x57, 0xb1, 0xed, 0xa3, 0x40, 0xf9,
        0x1c, 0xdf, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x01, 0x3f, 0x04, 0x62, 0x3f, 0xff,
        0xda, 0x00, 0x08, 0x01, 0x02, 0x00, 0x01, 0x3f, 0x00, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01,
        0x03, 0x00, 0x01, 0x3f, 0x00, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x01, 0x3f,
        0x43, 0x27, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x01, 0x3f, 0x32, 0x27, 0xff, 0xda,
        0x00, 0x08, 0x01, 0x01, 0x00, 0x01, 0x3f, 0x21, 0x27, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01,
        0x00, 0x01, 0x3f, 0x10, 0x27, 0xff, 0xd9,
    ];

    #[test]
    fn native_small_progressive_jpeg_decodes_full_refined_color_into_png() {
        use windows::Win32::Graphics::Imaging::IWICProgressiveLevelControl;

        // Only this complete owned byte string can reach the test decoder.
        // The existing production gate still refuses SOF2 even with scaling.
        assert_eq!(&PROGRESSIVE_COLOR[..20], &JPEG_FIXTURE[..20]);
        assert_eq!(&PROGRESSIVE_COLOR[89..91], &[0xff, 0xc2]);
        assert_eq!(&PROGRESSIVE_COLOR[260..], &[0xff, 0xd9]);
        assert!(PROGRESSIVE_COLOR.len() <= MAX_ENCODED_JPEG_INPUT);
        assert!(matches!(
            normalize_jpeg_for_scope(PROGRESSIVE_COLOR.to_vec(), true),
            Err(MediaError::UnsupportedContainer)
        ));

        let _apt = Apartment::enter().unwrap();
        let factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let raster = unsafe {
            let source = factory.CreateStream().unwrap();
            source.InitializeFromMemory(PROGRESSIVE_COLOR).unwrap();
            let decoder: IWICBitmapDecoder =
                CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER).unwrap();
            decoder
                .Initialize(&source, WICDecodeMetadataCacheOnDemand)
                .unwrap();
            assert_eq!(
                decoder.GetContainerFormat().ok(),
                Some(GUID_ContainerFormatJpeg)
            );
            assert_eq!(decoder.GetFrameCount().unwrap(), 1);
            let frame = decoder.GetFrame(0).unwrap();
            let (mut width, mut height) = (0, 0);
            frame.GetSize(&mut width, &mut height).unwrap();
            assert_eq!((width, height), (16, 8));
            assert!(raster_fits(width, height));

            // GetLevelCount may wait for all input. Here the in-memory source
            // is complete and 262 bytes; do not iterate or assume levels==scans.
            let progressive: IWICProgressiveLevelControl =
                frame.cast().expect("WIC JPEG progressive frame");
            let count = progressive
                .GetLevelCount()
                .expect("WIC JPEG completed level count");
            assert!(
                (2..=32).contains(&count),
                "WIC JPEG completed level count: {count}"
            );
            let last = count - 1;
            progressive
                .SetCurrentLevel(last)
                .expect("WIC JPEG final level");
            assert_eq!(progressive.GetCurrentLevel().unwrap(), last);

            let format = GUID_WICPixelFormat32bppBGRA;
            let converter = factory.CreateFormatConverter().unwrap();
            converter
                .Initialize(
                    &frame,
                    &format,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .unwrap();
            assert_eq!(converter.GetPixelFormat().ok(), Some(format));
            let stride = width * 4;
            let mut pixels = vec![0; (stride * height) as usize];
            converter
                .CopyPixels(null(), stride, &mut pixels)
                .expect("WIC JPEG final raster");
            let metadata = ImageMetadata::new(width, height, ImageFormat::Png).unwrap();
            Raster {
                metadata,
                stride,
                pixels,
            }
        };

        // The refined horizontal term and opposite chroma are visible in
        // these known BGRA samples; a DC-only preview cannot satisfy them.
        for (x, expected) in [
            (0, [70u8, 134, 228, 255]),
            (7, [0, 48, 142, 255]),
            (8, [193, 117, 34, 255]),
            (15, [255, 203, 120, 255]),
        ] {
            let at = 3 * raster.stride as usize + x * 4;
            let got = &raster.pixels[at..at + 4];
            assert!(
                got.iter()
                    .zip(expected)
                    .all(|(&actual, wanted)| actual.abs_diff(wanted) <= 5),
                "unexpected refined BGRA sample at x={x}: {got:?}"
            );
        }
        assert!(raster.pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));

        let normalized = normalize_compose_jpeg(PROGRESSIVE_COLOR.to_vec(), false).unwrap();
        assert!(normalized.is_progressive_jpeg());
        assert_eq!(normalized.scaled_jpeg_original(), None);
        let png = normalized.encoded();
        assert!(png.len() <= MAX_OUTPUT && png_envelope_is_single(png));
        let roundtrip = decode(&factory, png).unwrap();
        assert_eq!(
            (roundtrip.metadata.width(), roundtrip.metadata.height()),
            (16, 8)
        );
        assert_eq!(roundtrip.pixels, raster.pixels);

        // Skip the level actually present for Y and repeat 2→1 instead of
        // applying the final 1→0 refinement. Reject before any native call.
        let mut repeated = PROGRESSIVE_COLOR.to_vec();
        repeated[258] = 0x21;
        assert!(matches!(
            normalize_compose_jpeg(repeated, false),
            Err(MediaError::UnsupportedContainer)
        ));
    }

    #[test]
    fn native_large_baseline_jpeg_decodes_at_a_bounded_divisor_before_orientation() {
        let encoded = scaled_jpeg_baseline_fixture(false);
        assert!(encoded.len() < 160_000);
        assert!(matches!(
            normalize_jpeg(encoded.clone()),
            Err(MediaError::RasterLimit)
        ));
        let png = normalize_jpeg_for_scope(encoded.clone(), true).unwrap();
        assert_eq!(png.scaled_jpeg_original(), Some((3360, 4000)));
        assert_eq!(
            (png.metadata().width(), png.metadata().height()),
            (840, 1000)
        ); // native /4 then EXIF
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let raster = decode(&factory, png.encoded()).unwrap(); // decode the bounded new PNG only
        assert_eq!(
            (
                raster.metadata.width(),
                raster.metadata.height(),
                raster.stride
            ),
            (840, 1000, 3360)
        );
        assert_eq!(raster.pixels.len(), 840 * 1000 * 4);
        // The four safe interior points check that the full source, not a
        // thumbnail/crop, was sampled and rotated clockwise exactly once.
        for (x, y, gray) in [
            (210, 250, 160u8),
            (630, 250, 32),
            (210, 750, 224),
            (630, 750, 96),
        ] {
            let at = y * raster.stride as usize + x * 4;
            assert!(raster.pixels[at..at + 3]
                .iter()
                .all(|&value| value.abs_diff(gray) <= 3));
            assert_eq!(raster.pixels[at + 3], 255);
        }
        let mut over_limit = encoded;
        let sof = over_limit
            .windows(2)
            .position(|w| w == [0xff, 0xc0])
            .unwrap();
        over_limit[sof + 7..sof + 9].copy_from_slice(&5000u16.to_be_bytes()); // 16.8 MP
        assert!(matches!(
            normalize_jpeg_for_scope(over_limit, true),
            Err(MediaError::RasterLimit)
        ));

        // Immutable local provenance cannot be reinterpreted by a legacy
        // JPEG preset or by a preset that only opted into PNG/Home images.
        use crate::{
            anywhere_question::{Document, DocumentId, VisionSource},
            anywhere_vision::fixture_profile,
        };
        let image = std::sync::Arc::new(png);
        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "SuperPanelJpeg": true,
            "SuperPanelPng": true, "QuestionImage": true,
        }))
        .unwrap();
        let mut next = 0;
        let target = settings
            .super_panel_jpeg_target(&settings.presets[0])
            .unwrap();
        assert!(Document::from_panel_image(
            DocumentId::allocate(&mut next).unwrap(),
            settings.presets[0].clone(),
            target.clone(),
            None,
            image.clone(),
            VisionSource::SuperPanelJpeg
        )
        .is_err());
        settings.presets[0]
            .text_dispatch
            .as_mut()
            .unwrap()
            .super_panel_jpeg_downsample = true;
        let preset = settings.presets[0].clone();
        assert!(Document::from_home_vision(
            DocumentId::allocate(&mut next).unwrap(),
            "图".into(),
            preset.clone(),
            target.clone(),
            image.clone()
        )
        .is_err());
        assert!(Document::from_panel_png(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target.clone(),
            None,
            image.clone()
        )
        .is_err());
        let doc = Document::from_panel_image(
            DocumentId::allocate(&mut next).unwrap(),
            preset,
            target,
            None,
            image,
            VisionSource::SuperPanelJpeg,
        )
        .unwrap();
        assert_eq!(
            doc.scaled_jpeg_scope().as_deref(),
            Some("JPEG 原图（方向校正后）：3360×4000；发送缩小后 PNG：840×1000")
        );
        let mut disk = settings.clone();
        disk.presets[0]
            .text_dispatch
            .as_mut()
            .unwrap()
            .super_panel_jpeg_downsample = false;
        assert!(doc
            .prepare_vision_send(doc.stamp(), "图", &settings, &disk, false)
            .is_err());
    }

    #[test]
    fn native_large_color_jpeg_preserves_bgr_channels_at_bounded_divisor() {
        let encoded = scaled_jpeg_baseline_fixture(true);
        assert!(encoded.len() < 450_000);
        let png = normalize_jpeg_for_scope(encoded, true).unwrap();
        assert_eq!(png.scaled_jpeg_original(), Some((3024, 4032)));
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let raster = decode(&factory, png.encoded()).unwrap();
        assert_eq!(
            (png.metadata().width(), png.metadata().height()),
            (756, 1008)
        );
        assert_eq!(
            (
                raster.metadata.width(),
                raster.metadata.height(),
                raster.stride
            ),
            (756, 1008, 3024)
        );
        // Opposite Cb/Cr bands become top/bottom with EXIF 6. Since the
        // native scaled decoder accepts only Gray8 or BGR24, these colors also
        // distinguish the BGR24 path and detect red/blue swaps.
        for (y, bgr) in [(250, [43u8, 107, 201]), (750, [220, 144, 61])] {
            let at = y * raster.stride as usize + 378 * 4;
            assert!(raster.pixels[at..at + 3]
                .iter()
                .zip(bgr)
                .all(|(&got, want)| got.abs_diff(want) <= 5));
            assert_eq!(raster.pixels[at + 3], 255);
        }
    }

    fn metadata_jpeg(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut fixture = JPEG_FIXTURE[..20].to_vec(); // after the JFIF segment
        fixture.extend_from_slice(&[0xff, marker]);
        fixture.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        fixture.extend_from_slice(payload);
        fixture.extend_from_slice(&JPEG_FIXTURE[20..]);
        fixture
    }

    #[test]
    fn native_baseline_jpeg_orients_primary_image_and_refuses_ambiguous_input() {
        let mut exif =
            b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0".to_vec();
        exif.extend_from_slice(b"fixture-only-source-metadata");
        let one = normalize_jpeg(JPEG_FIXTURE.to_vec()).unwrap();
        let allowed = normalize_jpeg_for_scope(JPEG_FIXTURE.to_vec(), true).unwrap();
        assert!(allowed.scaled_jpeg_original().is_none()); // fitting images never silently scale.
        assert_eq!(one.encoded(), allowed.encoded());
        let with = normalize_jpeg(metadata_jpeg(0xe1, &exif)).unwrap();
        assert_eq!((one.metadata().width(), one.metadata().height()), (3, 2));
        let thumb = draft_thumbnail(&with).unwrap();
        assert_eq!((thumb.width, thumb.height), (3, 2));
        assert_eq!(draft_thumbnail(&one).unwrap().pixels, thumb.pixels);
        assert!(thumb
            .pixels
            .chunks_exact(4)
            .all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2] && pixel[3] == 255));
        assert!(thumb
            .pixels
            .chunks_exact(4)
            .any(|pixel| pixel[0] != thumb.pixels[0]));
        assert!(with.encoded().starts_with(PNG_SIGNATURE));
        assert!(!with
            .encoded()
            .windows(b"fixture-only-source-metadata".len())
            .any(|w| w == b"fixture-only-source-metadata"));

        let duplicated = {
            let mut jpeg = metadata_jpeg(0xe1, &exif);
            let len = exif.len() + 4;
            jpeg.extend_from_within(20..20 + len);
            jpeg[20..].rotate_right(len);
            jpeg
        };
        exif[24] = 6;
        let mirror = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x02\0\0\0\0\0\0";
        for (payload, dims, order) in [
            (exif.as_slice(), (2, 3), [3, 0, 4, 1, 5, 2]), // clockwise LE, D A / E B / F C
            (mirror.as_slice(), (3, 2), [2, 1, 0, 5, 4, 3]), // mirror BE, C B A / F E D
        ] {
            let png = normalize_jpeg(metadata_jpeg(0xe1, payload)).unwrap();
            assert_eq!((png.metadata().width(), png.metadata().height()), dims);
            let oriented = draft_thumbnail(&png).unwrap();
            assert_eq!((oriented.width, oriented.height), dims);
            let expected = order
                .into_iter()
                .flat_map(|i| thumb.pixels[i * 4..i * 4 + 4].iter().copied())
                .collect::<Vec<_>>();
            assert_eq!(oriented.pixels, expected);
            assert!(!png
                .encoded()
                .windows(b"fixture-only-source-metadata".len())
                .any(|w| w == b"fixture-only-source-metadata"));
        }

        exif[24] = 9;
        for rejected in [
            metadata_jpeg(0xe1, &exif),
            duplicated,
            metadata_jpeg(0xe2, b"MPF\0"),
            [JPEG_FIXTURE, JPEG_FIXTURE].concat(),
            [JPEG_FIXTURE, &[0][..]].concat(),
            PNG_FIXTURE.to_vec(),
        ] {
            assert!(matches!(
                normalize_jpeg(rejected),
                Err(MediaError::UnsupportedContainer)
            ));
        }
    }

    #[test]
    fn native_png_preserves_full_pixels_but_drops_original_metadata() {
        let image = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        assert_eq!(
            (image.metadata().width(), image.metadata().height()),
            (2, 1)
        );
        let bytes = image.into_encoded();
        assert!(!bytes
            .windows(b"LOCAL-PRIVATE-FIXTURE".len())
            .any(|b| b == b"LOCAL-PRIVATE-FIXTURE"));
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let raster = decode(&factory, &bytes).unwrap();
        assert_eq!(raster.pixels, [51, 34, 17, 68, 187, 170, 239, 255]);
    }

    #[test]
    fn offline_sampler_reads_packed_bgra_and_never_uses_only_the_header() {
        let mut png = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        let (metadata, samples) = sample_normalized_bgra(&png).unwrap();
        assert_eq!((metadata.width(), metadata.height()), (2, 1));
        assert_eq!(samples, [[51, 34, 17, 68], [187, 170, 239, 255]]);
        png.bytes.truncate(33);
        assert!(matches!(
            sample_normalized_bgra(&png),
            Err(MediaError::UnsupportedContainer)
        ));
    }

    #[test]
    fn offline_sampler_caps_a_real_raster_and_covers_both_axes() {
        let (width, height) = (33i32, 19i32);
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&width.to_le_bytes());
        dib[8..12].copy_from_slice(&(-height).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        for y in 0..height as u8 {
            for x in 0..width as u8 {
                dib.extend_from_slice(&[x, y, x ^ y, 0]);
            }
        }
        let png = normalize_plain_dib(dib).unwrap();
        let (_, samples) = sample_normalized_bgra(&png).unwrap();
        assert_eq!(samples.len(), 256);
        assert_eq!(samples[0], [0, 0, 0, 255]);
        assert_eq!(samples[8 * 16 + 8], [17, 9, 24, 255]);
        assert_eq!(samples[255], [32, 18, 50, 255]);
    }

    #[test]
    fn local_png_copy_keeps_alpha_and_publishes_only_a_new_owned_file() {
        struct OwnedPath(std::path::PathBuf);
        impl Drop for OwnedPath {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let with_chunk = |tag: &[u8; 4], data: &[u8]| {
            let mut input = PNG_FIXTURE[..33].to_vec();
            input.extend_from_slice(&(data.len() as u32).to_be_bytes());
            input.extend_from_slice(tag);
            input.extend_from_slice(data);
            let crc = png_crc(&input[37..]);
            input.extend_from_slice(&crc.to_be_bytes());
            input.extend_from_slice(&PNG_FIXTURE[33..]);
            input
        };
        let profiled = with_chunk(b"gAMA", &45455u32.to_be_bytes());
        assert!(matches!(
            compress_local_png(profiled),
            Err(MediaError::UnsupportedContainer)
        ));
        let mut note = b"Comment\0LOCAL-COMPRESS-OWNED-FIXTURE-".to_vec();
        note.extend_from_slice(&[b'x'; 1536]);
        let input = with_chunk(b"tEXt", &note);
        let input_len = input.len();
        let copy = compress_local_png(input).unwrap();
        assert_eq!(copy.original_bytes, input_len);
        let bytes = copy.smaller.unwrap();
        assert_eq!(bytes.len(), copy.output_bytes);
        assert!(bytes.len() < input_len);
        let marker = b"LOCAL-COMPRESS-OWNED-FIXTURE";
        assert!(!bytes.windows(marker.len()).any(|x| x == marker));
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let decoded = decode(&factory, &bytes).unwrap();
        assert_eq!(
            (decoded.metadata.width(), decoded.metadata.height()),
            (2, 1)
        );
        assert_eq!(decoded.pixels, [51, 34, 17, 68, 187, 170, 239, 255]);

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("qd-local-png-{}-{nonce:x}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let dir = OwnedPath(path);
        let canonical = std::fs::canonicalize(&dir.0).unwrap();
        let exact = canonical.to_str().unwrap();
        let exact = std::path::Path::new(exact.strip_prefix(r"\\?\").unwrap_or(exact));
        let destination = exact.join("new.png");
        let existing = exact.join("untouched.png");
        std::fs::write(&existing, b"unchanged owned file").unwrap();
        use crate::explorer_selection::save_new_local_image;
        assert_eq!(
            save_new_local_image(&destination, LocalCopyFormat::Png, &bytes, || false),
            Ok(false)
        );
        assert!(!destination.exists());
        assert_eq!(
            save_new_local_image(&destination, LocalCopyFormat::Png, &bytes, || true),
            Ok(true)
        );
        assert_eq!(std::fs::read(&destination).unwrap(), bytes);
        assert!(save_new_local_image(&existing, LocalCopyFormat::Png, &bytes, || true).is_err());
        assert_eq!(std::fs::read(&existing).unwrap(), b"unchanged owned file");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn local_jpeg_copy_reencodes_oriented_pixels_and_never_replaces() {
        struct OwnedPath(std::path::PathBuf);
        impl Drop for OwnedPath {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        // Owned IFD0 with an inert ASCII ImageDescription and Orientation 6.
        // Its large description makes the reduction independent of encoder tuning.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
        exif.extend_from_slice(b"\x0e\x01\x02\0\0\x10\0\0\x26\0\0\0");
        exif.extend_from_slice(b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
        exif.extend_from_slice(&[b'Q'; 4095]);
        exif.push(0);
        let mut source = JPEG_FIXTURE[..20].to_vec();
        source.extend_from_slice(&[0xff, 0xe1]);
        source.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        source.extend_from_slice(&exif);
        source.extend_from_slice(&JPEG_FIXTURE[20..]);

        let copy = compress_local_jpeg(source.clone()).unwrap();
        assert!(copy.format == LocalCopyFormat::Jpeg);
        assert_eq!((copy.size, copy.original_bytes), ((2, 3), source.len()));
        let bytes = copy.smaller.unwrap();
        assert_eq!(copy.output_bytes, bytes.len());
        assert!(bytes.len() < source.len());
        let envelope = jpeg_envelope(&bytes).unwrap();
        assert_eq!(envelope.size, (2, 3));
        assert!(envelope.exif.is_none());
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let before = decode_frame(&factory, JPEG_FIXTURE, Some((3, 2))).unwrap();
        let reference = orient_primary_raster(before, Orientation::Rotate90).unwrap();
        let after = decode_frame(&factory, &bytes, Some((2, 3))).unwrap();
        assert!(after
            .pixels
            .chunks_exact(4)
            .zip(reference.pixels.chunks_exact(4))
            .all(|(actual, expected)| actual[0].abs_diff(expected[0]) < 28 && actual[3] == 255));
        // The report constructor is the only path by which encoded bytes
        // become savable, and equal or larger output must expose no bytes.
        for original_bytes in [bytes.len(), bytes.len() - 1] {
            let not_smaller =
                LocalImageCopy::new(LocalCopyFormat::Jpeg, (2, 3), original_bytes, bytes.clone());
            assert!(not_smaller.smaller.is_none());
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("qd-local-jpeg-{}-{nonce:x}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let dir = OwnedPath(path);
        let canonical = std::fs::canonicalize(&dir.0).unwrap();
        let exact = canonical.to_str().unwrap();
        let exact = std::path::Path::new(exact.strip_prefix(r"\\?\").unwrap_or(exact));
        let existing = exact.join("original.JPG");
        let destination = exact.join("copy.JpEg");
        let wrong_extension = exact.join("wrong.png");
        std::fs::write(&existing, &source).unwrap();
        use crate::explorer_selection::save_new_local_image;
        assert!(
            save_new_local_image(&wrong_extension, LocalCopyFormat::Jpeg, &bytes, || true).is_err()
        );
        assert_eq!(
            save_new_local_image(&destination, LocalCopyFormat::Jpeg, &bytes, || false),
            Ok(false)
        );
        assert!(!destination.exists() && !wrong_extension.exists());
        assert_eq!(
            save_new_local_image(&destination, LocalCopyFormat::Jpeg, &bytes, || true),
            Ok(true)
        );
        assert_eq!(std::fs::read(&destination).unwrap(), bytes);
        assert!(save_new_local_image(&existing, LocalCopyFormat::Jpeg, &bytes, || true).is_err());
        assert_eq!(std::fs::read(&existing).unwrap(), source);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn preview_uses_normalized_pixels_and_composites_straight_alpha_only_for_display() {
        let png = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        let original = png.encoded().to_vec();
        let thumbnail = draft_thumbnail(&png).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
        assert_eq!(thumbnail.pixels, [187, 182, 178, 255, 187, 170, 239, 255]);
        assert_eq!(png.encoded(), original.as_slice());
    }

    #[test]
    fn native_region_cannot_expand_the_output_allocation() {
        let _apt = Apartment::enter().unwrap();
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .unwrap();
        let (backing, region) = bounded_stream(&factory, 16).unwrap();
        let sample = [0x5a_u8; 32];
        let mut written = 0;
        unsafe {
            // Independently exercise both size and actual write through the
            // only stream provided to a codec; never make a large allocation.
            let _ = region.SetSize(17);
            assert!(stream_len(&backing).unwrap() <= 16);
            let _ = region.Write(
                sample.as_ptr().cast(),
                sample.len() as u32,
                Some(&mut written),
            );
        }
        assert!(written <= 16 && stream_len(&backing).unwrap() <= 16);
    }

    #[test]
    fn plain_dib_uses_the_full_declared_pixels_not_reserved_bytes_or_row_padding() {
        let make = |signed_height: i32, bits: u16| {
            let mut dib = vec![0u8; 40];
            dib[0..4].copy_from_slice(&40u32.to_le_bytes());
            dib[4..8].copy_from_slice(&1u32.to_le_bytes());
            dib[8..12].copy_from_slice(&signed_height.to_le_bytes());
            dib[12..14].copy_from_slice(&1u16.to_le_bytes());
            dib[14..16].copy_from_slice(&bits.to_le_bytes());
            dib.extend_from_slice(&[1, 2, 3, 99, 4, 5, 6, 98]); // two complete padded rows.
            dib
        };
        let bottom_up = make(2, 24);
        let image = normalize_plain_dib(bottom_up.clone()).unwrap();
        assert_eq!(
            (image.metadata().width(), image.metadata().height()),
            (1, 2)
        );
        let top_down_pixels = plain_dib_raster(&make(-2, 32)).unwrap().pixels;
        assert_eq!(top_down_pixels, [1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(
            plain_dib_raster(&bottom_up).unwrap().pixels,
            [4, 5, 6, 255, 1, 2, 3, 255]
        );
        let mut blocked = bottom_up;
        blocked[16] = 3; // BI_BITFIELDS and its undefined masks are not accepted.
        assert!(matches!(
            plain_dib_raster(&blocked),
            Err(MediaError::UnsupportedContainer)
        ));
        assert!(matches!(
            plain_dib_raster(&make(i32::MIN, 32)),
            Err(MediaError::RasterLimit)
        ));
    }

    #[test]
    fn signatures_metadata_and_incomplete_pixels_cannot_become_a_payload() {
        assert!(matches!(
            normalize_png(vec![0xff, 0xd8, 0xff, 0xd9]),
            Err(MediaError::UnsupportedContainer)
        ));
        assert!(matches!(
            normalize_png(PNG_FIXTURE[..33].to_vec()),
            Err(MediaError::UnsupportedContainer)
        ));
        let mut animated = PNG_FIXTURE.to_vec();
        animated[37..41].copy_from_slice(b"acTL"); // replace tEXt tag in the fixture.
        let animation_len = u32::from_be_bytes(animated[33..37].try_into().unwrap()) as usize;
        let animation_crc_at = 41 + animation_len;
        let animation_crc = png_crc(&animated[37..animation_crc_at]).to_be_bytes();
        animated[animation_crc_at..animation_crc_at + 4].copy_from_slice(&animation_crc);
        assert!(matches!(
            normalize_png(animated),
            Err(MediaError::UnsupportedContainer)
        ));
        assert_eq!(png_crc(b"123456789"), 0xcbf4_3926);
        let mut tampered = PNG_FIXTURE.to_vec();
        let tag = tampered
            .windows(4)
            .position(|part| part == b"IDAT")
            .unwrap();
        let n = u32::from_be_bytes(tampered[tag - 4..tag].try_into().unwrap()) as usize;
        let crc_at = tag + 4 + n;
        tampered[tag + 4] = 0; // Invalid RFC 1950 CMF; the old PNG CRC also no longer matches.
        assert!(matches!(
            normalize_png(tampered.clone()),
            Err(MediaError::UnsupportedContainer)
        ));
        let corrected_crc = png_crc(&tampered[tag..crc_at]).to_be_bytes();
        tampered[crc_at..crc_at + 4].copy_from_slice(&corrected_crc);
        // A matching chunk CRC cannot make the invalid zlib header acceptable.
        assert!(matches!(
            normalize_png(tampered),
            Err(MediaError::UnsupportedContainer)
        ));
    }
}
