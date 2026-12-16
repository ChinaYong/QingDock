//! Bounded single-image PNG normalization for explicitly prepared Anywhere
//! requests. No file, Clipboard, preset or request sender is called here.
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
    Win32::{
        Foundation::{HGLOBAL, S_OK},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, CLSID_WICPngDecoder, CLSID_WICPngEncoder, GUID_ContainerFormatPng,
            GUID_WICPixelFormat32bppBGRA, IWICBitmapDecoder, IWICBitmapEncoder, IWICImagingFactory,
            IWICPalette, IWICStream,
            WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
            WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, STATFLAG_NONAME,
                STATSTG, STREAM_SEEK_SET, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
                StructuredStorage::CreateStreamOnHGlobal,
            },
        },
    },
};

pub(crate) const MAX_ENCODED_PNG_INPUT: usize = 8 * 1024 * 1024;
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
}

impl NormalizedPng {
    pub(crate) fn metadata(&self) -> ImageMetadata { self.metadata }
    pub(crate) fn encoded(&self) -> &[u8] { &self.bytes }
    #[cfg(test)]
    pub(crate) fn into_encoded(self) -> Vec<u8> { self.bytes }
    #[cfg(test)]
    pub(crate) fn fixture_bytes(&self) -> &[u8] { &self.bytes }
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, MediaError> {
        // Dedicated caller thread. S_FALSE is a balanced successful re-entry;
        // a thread with an incompatible prior COM mode fails closed.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()
            .map_err(|_| MediaError::NativeUnavailable)?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) { unsafe { CoUninitialize() }; }
}

struct Raster {
    metadata: ImageMetadata,
    stride: u32,
    pixels: Vec<u8>,
}

/// Accept only bytes already explicitly acquired by the source worker. The
/// eventual caller checks the model declaration *before* reading/decoding.
pub(crate) fn normalize_png(encoded: Vec<u8>) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_INPUT { return Err(MediaError::InputLimit); }
    if !encoded.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&encoded) {
        return Err(MediaError::UnsupportedContainer);
    }
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|_| MediaError::NativeUnavailable)?;
    let raster = decode(&factory, &encoded)?;
    drop(encoded); // the decoder and its borrowed stream have already gone away.
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) { return Err(MediaError::Encode); }
    Ok(NormalizedPng { metadata: raster.metadata, bytes })
}

/// Decode only the immutable normalized image already owned by the draft.
/// Call on the preview worker, never during paint or normal draft creation.
pub(crate) fn draft_thumbnail(image: &NormalizedPng) -> Result<Thumbnail, MediaError> {
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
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
    Ok(Thumbnail { width, height, pixels })
}

/// A separately verified native paste may carry a plain packed DIB instead
/// of registered PNG. Read every supported source pixel; never use preview.
pub(crate) fn normalize_plain_dib(encoded: Vec<u8>) -> Result<NormalizedPng, MediaError> {
    if encoded.is_empty() || encoded.len() > MAX_INPUT { return Err(MediaError::InputLimit); }
    let raster = plain_dib_raster(&encoded)?;
    drop(encoded);
    let _apartment = Apartment::enter()?;
    let factory: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|_| MediaError::NativeUnavailable)?;
    let bytes = encode(&factory, &raster)?;
    if !bytes.starts_with(PNG_SIGNATURE) || !png_envelope_is_single(&bytes) { return Err(MediaError::Encode); }
    Ok(NormalizedPng { metadata: raster.metadata, bytes })
}

fn plain_dib_raster(bytes: &[u8]) -> Result<Raster, MediaError> {
    let invalid = MediaError::UnsupportedContainer;
    fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
        Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?))
    }
    fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
    }
    let header = u32_at(bytes, 0).ok_or(invalid)? as usize;
    if !matches!(header, 40 | 108 | 124) || bytes.len() < header
        || u16_at(bytes, 12) != Some(1) || u32_at(bytes, 16) != Some(0) // BI_RGB
        || u32_at(bytes, 32) != Some(0) || u32_at(bytes, 36) != Some(0) // no palette/table
    {
        return Err(invalid);
    }
    if header >= 108
        && ([40, 44, 48, 52].into_iter().any(|a| u32_at(bytes, a) != Some(0))
            || !matches!(u32_at(bytes, 56), Some(0x7352_4742 | 0x5769_6e20)))
    {
        return Err(invalid); // no masks, alpha convention, or calibrated/linked/embedded profiles.
    }
    if header == 124 && [112, 116, 120].into_iter().any(|a| u32_at(bytes, a) != Some(0)) {
        return Err(invalid);
    }
    let components = match u16_at(bytes, 14) { Some(24) => 3, Some(32) => 4, _ => return Err(invalid) };
    let width = u32::try_from(u32_at(bytes, 4).ok_or(invalid)? as i32).map_err(|_| invalid)?;
    let signed_height = u32_at(bytes, 8).ok_or(invalid)? as i32;
    let height = signed_height.unsigned_abs();
    if width == 0 || height == 0 || width > MAX_AXIS || height > MAX_AXIS
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(MediaError::RasterLimit);
    }
    let row_bytes = width as usize * components;
    let source_stride = (row_bytes + 3) & !3;
    let size = source_stride * height as usize;
    let declared = u32_at(bytes, 20).ok_or(invalid)? as usize;
    if header + size > MAX_INPUT || (declared != 0 && declared != size) { return Err(invalid); }
    let source = bytes.get(header..header + size).ok_or(invalid)?;
    let stride = width * 4;
    let mut pixels = Vec::with_capacity((stride * height) as usize);
    for y in 0..height as usize {
        let source_y = if signed_height < 0 { y } else { height as usize - 1 - y };
        let start = source_y * source_stride;
        for pixel in source[start..start + row_bytes].chunks_exact(components) {
            pixels.extend_from_slice(&pixel[..3]);
            // The high byte is reserved in an accepted plain 32-bit BI_RGB
            // pixel. Never treat it as an alpha mask or leak a padding byte.
            pixels.push(255);
        }
    }
    let metadata = ImageMetadata::new(width, height, ImageFormat::Png).map_err(|_| MediaError::RasterLimit)?;
    Ok(Raster { metadata, stride, pixels })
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
    let mut at = PNG_SIGNATURE.len();
    let mut idat = false;
    let mut after_idat = false;
    let mut idat_bytes = 0usize;
    let mut zlib_header = [0u8; 2];
    for index in 0..MAX_PNG_CHUNKS {
        let Some(head) = bytes.get(at..at + 8) else { return false; };
        let n = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(end) = (at + 12).checked_add(n).filter(|&end| end <= bytes.len()) else { return false; };
        let crc_at = end - 4;
        let expected = u32::from_be_bytes([bytes[crc_at], bytes[crc_at + 1], bytes[crc_at + 2], bytes[crc_at + 3]]);
        if png_crc(&bytes[at + 4..crc_at]) != expected { return false; }
        let tag = &head[4..8];
        if index == 0 && (tag != b"IHDR" || n != 13) { return false; }
        match tag {
            b"IHDR" if index != 0 => return false,
            b"eXIf" | b"acTL" | b"fcTL" | b"fdAT" => return false,
            b"IDAT" => {
                if after_idat { return false; }
                idat = true;
                let take = 2usize.saturating_sub(idat_bytes).min(n);
                if take != 0 {
                    zlib_header[idat_bytes..idat_bytes + take].copy_from_slice(&bytes[at + 8..at + 8 + take]);
                }
                idat_bytes += n;
            }
            b"IEND" => {
                let [cmf, flg] = zlib_header;
                return n == 0 && end == bytes.len() && idat_bytes >= 8 && cmf & 0x0f == 8
                    && cmf >> 4 <= 7 && flg & 0x20 == 0 && u16::from_be_bytes(zlib_header) % 31 == 0;
            }
            _ => after_idat |= idat,
        }
        at = end;
    }
    false
}

fn decode(factory: &IWICImagingFactory, encoded: &[u8]) -> Result<Raster, MediaError> {
    unsafe {
        // InitializeFromMemory borrows this slice. All native objects are local,
        // released in reverse order before return, and receive read-only access.
        let source = factory.CreateStream().map_err(|_| MediaError::NativeUnavailable)?;
        source.InitializeFromMemory(encoded).map_err(|_| MediaError::Decode)?;
        // Select Microsoft's exact decoder, never arbitrate across installed
        // third-party decoders for attacker-controlled signatures.
        let decoder: IWICBitmapDecoder = CoCreateInstance(&CLSID_WICPngDecoder, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| MediaError::NativeUnavailable)?;
        decoder.Initialize(&source, WICDecodeMetadataCacheOnDemand).map_err(|_| MediaError::Decode)?;
        if decoder.GetContainerFormat().ok() != Some(GUID_ContainerFormatPng)
            || decoder.GetFrameCount().ok() != Some(1)
        {
            return Err(MediaError::Decode);
        }
        let frame = decoder.GetFrame(0).map_err(|_| MediaError::Decode)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height).map_err(|_| MediaError::Decode)?;
        if width == 0 || height == 0 || width > MAX_AXIS || height > MAX_AXIS
            || u64::from(width) * u64::from(height) > MAX_PIXELS
        {
            return Err(MediaError::RasterLimit);
        }
        let metadata = ImageMetadata::new(width, height, ImageFormat::Png).map_err(|_| MediaError::RasterLimit)?;
        let format = GUID_WICPixelFormat32bppBGRA;
        let converter = factory.CreateFormatConverter().map_err(|_| MediaError::NativeUnavailable)?;
        converter.Initialize(&frame, &format, WICBitmapDitherTypeNone, None::<&IWICPalette>,
            0.0, WICBitmapPaletteTypeCustom).map_err(|_| MediaError::Decode)?;
        if converter.GetPixelFormat().ok() != Some(format) { return Err(MediaError::Decode); }
        let mut actual = (0, 0);
        converter.GetSize(&mut actual.0, &mut actual.1).map_err(|_| MediaError::Decode)?;
        if actual != (width, height) { return Err(MediaError::Decode); }
        let stride = width * 4;
        let mut pixels = vec![0u8; (stride * height) as usize];
        // Decode the entire validated frame, not a thumb or header probe.
        converter.CopyPixels(null(), stride, &mut pixels).map_err(|_| MediaError::Decode)?;
        Ok(Raster { metadata, stride, pixels })
    }
}

fn bounded_stream(factory: &IWICImagingFactory, ceiling: usize) -> Result<(IStream, IWICStream), MediaError> {
    unsafe {
        let backing = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(|_| MediaError::NativeUnavailable)?;
        let region = factory.CreateStream().map_err(|_| MediaError::NativeUnavailable)?;
        // Microsoft documents a writable region with its own position and a
        // hard maximum. The encoder only sees the capped region, not backing.
        region.InitializeFromIStreamRegion(&backing, 0, ceiling as u64)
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
    unsafe {
        let (backing, region) = bounded_stream(factory, MAX_OUTPUT)?;
        {
            let encoder: IWICBitmapEncoder = CoCreateInstance(&CLSID_WICPngEncoder, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| MediaError::NativeUnavailable)?;
            encoder.Initialize(&region, WICBitmapEncoderNoCache).map_err(|_| MediaError::Encode)?;
            if encoder.GetContainerFormat().ok() != Some(GUID_ContainerFormatPng) { return Err(MediaError::Encode); }
            let (mut frame, mut opts) = (None, None);
            encoder.CreateNewFrame(&mut frame, &mut opts).map_err(|_| MediaError::Encode)?;
            let frame = frame.ok_or(MediaError::Encode)?;
            frame.Initialize(opts.as_ref()).map_err(|_| MediaError::Encode)?;
            let (width, height) = (raster.metadata.width(), raster.metadata.height());
            frame.SetSize(width, height).map_err(|_| MediaError::Encode)?;
            let format = GUID_WICPixelFormat32bppBGRA;
            let mut assigned = format;
            frame.SetPixelFormat(&mut assigned).map_err(|_| MediaError::Encode)?;
            if assigned != format { return Err(MediaError::Encode); }
            // Write raw pixels, never forward frame metadata, profiles, a
            // source thumbnail, or original compressed blocks. The straight
            // alpha bytes stay part of the new native compressed PNG.
            frame.WritePixels(height, raster.stride, &raster.pixels).map_err(|_| MediaError::Encode)?;
            frame.Commit().map_err(|_| MediaError::Encode)?;
            encoder.Commit().map_err(|_| MediaError::Encode)?;
        }
        drop(region);
        let n = stream_len(&backing)?;
        if n == 0 || n > MAX_OUTPUT as u64 { return Err(MediaError::OutputLimit); }
        let mut bytes = vec![0u8; n as usize];
        let mut read = 0;
        backing.Seek(0, STREAM_SEEK_SET, None).map_err(|_| MediaError::Encode)?;
        if backing.Read(bytes.as_mut_ptr().cast(), n as u32, Some(&mut read)) != S_OK || u64::from(read) != n {
            return Err(MediaError::Encode);
        }
        Ok(bytes)
    }
}

// Independent zlib/PIL fixture. Straight alpha plus an input-only comment.
#[cfg(test)]
pub(crate) const PNG_FIXTURE: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01,
    0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00,
    0x1d, 0x74, 0x45, 0x58, 0x74, 0x43, 0x6f, 0x6d, 0x6d, 0x65, 0x6e, 0x74,
    0x00, 0x4c, 0x4f, 0x43, 0x41, 0x4c, 0x2d, 0x50, 0x52, 0x49, 0x56, 0x41,
    0x54, 0x45, 0x2d, 0x46, 0x49, 0x58, 0x54, 0x55, 0x52, 0x45, 0x02, 0x33,
    0x4b, 0xc2, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c,
    0x63, 0x10, 0x54, 0x32, 0x76, 0x79, 0xbf, 0x6a, 0xf7, 0x7f, 0x00, 0x0c,
    0x34, 0x03, 0xfe, 0x63, 0x34, 0xf9, 0xa4, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_png_preserves_full_pixels_but_drops_original_metadata() {
        let image = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        assert_eq!((image.metadata().width(), image.metadata().height()), (2, 1));
        let bytes = image.into_encoded();
        assert!(!bytes.windows(b"LOCAL-PRIVATE-FIXTURE".len()).any(|b| b == b"LOCAL-PRIVATE-FIXTURE"));
        let _apt = Apartment::enter().unwrap();
        let factory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let raster = decode(&factory, &bytes).unwrap();
        assert_eq!(raster.pixels, [51, 34, 17, 68, 187, 170, 239, 255]);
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
        let factory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let (backing, region) = bounded_stream(&factory, 16).unwrap();
        let sample = [0x5a_u8; 32];
        let mut written = 0;
        unsafe {
            // Independently exercise both size and actual write through the
            // only stream provided to a codec; never make a large allocation.
            let _ = region.SetSize(17);
            assert!(stream_len(&backing).unwrap() <= 16);
            let _ = region.Write(sample.as_ptr().cast(), sample.len() as u32, Some(&mut written));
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
        assert_eq!((image.metadata().width(), image.metadata().height()), (1, 2));
        let top_down_pixels = plain_dib_raster(&make(-2, 32)).unwrap().pixels;
        assert_eq!(top_down_pixels, [1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(plain_dib_raster(&bottom_up).unwrap().pixels, [4, 5, 6, 255, 1, 2, 3, 255]);
        let mut blocked = bottom_up;
        blocked[16] = 3; // BI_BITFIELDS and its undefined masks are not accepted.
        assert!(matches!(plain_dib_raster(&blocked), Err(MediaError::UnsupportedContainer)));
        assert!(matches!(plain_dib_raster(&make(i32::MIN, 32)), Err(MediaError::RasterLimit)));
    }

    #[test]
    fn signatures_metadata_and_incomplete_pixels_cannot_become_a_payload() {
        assert!(matches!(normalize_png(vec![0xff, 0xd8, 0xff, 0xd9]), Err(MediaError::UnsupportedContainer)));
        assert!(matches!(normalize_png(PNG_FIXTURE[..33].to_vec()), Err(MediaError::UnsupportedContainer)));
        let mut animated = PNG_FIXTURE.to_vec();
        animated[37..41].copy_from_slice(b"acTL"); // replace tEXt tag in the fixture.
        let animation_len = u32::from_be_bytes(animated[33..37].try_into().unwrap()) as usize;
        let animation_crc_at = 41 + animation_len;
        let animation_crc = png_crc(&animated[37..animation_crc_at]).to_be_bytes();
        animated[animation_crc_at..animation_crc_at + 4].copy_from_slice(&animation_crc);
        assert!(matches!(normalize_png(animated), Err(MediaError::UnsupportedContainer)));
        assert_eq!(png_crc(b"123456789"), 0xcbf4_3926);
        let mut tampered = PNG_FIXTURE.to_vec();
        let tag = tampered.windows(4).position(|part| part == b"IDAT").unwrap();
        let n = u32::from_be_bytes(tampered[tag - 4..tag].try_into().unwrap()) as usize;
        let crc_at = tag + 4 + n;
        tampered[tag + 4] = 0; // Invalid RFC 1950 CMF; the old PNG CRC also no longer matches.
        assert!(matches!(normalize_png(tampered.clone()), Err(MediaError::UnsupportedContainer)));
        let corrected_crc = png_crc(&tampered[tag..crc_at]).to_be_bytes();
        tampered[crc_at..crc_at + 4].copy_from_slice(&corrected_crc);
        // A matching chunk CRC cannot make the invalid zlib header acceptable.
        assert!(matches!(normalize_png(tampered), Err(MediaError::UnsupportedContainer)));
    }
}
