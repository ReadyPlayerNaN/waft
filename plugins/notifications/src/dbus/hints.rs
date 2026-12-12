use anyhow::Result;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use zvariant::{Array, OwnedValue, Value};

use super::super::types::{NotificationCategory, NotificationUrgency};

/// A simplified representation of a freedesktop notification "hint" value.
///
/// The DBus spec uses a `dict<string, variant>`. In this codebase we avoid exposing
/// raw DBus `Variant` values outside the DBus layer. The DBus server should decode
/// variants into these supported types when possible.
///
/// Unknown or unhandled variants should be ignored by the DBus server rather than
/// leaking DBus-specific types across module boundaries.
#[derive(Clone, Debug)]
pub enum HintValue {
    Bool(bool),
    I32(i32),
    U32(u32),
    String(String),
    Bytes(Vec<u8>),
    /// `image-data` hint per spec: struct (iiibiiay) with raw GDK-pixbuf
    /// style pixels.
    Image(RawImage),
}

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
            let Some(row) = bytes.get(start..end) else {
                return None;
            };
            packed.extend_from_slice(row);
        }
        // GDK pixbuf byte order for 4 channels is BGRA; PNG wants RGBA.
        if color_type == ColorType::Rgba {
            for px in packed.chunks_exact_mut(4) {
                px.swap(0, 2);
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

fn decode_image_struct(value: &zvariant::Structure) -> Option<HintValue> {
    let fields = value.fields();
    log::debug!("[notifications/hints] image struct fields={}", fields.len());
    if fields.len() != 7 {
        return None;
    }
    let int_at = |i: usize| match &fields[i] {
        Value::I32(v) => Some(*v),
        _ => None,
    };
    let width = int_at(0)?;
    let height = int_at(1)?;
    let rowstride = int_at(2)?;
    let Value::Bool(has_alpha) = &fields[3] else {
        return None;
    };
    let bits_per_sample = int_at(4)?;
    let channels = int_at(5)?;
    let bytes = match &fields[6] {
        Value::Array(a) => decode_bytes_array(a)?,
        _ => return None,
    };
    let HintValue::Bytes(bytes) = bytes else {
        return None;
    };
    Some(HintValue::Image(RawImage {
        width,
        height,
        rowstride,
        has_alpha: *has_alpha,
        bits_per_sample,
        channels,
        bytes,
    }))
}

fn decode_bytes_array(a: &Array<'_>) -> Option<HintValue> {
    // Accept `ay` (array of u8). Variant-wrapped elements and small integers
    // are tolerated too - some senders get the wire type wrong.
    let mut bytes: Vec<u8> = Vec::new();
    for item in a.iter() {
        let byte = match item {
            Value::U8(b) => *b,
            Value::Value(inner) => match inner.as_ref() {
                Value::U8(b) => *b,
                _ => return None,
            },
            Value::I32(i) if (0..=255).contains(i) => *i as u8,
            Value::U32(i) if *i <= 255 => *i as u8,
            _ => return None,
        };
        bytes.push(byte);
    }
    if bytes.is_empty() {
        None
    } else {
        Some(HintValue::Bytes(bytes))
    }
}

fn decode_hint_value(v: &OwnedValue) -> Option<HintValue> {
    // Conservative subset of types commonly used in notification hints:
    // - bool, i32/u32, i64/u64, f64, string, bytes (ay).
    //
    // In zvariant v5, `OwnedValue::downcast_ref::<T>()` returns `Result<T, _>`.
    // Container values may come back wrapped in one or more variants.
    let mut val: Value<'_> = match v.downcast_ref::<Value>() {
        Ok(r) => r,
        Err(_) => return None,
    };
    for _ in 0..4 {
        let Value::Value(inner) = &val else {
            break;
        };
        val = inner.as_ref().try_clone().ok()?;
    }

    match val {
        Value::Bool(b) => Some(HintValue::Bool(b)),
        Value::U8(u) => Some(HintValue::U32(u as u32)),
        Value::I16(i) => Some(HintValue::I32(i as i32)),
        Value::I32(i) => Some(HintValue::I32(i)),
        Value::U16(u) => Some(HintValue::U32(u as u32)),
        Value::U32(u) => Some(HintValue::U32(u)),
        // 64-bit integers and doubles are accepted lossily: hint values are
        // advisory metadata and nobody sends meaningful values this wide.
        Value::I64(i) => Some(HintValue::I32(i32::try_from(i).unwrap_or(i32::MAX))),
        Value::U64(u) => Some(HintValue::U32(u32::try_from(u).unwrap_or(u32::MAX))),
        Value::F64(f) => Some(HintValue::I32(f as i32)),
        Value::Str(s) => Some(HintValue::String(s.to_string())),
        Value::Signature(s) => Some(HintValue::String(s.to_string())),
        Value::Array(ref a) => decode_bytes_array(a),
        Value::Structure(ref st) => decode_image_struct(st),
        ref v => {
            log::debug!("[notifications/hints] hint not decoded: {v}");
            None
        }
    }
}

pub fn decode_hints(hints: HashMap<String, OwnedValue>) -> HashMap<String, HintValue> {
    // Best-effort decoding. Unknown/unsupported variants are ignored.
    let mut out = HashMap::new();
    for (k, v) in hints {
        if let Some(h) = decode_hint_value(&v) {
            out.insert(k, h);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct Hints {
    #[allow(dead_code)]
    pub action_icons: bool,
    pub category: Option<NotificationCategory>,
    /// Raw category string preserved for sound policy rule matching.
    pub category_raw: Option<Arc<str>>,
    pub desktop_entry: Option<Arc<str>>,
    pub image_data: Option<RawImage>,
    pub image_path: Option<Arc<str>>,
    pub resident: bool,
    pub sound_file: Option<Arc<str>>,
    pub sound_name: Option<Arc<str>>,
    pub suppress_sound: bool,
    #[allow(dead_code)]
    pub transient: bool,
    pub urgency: NotificationUrgency,
    #[allow(dead_code)]
    pub x: i32,
    #[allow(dead_code)]
    pub y: i32,
}

fn get_bool_hint(hints: &HashMap<String, HintValue>, key: &str) -> bool {
    hints
        .get(key)
        .map(|v| match v {
            HintValue::Bool(b) => *b,
            _ => false,
        })
        .unwrap_or(false)
}

fn get_int_hint(hints: &HashMap<String, HintValue>, key: &str) -> i32 {
    hints
        .get(key)
        .map(|v| match v {
            HintValue::I32(i) => *i,
            _ => 0,
        })
        .unwrap_or(0)
}

fn get_str_hint(hints: &HashMap<String, HintValue>, key: &str) -> Option<Arc<str>> {
    hints.get(key).map(|v| match v {
        HintValue::String(s) => Arc::from(s.clone()),
        _ => Arc::from(""),
    })
}

fn urgency_from_value(urgency: u32) -> NotificationUrgency {
    match urgency {
        0 => NotificationUrgency::Low,
        1 => NotificationUrgency::Normal,
        2 => NotificationUrgency::Critical,
        _ => NotificationUrgency::Normal,
    }
}

fn get_urgency(hints: &HashMap<String, HintValue>) -> NotificationUrgency {
    match hints.get("urgency") {
        Some(HintValue::U32(urgency)) => urgency_from_value(*urgency),
        // Some senders type the hint as i32 even though the spec says byte.
        Some(HintValue::I32(urgency)) if *urgency >= 0 => {
            urgency_from_value(*urgency as u32)
        }
        _ => NotificationUrgency::Normal,
    }
}

fn get_image_hint(hints: &HashMap<String, HintValue>, key: &str) -> Option<RawImage> {
    hints.get(key).and_then(|v| match v {
        HintValue::Image(img) => Some(img.clone()),
        _ => None,
    })
}

impl Default for Hints {
    fn default() -> Self {
        Self {
            action_icons: false,
            category: None,
            category_raw: None,
            desktop_entry: None,
            image_data: None,
            image_path: None,
            resident: false,
            sound_file: None,
            sound_name: None,
            suppress_sound: false,
            transient: false,
            urgency: NotificationUrgency::Normal,
            x: 0,
            y: 0,
        }
    }
}

pub fn parse_hints(hints: &HashMap<String, HintValue>) -> Result<Hints> {
    let category_raw = get_str_hint(hints, "category");
    Ok(Hints {
        action_icons: get_bool_hint(hints, "action-icons"),
        category: category_raw
            .as_ref()
            .map(|s| NotificationCategory::from_str(s))
            .transpose()
            .map_err(anyhow::Error::msg)?,
        category_raw,
        desktop_entry: get_str_hint(hints, "desktop-entry"),
        image_data: get_image_hint(hints, "image-data"),
        image_path: get_str_hint(hints, "image-path"),
        resident: get_bool_hint(hints, "resident"),
        sound_file: get_str_hint(hints, "sound-file"),
        sound_name: get_str_hint(hints, "sound-name"),
        suppress_sound: get_bool_hint(hints, "suppress-sound"),
        transient: get_bool_hint(hints, "transient"),
        urgency: get_urgency(hints),
        x: get_int_hint(hints, "x"),
        y: get_int_hint(hints, "y"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(key: &str, value: Value<'static>) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        map.insert(
            key.to_string(),
            value.try_to_owned().expect("owned value"),
        );
        map
    }

    #[test]
    fn urgency_arrives_as_byte_per_spec() {
        let parsed = parse_hints(&decode_hints(one("urgency", Value::U8(2)))).expect("parse");
        assert_eq!(parsed.urgency, NotificationUrgency::Critical);
    }

    #[test]
    fn urgency_accepts_all_integer_widths() {
        let widths: Vec<Value<'static>> = vec![
            Value::U8(2),
            Value::U16(2),
            Value::U32(2),
            Value::I32(2),
            Value::I64(2),
            Value::U64(2),
        ];
        for value in widths {
            let parsed = parse_hints(&decode_hints(one("urgency", value))).expect("parse");
            assert_eq!(parsed.urgency, NotificationUrgency::Critical);
        }
    }

    #[test]
    fn urgency_defaults_to_normal_without_hint() {
        let parsed = parse_hints(&decode_hints(HashMap::new())).expect("parse");
        assert_eq!(parsed.urgency, NotificationUrgency::Normal);
    }
}

#[cfg(test)]
mod image_tests {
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
    fn image_struct_hint_decodes() {
        let st = zvariant::StructureBuilder::new()
            .add_field(8i32)
            .add_field(8i32)
            .add_field(32i32)
            .add_field(true)
            .add_field(8i32)
            .add_field(4i32)
            .add_field(zvariant::Array::from(vec![Value::U8(1), Value::U8(2)]))
            .build()
            .expect("structure");
        let owned = OwnedValue::try_from(Value::Structure(st)).expect("owned");
        match decode_hint_value(&owned) {
            Some(HintValue::Image(img)) => {
                assert_eq!(img.width, 8);
                assert_eq!(img.channels, 4);
                assert_eq!(img.bytes, vec![1, 2]);
            }
            other => panic!("expected image hint, got {other:?}"),
        }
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

