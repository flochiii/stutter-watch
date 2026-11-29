//! Portable PNG encoder and incident-card specification.
use anyhow::{Result, ensure};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Encodes tightly-packed RGBA8 pixels into a valid PNG byte stream.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "PNG dimensions must be positive");
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("PNG size overflow"))?;
    ensure!(rgba.len() == expected, "RGBA buffer length mismatch");

    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * (height as usize));
    for row in rgba.chunks_exact(stride) {
        raw.push(0); // Filter type 0: None
        raw.extend_from_slice(row);
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw)?;
    let compressed = encoder.finish()?;

    let mut out = Vec::with_capacity(64 + compressed.len());
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // Bit depth
    ihdr.push(6); // Color type 6: RGBA
    ihdr.push(0); // Compression method
    ihdr.push(0); // Filter method
    ihdr.push(0); // Interlace method: None
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"IDAT", &compressed);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

/// Converts a top-down Win32 BGRA pixel buffer to RGBA in place.
pub fn bgra_to_rgba_in_place(pixels: &mut [u8], force_opaque: bool) {
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
        if force_opaque {
            px[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    #[test]
    fn encodes_valid_png_with_expected_chunks_and_pixels() {
        let rgba = [
            25, 28, 33, 255, 125, 173, 245, 255, 244, 115, 122, 255, 223, 176, 105, 255,
        ];
        let bytes = encode_rgba_png(2, 2, &rgba).unwrap();
        assert_eq!(&bytes[..8], &PNG_SIGNATURE);
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((w, h), (2, 2));
        // Locate IDAT payload and verify round-trip inflate.
        assert_eq!(&bytes[37..41], b"IDAT");
        let idat_len = u32::from_be_bytes(bytes[33..37].try_into().unwrap()) as usize;
        let idat = &bytes[41..41 + idat_len];
        let mut decoded = Vec::new();
        ZlibDecoder::new(idat).read_to_end(&mut decoded).unwrap();
        assert_eq!(
            decoded,
            [
                0, 25, 28, 33, 255, 125, 173, 245, 255, 0, 244, 115, 122, 255, 223, 176, 105, 255,
            ]
        );
        assert_eq!(&bytes[bytes.len() - 8..bytes.len() - 4], b"IEND");
    }

    #[test]
    fn bgra_conversion_swaps_red_and_blue() {
        let mut buf = [33u8, 28, 25, 0];
        bgra_to_rgba_in_place(&mut buf, true);
        assert_eq!(buf, [25, 28, 33, 255]);
    }
}
