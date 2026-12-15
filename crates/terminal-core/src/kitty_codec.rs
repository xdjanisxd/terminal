//! Bounded decoder for the direct-data subset of the Kitty graphics protocol.
//!
//! APC framing belongs to the parser; this module receives the bytes between
//! `ESC _` and the APC terminator. File and shared-memory transmissions are
//! deliberately not supported.

use std::io::{Cursor, Read};
use std::sync::Arc;

use base64::Engine as _;
use flate2::read::ZlibDecoder;

pub(crate) const MAX_APC_BYTES: usize = 16 * 1024;
pub(crate) const MAX_TRANSFER_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_IMAGE_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransmitAction {
    TransmitOnly,
    TransmitAndDisplay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PlacementSpec {
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    pub offset_x: Option<u32>,
    pub offset_y: Option<u32>,
    pub placement_id: Option<u32>,
    pub cursor_move: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KittyImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KittyCommand {
    Transmit {
        action: TransmitAction,
        quiet: u8,
        id: Option<u32>,
        image_number: Option<u32>,
        placement: PlacementSpec,
        image: KittyImage,
    },
    Query {
        id: u32,
        feature: Option<u8>,
        quiet: u8,
    },
    Delete {
        id: Option<u32>,
        placement_id: Option<u32>,
        selector: Option<u8>,
        quiet: u8,
    },
    Place {
        id: Option<u32>,
        placement: PlacementSpec,
        quiet: u8,
    },
    Control {
        action: u8,
        id: Option<u32>,
        quiet: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KittyCodecError {
    TooLarge,
    Malformed,
    Unsupported,
    InvalidImage,
}

#[derive(Debug, Clone)]
struct Transfer {
    params: Params,
    payload: Vec<u8>,
}

/// Holds at most one in-flight Kitty chunked image transfer, as required by
/// the protocol's sequencing rules.
#[derive(Debug, Default)]
pub(crate) struct KittyCodec {
    transfer: Option<Transfer>,
}

impl KittyCodec {
    pub fn cancel_transfer(&mut self) {
        self.transfer = None;
    }

    pub fn quiet_level_for_apc(&self, body: &[u8]) -> u8 {
        let current = quiet_level(body);
        let Some(transfer) = self.transfer.as_ref() else {
            return current;
        };
        let Some(rest) = body.strip_prefix(b"G") else {
            return current;
        };
        let header = rest.split(|byte| *byte == b';').next().unwrap_or_default();
        let Ok(params) = Params::parse(header) else {
            return current;
        };
        if params.action.is_none() && !params.non_continuation_key && params.more.is_some() {
            if params.quiet_supplied {
                params.quiet
            } else {
                transfer.params.quiet
            }
        } else {
            current
        }
    }

    pub fn handle_apc(&mut self, body: &[u8]) -> Result<Option<KittyCommand>, KittyCodecError> {
        let result = self.handle_apc_inner(body);
        if result.is_err() {
            self.transfer = None;
        }
        result
    }

    fn handle_apc_inner(&mut self, body: &[u8]) -> Result<Option<KittyCommand>, KittyCodecError> {
        if body.len() > MAX_APC_BYTES {
            self.transfer = None;
            return Err(KittyCodecError::TooLarge);
        }
        let Some(rest) = body.strip_prefix(b"G") else {
            self.transfer = None;
            return Err(KittyCodecError::Malformed);
        };
        let (header, payload) = match rest.iter().position(|b| *b == b';') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &[][..]),
        };
        let params = Params::parse(header)?;

        // Feature queries are observational and explicitly leave transfers in
        // progress untouched. They carry no payload by definition.
        if params.action == Some(b'q') && params.feature.is_some() {
            let Some(id) = params.id else {
                return Err(KittyCodecError::Malformed);
            };
            return Ok(Some(KittyCommand::Query {
                id,
                feature: params.feature,
                quiet: params.quiet,
            }));
        }

        // Continuations are constrained to m and optional q (plus a=f, which
        // is outside this static-image implementation and thus rejected).
        if self.transfer.is_some() {
            let is_continuation = !params.has_transfer_metadata();
            if !is_continuation || params.more.is_none() {
                self.transfer = None;
                return Err(KittyCodecError::Malformed);
            }
            if params.more == Some(true) && payload.len() % 4 != 0 {
                self.transfer = None;
                return Err(KittyCodecError::Malformed);
            }
            let decoded = decode_base64(payload)?;
            let pending = self.transfer.as_mut().expect("checked above");
            if params.quiet_supplied {
                pending.params.quiet = params.quiet;
            }
            if let Err(error) = append_bounded(&mut pending.payload, &decoded) {
                self.transfer = None;
                return Err(error);
            }
            if params.more == Some(true) {
                return Ok(None);
            }
            let completed = self.transfer.take().expect("checked above");
            return self.finish(completed.params, completed.payload).map(Some);
        }

        if params.action == Some(b'q') {
            self.transfer = None;
            let Some(id) = params.id else {
                return Err(KittyCodecError::Malformed);
            };
            return Ok(Some(KittyCommand::Query {
                id,
                feature: params.feature,
                quiet: params.quiet,
            }));
        }
        if params.action == Some(b'd') {
            self.transfer = None;
            return Ok(Some(KittyCommand::Delete {
                id: params.id.or(params.image_number),
                placement_id: params.placement_id,
                selector: params.delete_selector,
                quiet: params.quiet,
            }));
        }
        if params.action == Some(b'p') {
            self.transfer = None;
            return Ok(Some(KittyCommand::Place {
                id: params.id,
                placement: params.placement(),
                quiet: params.quiet,
            }));
        }
        if let Some(action @ (b'a' | b'f' | b'c')) = params.action {
            self.transfer = None;
            return Ok(Some(KittyCommand::Control {
                action,
                id: params.id,
                quiet: params.quiet,
            }));
        }

        if !matches!(params.action, None | Some(b'T') | Some(b't')) {
            self.transfer = None;
            return Err(KittyCodecError::Unsupported);
        }
        if params.medium != b'd' {
            self.transfer = None;
            return Err(KittyCodecError::Unsupported);
        }
        if params.more == Some(true) {
            if payload.is_empty()
                || payload.len() > 4096
                || payload.len() % 4 != 0
                || self.transfer.is_some()
            {
                self.transfer = None;
                return Err(KittyCodecError::Malformed);
            }
            let raw = decode_base64(payload)?;
            if raw.len() > MAX_TRANSFER_BYTES {
                return Err(KittyCodecError::TooLarge);
            }
            self.transfer = Some(Transfer {
                params,
                payload: raw,
            });
            return Ok(None);
        }
        if self.transfer.is_some() {
            self.transfer = None;
            return Err(KittyCodecError::Malformed);
        }
        if payload.len() > 4096 {
            return Err(KittyCodecError::TooLarge);
        }
        let raw = decode_base64(payload)?;
        self.finish(params, raw).map(Some)
    }

    fn finish(
        &mut self,
        params: Params,
        encoded_data: Vec<u8>,
    ) -> Result<KittyCommand, KittyCodecError> {
        if encoded_data.len() > MAX_TRANSFER_BYTES {
            return Err(KittyCodecError::TooLarge);
        }
        let data = if params.compressed {
            let limit = if params.format == 100 {
                MAX_PNG_BYTES
            } else {
                expected_raw_bytes(&params)?
            };
            let decoder = ZlibDecoder::new(encoded_data.as_slice());
            let mut out = Vec::with_capacity(limit.min(64 * 1024));
            decoder
                .take(limit as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| KittyCodecError::InvalidImage)?;
            if out.len() > limit {
                return Err(KittyCodecError::TooLarge);
            }
            out
        } else {
            encoded_data
        };

        let image = match params.format {
            24 | 32 => decode_raw(&params, &data)?,
            100 => decode_png(&data)?,
            _ => return Err(KittyCodecError::Unsupported),
        };
        let action = if params.action == Some(b't') {
            TransmitAction::TransmitOnly
        } else {
            TransmitAction::TransmitAndDisplay
        };
        Ok(KittyCommand::Transmit {
            action,
            quiet: params.quiet,
            id: params.id,
            image_number: params.image_number,
            placement: params.placement(),
            image,
        })
    }
}

fn append_bounded(dst: &mut Vec<u8>, src: &[u8]) -> Result<(), KittyCodecError> {
    if dst
        .len()
        .checked_add(src.len())
        .filter(|n| *n <= MAX_TRANSFER_BYTES)
        .is_none()
    {
        return Err(KittyCodecError::TooLarge);
    }
    dst.extend_from_slice(src);
    Ok(())
}

fn decode_base64(payload: &[u8]) -> Result<Vec<u8>, KittyCodecError> {
    if payload.len() > 4096 {
        return Err(KittyCodecError::TooLarge);
    }
    base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|_| KittyCodecError::Malformed)
}

fn expected_raw_bytes(params: &Params) -> Result<usize, KittyCodecError> {
    let channels = match params.format {
        24 => 3usize,
        32 => 4,
        _ => return Err(KittyCodecError::Unsupported),
    };
    let pixels = checked_pixels(params.width, params.height)?;
    usize::try_from(pixels)
        .ok()
        .and_then(|p| p.checked_mul(channels))
        .ok_or(KittyCodecError::TooLarge)
}

fn checked_pixels(width: u32, height: u32) -> Result<u64, KittyCodecError> {
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or(KittyCodecError::TooLarge)?;
    if width == 0 || height == 0 || pixels > MAX_IMAGE_PIXELS {
        return Err(KittyCodecError::TooLarge);
    }
    Ok(pixels)
}

fn decode_raw(params: &Params, data: &[u8]) -> Result<KittyImage, KittyCodecError> {
    let expected = expected_raw_bytes(params)?;
    if data.len() != expected {
        return Err(KittyCodecError::InvalidImage);
    }
    let rgba_len = usize::try_from(checked_pixels(params.width, params.height)?)
        .ok()
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(KittyCodecError::TooLarge)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(rgba_len)
        .map_err(|_| KittyCodecError::TooLarge)?;
    if params.format == 32 {
        rgba.extend_from_slice(data);
    } else {
        for rgb in data.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Ok(KittyImage {
        width: params.width,
        height: params.height,
        rgba: rgba.into(),
    })
}

fn decode_png(data: &[u8]) -> Result<KittyImage, KittyCodecError> {
    if data.len() > MAX_PNG_BYTES {
        return Err(KittyCodecError::TooLarge);
    }
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|_| KittyCodecError::InvalidImage)?;
    let info = reader.info();
    checked_pixels(info.width, info.height)?;
    let buffer_len = reader.output_buffer_size();
    if buffer_len > MAX_IMAGE_PIXELS as usize * 4 {
        return Err(KittyCodecError::TooLarge);
    }
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(buffer_len)
        .map_err(|_| KittyCodecError::TooLarge)?;
    buffer.resize(buffer_len, 0);
    let frame = reader
        .next_frame(&mut buffer)
        .map_err(|_| KittyCodecError::InvalidImage)?;
    let src = &buffer[..frame.buffer_size()];
    let rgba_len = usize::try_from(checked_pixels(frame.width, frame.height)?)
        .ok()
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(KittyCodecError::TooLarge)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(rgba_len)
        .map_err(|_| KittyCodecError::TooLarge)?;
    match frame.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(src),
        png::ColorType::Rgb => {
            for p in src.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for g in src {
                rgba.extend_from_slice(&[*g, *g, *g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in src.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
        }
        png::ColorType::Indexed => return Err(KittyCodecError::InvalidImage),
    }
    Ok(KittyImage {
        width: frame.width,
        height: frame.height,
        rgba: rgba.into(),
    })
}

#[derive(Debug, Clone, Default)]
struct Params {
    action: Option<u8>,
    format: u32,
    width: u32,
    height: u32,
    id: Option<u32>,
    image_number: Option<u32>,
    placement_id: Option<u32>,
    more: Option<bool>,
    medium: u8,
    compressed: bool,
    columns: Option<u32>,
    rows: Option<u32>,
    offset_x: Option<u32>,
    offset_y: Option<u32>,
    cursor_move: bool,
    delete_selector: Option<u8>,
    feature: Option<u8>,
    quiet: u8,
    quiet_supplied: bool,
    non_continuation_key: bool,
}

impl Params {
    fn parse(header: &[u8]) -> Result<Self, KittyCodecError> {
        let mut p = Self {
            format: 32,
            medium: b'd',
            cursor_move: true,
            ..Self::default()
        };
        let mut seen = [false; 256];
        for field in header.split(|b| *b == b',') {
            if field.is_empty() {
                continue;
            }
            let separator = field
                .iter()
                .position(|b| *b == b'=')
                .ok_or(KittyCodecError::Malformed)?;
            let (key, rest) = field.split_at(separator);
            let value = &rest[1..];
            if key.len() != 1 {
                return Err(KittyCodecError::Malformed);
            }
            if seen[usize::from(key[0])] {
                return Err(KittyCodecError::Malformed);
            }
            seen[usize::from(key[0])] = true;
            match key[0] {
                b'a' => p.action = Some(one(value)?),
                b'f' => p.format = number(value)?,
                b's' => p.width = number(value)?,
                b'v' => p.height = number(value)?,
                b'i' => p.id = Some(number(value)?),
                b'I' => p.image_number = Some(number(value)?),
                b'p' => p.placement_id = Some(number(value)?),
                b'm' => {
                    p.more = Some(match value {
                        b"0" => false,
                        b"1" => true,
                        _ => return Err(KittyCodecError::Malformed),
                    })
                }
                b'q' => {
                    p.quiet_supplied = true;
                    p.quiet = match value {
                        b"0" => 0,
                        b"1" => 1,
                        b"2" => 2,
                        _ => return Err(KittyCodecError::Malformed),
                    }
                }
                b't' => p.medium = one(value)?,
                b'o' => {
                    if value != b"z" {
                        return Err(KittyCodecError::Unsupported);
                    }
                    p.compressed = true;
                }
                b'c' => p.columns = Some(number(value)?),
                b'r' => p.rows = Some(number(value)?),
                b'X' => p.offset_x = Some(number(value)?),
                b'Y' => p.offset_y = Some(number(value)?),
                b'C' => {
                    p.cursor_move = match value {
                        b"0" => true,
                        b"1" => false,
                        _ => return Err(KittyCodecError::Malformed),
                    }
                }
                b'd' => {
                    let selector = one(value)?;
                    if !matches!(selector, b'a' | b'A' | b'i' | b'I' | b'p') {
                        return Err(KittyCodecError::Unsupported);
                    }
                    p.delete_selector = Some(selector);
                }
                b'e' => p.feature = Some(one(value)?),
                // Reject non-default rendering controls we do not implement,
                // rather than reporting a successful but differently cropped image.
                b'x' | b'y' | b'w' | b'h' | b'z' => {
                    if number(value)? != 0 {
                        return Err(KittyCodecError::Unsupported);
                    }
                }
                b'S' | b'O' | b'N' | b'U' | b'P' => {
                    if number(value)? != 0 {
                        return Err(KittyCodecError::Unsupported);
                    }
                }
                _ => return Err(KittyCodecError::Unsupported),
            }
            if key[0] != b'm' && key[0] != b'q' {
                p.non_continuation_key = true;
            }
        }
        if p.id == Some(0)
            || p.placement_id == Some(0)
            || (p.id.is_some() && p.image_number.is_some())
        {
            return Err(KittyCodecError::Malformed);
        }
        if p.action == Some(b'd') {
            match p.delete_selector {
                Some(b'i') if p.id.is_none() => return Err(KittyCodecError::Malformed),
                Some(b'I') if p.image_number.is_none() => {
                    return Err(KittyCodecError::Malformed);
                }
                Some(b'p') if p.placement_id.is_none() => {
                    return Err(KittyCodecError::Malformed);
                }
                _ => {}
            }
        }
        Ok(p)
    }
    fn has_transfer_metadata(&self) -> bool {
        self.non_continuation_key
    }
    fn placement(&self) -> PlacementSpec {
        PlacementSpec {
            columns: self.columns,
            rows: self.rows,
            offset_x: self.offset_x,
            offset_y: self.offset_y,
            placement_id: self.placement_id,
            cursor_move: self.cursor_move,
        }
    }
}

fn one(s: &[u8]) -> Result<u8, KittyCodecError> {
    if s.len() == 1 {
        Ok(s[0])
    } else {
        Err(KittyCodecError::Malformed)
    }
}
fn number(s: &[u8]) -> Result<u32, KittyCodecError> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return Err(KittyCodecError::Malformed);
    }
    let mut n = 0u32;
    for b in s {
        n = n
            .checked_mul(10)
            .and_then(|v| v.checked_add(u32::from(*b - b'0')))
            .ok_or(KittyCodecError::TooLarge)?;
    }
    Ok(n)
}

/// Extracts the response suppression mode even when the rest of the command
/// is malformed, allowing callers to honor `q=2` on error replies.
pub(crate) fn quiet_level(body: &[u8]) -> u8 {
    let Some(rest) = body.strip_prefix(b"G") else {
        return 0;
    };
    let header = rest.split(|b| *b == b';').next().unwrap_or_default();
    for field in header.split(|b| *b == b',') {
        if let Some(value) = field.strip_prefix(b"q=") {
            return match value {
                b"1" => 1,
                b"2" => 2,
                _ => 0,
            };
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn apc(codec: &mut KittyCodec, bytes: &[u8]) -> Result<Option<KittyCommand>, KittyCodecError> {
        codec.handle_apc(bytes)
    }

    #[test]
    fn decodes_rgb_and_rgba_to_rgba_pixels() {
        let mut codec = KittyCodec::default();
        let command = apc(&mut codec, b"Gf=24,s=1,v=1;AQID").unwrap().unwrap();
        let KittyCommand::Transmit {
            image,
            action: TransmitAction::TransmitAndDisplay,
            ..
        } = command
        else {
            panic!("unexpected command");
        };
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(&*image.rgba, &[1, 2, 3, 255]);

        let command = apc(&mut codec, b"Gf=32,s=1,v=1;AQIDBA==").unwrap().unwrap();
        let KittyCommand::Transmit { image, .. } = command else {
            panic!("unexpected command");
        };
        assert_eq!(&*image.rgba, &[1, 2, 3, 4]);
    }

    #[test]
    fn assembles_chunks_and_rejects_interleaving() {
        let mut codec = KittyCodec::default();
        assert!(
            apc(&mut codec, b"Gf=32,s=1,v=1,m=1;AQID")
                .unwrap()
                .is_none()
        );
        assert!(apc(&mut codec, b"Gm=0;BA==").unwrap().is_some());
        assert!(
            apc(&mut codec, b"Gf=32,s=1,v=1,m=1;AQID")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            apc(&mut codec, b"Ga=d,d=a"),
            Err(KittyCodecError::Malformed)
        );
        assert!(codec.transfer.is_none());
    }

    #[test]
    fn decompresses_zlib_rgb_payload() {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&[9, 8, 7]).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap());
        let command_text = format!("Gf=24,s=1,v=1,o=z;{payload}");
        let mut codec = KittyCodec::default();
        let command = codec.handle_apc(command_text.as_bytes()).unwrap().unwrap();
        let KittyCommand::Transmit { image, .. } = command else {
            panic!("unexpected command");
        };
        assert_eq!(&*image.rgba, &[9, 8, 7, 255]);
    }

    #[test]
    fn decodes_png_with_implicit_dimensions() {
        let mut png_data = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_data, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[4, 5, 6])
                .unwrap();
        }
        let payload = base64::engine::general_purpose::STANDARD.encode(png_data);
        let mut codec = KittyCodec::default();
        let command = codec
            .handle_apc(format!("Gf=100;{payload}").as_bytes())
            .unwrap()
            .unwrap();
        let KittyCommand::Transmit { image, .. } = command else {
            panic!("unexpected command");
        };
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(&*image.rgba, &[4, 5, 6, 255]);
    }

    #[test]
    fn parses_query_delete_and_placement_controls() {
        let mut codec = KittyCodec::default();
        assert_eq!(
            apc(&mut codec, b"Ga=q,i=12,e=T").unwrap(),
            Some(KittyCommand::Query {
                id: 12,
                feature: Some(b'T'),
                quiet: 0
            })
        );
        assert_eq!(
            apc(&mut codec, b"Ga=d,d=i,i=12,p=4").unwrap(),
            Some(KittyCommand::Delete {
                id: Some(12),
                placement_id: Some(4),
                selector: Some(b'i'),
                quiet: 0
            })
        );
        assert_eq!(
            apc(&mut codec, b"Ga=p,i=12,c=3,r=2,X=5,Y=6,C=1").unwrap(),
            Some(KittyCommand::Place {
                id: Some(12),
                placement: PlacementSpec {
                    columns: Some(3),
                    rows: Some(2),
                    offset_x: Some(5),
                    offset_y: Some(6),
                    placement_id: None,
                    cursor_move: false
                },
                quiet: 0,
            })
        );
    }

    #[test]
    fn rejects_unsupported_crop_z_order_and_delete_selectors() {
        let mut codec = KittyCodec::default();
        for command in [
            b"Ga=T,f=24,s=1,v=1,x=1;AQID".as_slice(),
            b"Ga=T,f=24,s=1,v=1,z=2;AQID".as_slice(),
            b"Ga=d,d=z".as_slice(),
            b"Ga=d,d=p,i=1".as_slice(),
        ] {
            assert!(matches!(
                codec.handle_apc(command),
                Err(KittyCodecError::Unsupported | KittyCodecError::Malformed)
            ));
        }
    }

    #[test]
    fn enforces_chunk_alignment_and_preserves_quiet_mode() {
        let mut codec = KittyCodec::default();
        assert_eq!(
            apc(&mut codec, b"Gf=32,s=1,v=1,m=1;AQI"),
            Err(KittyCodecError::Malformed)
        );
        assert!(codec.transfer.is_none());
        assert_eq!(quiet_level(b"Ga=T,q=2;bad*payload"), 2);
        let command = apc(&mut codec, b"Gf=32,s=1,v=1,q=1;AQIDBA==")
            .unwrap()
            .unwrap();
        let KittyCommand::Transmit { quiet, .. } = command else {
            panic!("unexpected command");
        };
        assert_eq!(quiet, 1);
    }

    #[test]
    fn feature_query_does_not_abort_pending_transfer() {
        let mut codec = KittyCodec::default();
        assert!(
            apc(&mut codec, b"Gf=32,s=1,v=1,m=1;AQID")
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            apc(&mut codec, b"Ga=q,i=7,e=T").unwrap(),
            Some(KittyCommand::Query {
                id: 7,
                feature: Some(b'T'),
                ..
            })
        ));
        assert!(codec.transfer.is_some());
        assert!(apc(&mut codec, b"Gm=0;BA==").unwrap().is_some());
    }

    #[test]
    fn rejects_bad_base64_oversized_dimensions_and_unknown_medium() {
        let mut codec = KittyCodec::default();
        assert_eq!(
            apc(&mut codec, b"Gf=24,s=1,v=1;not*base64"),
            Err(KittyCodecError::Malformed)
        );
        assert_eq!(
            apc(&mut codec, b"Gf=24,s=4294967295,v=2;AAAA"),
            Err(KittyCodecError::TooLarge)
        );
        assert_eq!(
            apc(&mut codec, b"Gt=f;AAAA"),
            Err(KittyCodecError::Unsupported)
        );
        assert_eq!(
            apc(&mut codec, &vec![b'X'; MAX_APC_BYTES + 1]),
            Err(KittyCodecError::TooLarge)
        );
    }
}
