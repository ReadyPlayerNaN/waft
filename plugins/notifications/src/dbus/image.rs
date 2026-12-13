//! Raw pixel payload of `image-data` hints and its PNG encoder.
//!
//! Split from `hints.rs`: hint decoding and pixel encoding are separate
//! concerns; only the decoder needs to know about D-Bus value types.

/// Raw pixel payload of the `image-data` hint.
#[derive(Clone, Debug)]
pub struct RawImage {
    pub width: i32,
    pub height: i32,
    pub rowstride: i32,
    pub has_alpha: bool,
    pub bits_per_sample: i32,
    pub channels: i32,
    pub bytes: Vec<u8>,
}

impl RawImage {
    /// Encode the raw pixels as PNG bytes. Returns None for unsupported
    /// formats (anything but 8-bit RGB/RGBA).
    pub fn encode_png(&self) -> Option<Vec<u8>> {
        use png::ColorType;
        if self.bits_per_sample != 8 || self.width <= 0 || self.height <= 0 {
            return None;
        }
        let color_type = match self.channels {
            3 => ColorType::Rgb,
            4 => ColorType::Rgba,
            _ => return None,
        };
        // Copy row by row to honor the rowstride padding.
        let src_row = self.rowstride as usize;
        let dst_row = self.width as usize * self.channels as usize;
        let mut packed = Vec::with_capacity(dst_row * self.height as usize);
        let bytes = &self.bytes;
        for y in 0..self.height as usize {
            let start = y * src_row;
            let end = start + dst_row;
            let row = bytes.get(start..end)?;
            packed.extend_from_slice(row);
        }
        // GDK pixbuf byte order for 4 channels is BGRA; PNG wants RGBA.
        if color_type == ColorType::Rgba {
            let mut i = 0;
            while i + 4 <= packed.len() {
                packed.swap(i, i + 2);
                i += 4;
            }
        }
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = png::Encoder::new(&mut buf, self.width as u32, self.height as u32);
            encoder.set_color(color_type);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().ok()?;
            writer.write_image_data(&packed).ok()?;
        }
        Some(buf.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_raw() -> RawImage {
        // 2x2 BGRA (GDK pixbuf byte order): red, green, blue, white
        RawImage {
            width: 2,
            height: 2,
            rowstride: 8,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            bytes: vec![
                0, 0, 255, 255, 0, 255, 0, 255, //
                255, 0, 0, 255, 255, 255, 255, 255,
            ],
        }
    }

    #[test]
    fn png_encode_survives_rowstride_and_bgra_swap() {
        let raw = sample_raw();
        let png_bytes = raw.encode_png().expect("encode");
        let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
        let mut reader = decoder.read_info().expect("reader");
        let info = reader.info();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        let mut out = vec![0; info.width as usize * info.height as usize * 4];
        reader.next_frame(&mut out).expect("frame");
        // After BGRA->RGBA swap the first pixel is pure red with alpha 255.
        assert_eq!(&out[..8], &[255, 0, 0, 255, 0, 255, 0, 255]);
    }


    #[test]
    fn unsupported_layouts_are_rejected() {
        let mut raw = sample_raw();
        raw.bits_per_sample = 16;
        assert!(raw.encode_png().is_none());
        let mut raw = sample_raw();
        raw.channels = 1;
        assert!(raw.encode_png().is_none());
        let mut raw = sample_raw();
        raw.bytes.truncate(4);
        assert!(raw.encode_png().is_none());
    }
}

