use crate::{Blend, Color, Image, InvalidSurface, PaintOp, Rect, replay};

/// Failure to replay a pinned Chromium paint stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    /// The requested raster surface is unavailable or outside the supported size.
    Surface(InvalidSurface),
    /// An operation header or its declared length is invalid.
    Malformed { offset: usize },
    /// An operation or one of its parameters is outside the supported subset.
    Unsupported { offset: usize, op: u8 },
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surface(error) => error.fmt(formatter),
            Self::Malformed { offset } => write!(formatter, "malformed paint operation at byte {offset}"),
            Self::Unsupported { offset, op } => write!(formatter, "unsupported paint operation {op} at byte {offset}"),
        }
    }
}
impl std::error::Error for ReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Surface(error) => Some(error), _ => None }
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("operation length was checked"))
}
fn float(bytes: &[u8], offset: usize) -> f32 { f32::from_bits(word(bytes, offset)) }

fn color(bytes: &[u8], offset: usize) -> Option<Color> {
    Color::new(float(bytes, offset), float(bytes, offset + 4), float(bytes, offset + 8), float(bytes, offset + 12))
}
fn rect(bytes: &[u8], offset: usize) -> Option<Rect> {
    let edge = |position| {
        let value = float(bytes, offset + position);
        (value.is_finite() && value.fract() == 0.0 && value >= i32::MIN as f32 && value < 2147483648.0)
            .then_some(value as i32)
    };
    Some(Rect { left: edge(0)?, top: edge(4)?, right: edge(8)?, bottom: edge(12)? })
}
fn blend(value: u8) -> Option<Blend> {
    match value { 1 => Some(Blend::Source), 3 => Some(Blend::SourceOver), _ => None }
}

/// Decodes and replays the supported subset of Chromium 156's x86-64
/// `PaintOpBufferSerializer` output. Every operation is decoded before rastering.
///
/// The supported subset is `Noop`, `Save`, `Restore`, integer `ClipRect` intersection,
/// solid integer `DrawRect` fills using Src or SrcOver, and transparent Src
/// `DrawColor` clears. Paint effects, transforms, non-default stroke/HDR settings, fractional geometry,
/// and unknown operations return an error. The stream must use the ordinary
/// 16-byte-aligned serialization path, not security-constrained serialization.
///
/// # Errors
/// Returns an error for an invalid surface, malformed framing, or unsupported operation.
pub fn replay_serialized(width: u32, height: u32, bytes: &[u8]) -> Result<Image, ReplayError> {
    let mut ops = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        if bytes.len() - offset < 4 { return Err(ReplayError::Malformed { offset }); }
        let header = word(bytes, offset);
        let kind = header as u8;
        let size = (header >> 8) as usize;
        if size < 16 || size % 16 != 0 || size > bytes.len() - offset {
            return Err(ReplayError::Malformed { offset });
        }
        let op = &bytes[offset..offset + size];
        let unsupported = || ReplayError::Unsupported { offset, op: kind };
        let decoded = match kind {
            26 if size == 16 => { offset += size; continue; }
            29 if size == 16 => PaintOp::Save,
            27 if size == 16 => PaintOp::Restore,
            2 if size == 32 => {
                if op[20] != 1 || op[24] > 1 { return Err(unsupported()); }
                PaintOp::ClipRect(rect(op, 4).ok_or_else(unsupported)?)
            }
            8 if size == 32 => {
                if color(op, 4) != Color::new(0.0, 0.0, 0.0, 0.0) || op[20] != 1 { return Err(unsupported()); }
                PaintOp::Clear
            }
            18 if size == 80 => {
                let flags = word(op, 28);
                // Filter quality does not affect a solid fill without a shader or image.
                if flags & !0x7f01 != 0 || float(op, 20) != 0.0 || float(op, 24) != 4.0
                    || float(op, 32) != -1.0 || [36, 40, 44, 48, 52].iter().any(|index| op[*index] != 0) {
                    return Err(unsupported());
                }
                PaintOp::DrawRect { rect: rect(op, 56).ok_or_else(unsupported)?, color: color(op, 4).ok_or_else(unsupported)?,
                    blend: blend(((flags >> 8) & 0x1f) as u8).ok_or_else(unsupported)? }
            }
            _ => return Err(unsupported()),
        };
        ops.push(decoded);
        offset += size;
    }
    replay(width, height, &ops).map_err(ReplayError::Surface)
}
