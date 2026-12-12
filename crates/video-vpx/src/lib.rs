#![forbid(unsafe_code)]

use oxideav_vp8::Vp8DecoderState;
use oxideav_vp9::{ColorConfig, RefFrameState, Vp9SequenceDecoder, parse_uncompressed_header_with_refs, split_superframe};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Codec {
    Vp8,
    Vp9,
}

/// Tightly packed, top-down Y, U and V sample planes in that order.
#[derive(Debug, Eq, PartialEq)]
pub enum Planes {
    EightBit([Vec<u8>; 3]),
    HighBitDepth([Vec<u16>; 3]),
}

#[derive(Debug, Eq, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub subsampling_x: bool,
    pub subsampling_y: bool,
    pub planes: Planes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    InvalidBitstream,
    FrameTooLarge,
    ResetRequired,
}

#[derive(Default)]
struct Vp9 {
    decoder: Vp9SequenceDecoder,
    dimensions: [(u32, u32); 8],
    color: Option<ColorConfig>,
}

impl Vp9 {
    fn decode(&mut self, packet: &[u8], max_pixels: u32) -> Result<Vec<Frame>, DecodeError> {
        let mut decoded = Vec::new();
        for frame in split_superframe(packet) {
            let refs = self.color.map(|color_config| RefFrameState {
                ref_dims: &self.dimensions,
                color_config,
            });
            let header = parse_uncompressed_header_with_refs(frame, refs)
                .map_err(|_| DecodeError::InvalidBitstream)?;
            let dimensions = (header.frame_width, header.frame_height);
            if !header.show_existing_frame
                && u64::from(dimensions.0) * u64::from(dimensions.1) > u64::from(max_pixels)
            {
                return Err(DecodeError::FrameTooLarge);
            }
            let image = self.decoder.push_frame(frame).map_err(|_| DecodeError::InvalidBitstream)?;
            if !header.show_existing_frame {
                self.color = Some(header.color_config);
                for (index, slot) in self.dimensions.iter_mut().enumerate() {
                    if header.refresh_frame_flags & (1 << index) != 0 {
                        *slot = dimensions;
                    }
                }
            }
            if let Some(image) = image {
                let samples = [image.y, image.u, image.v];
                let planes = if image.bit_depth == 8 {
                    Planes::EightBit(samples.map(|plane| plane.into_iter().map(|v| v as u8).collect()))
                } else {
                    Planes::HighBitDepth(samples)
                };
                decoded.push(Frame {
                    width: image.width,
                    height: image.height,
                    bit_depth: image.bit_depth,
                    subsampling_x: image.subsampling_x,
                    subsampling_y: image.subsampling_y,
                    planes,
                });
            }
        }
        Ok(decoded)
    }
}

enum State {
    Vp8(Box<Vp8DecoderState>),
    Vp9(Box<Vp9>),
}

/// Stateful elementary-stream decoder. Use one instance per stream.
pub struct Decoder {
    codec: Codec,
    max_pixels: u32,
    state: Option<State>,
}

impl Decoder {
    /// Bound the number of luma samples in each coded frame.
    pub fn new(codec: Codec, max_pixels: u32) -> Self {
        let mut decoder = Self { codec, max_pixels, state: None };
        decoder.reset();
        decoder
    }

    /// Drop all reference frames and begin again at a key frame.
    pub fn reset(&mut self) {
        self.state = Some(match self.codec {
            Codec::Vp8 => State::Vp8(Box::new(Vp8DecoderState::new().with_max_pixels_per_frame(self.max_pixels.into()))),
            Codec::Vp9 => State::Vp9(Box::default()),
        });
    }

    /// Decode one VP8 frame or one VP9 packet, including a superframe.
    /// Hidden frames update references and produce no output. On failure, call
    /// reset and resume at a key frame before submitting any more packets.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        let state = self.state.as_mut().ok_or(DecodeError::ResetRequired)?;
        let result = if packet.is_empty() {
            Err(DecodeError::InvalidBitstream)
        } else {
            match state {
                State::Vp8(state) => decode_vp8(state, packet, self.max_pixels),
                State::Vp9(state) => state.decode(packet, self.max_pixels),
            }
        };
        if result.is_err() {
            self.state = None;
        }
        result
    }
}

fn decode_vp8(state: &mut Vp8DecoderState, packet: &[u8], max_pixels: u32) -> Result<Vec<Frame>, DecodeError> {
    let header = oxideav_vp8::Vp8FrameHeader::parse(packet).map_err(|_| DecodeError::InvalidBitstream)?;
    if let (Some(width), Some(height)) = (header.width, header.height) {
        if u32::from(width) * u32::from(height) > max_pixels {
            return Err(DecodeError::FrameTooLarge);
        }
    }
    let image = state.decode_frame(packet).map_err(|_| DecodeError::InvalidBitstream)?;
    if !header.show_frame {
        return Ok(Vec::new());
    }
    Ok(vec![Frame {
        width: image.width,
        height: image.height,
        bit_depth: 8,
        subsampling_x: true,
        subsampling_y: true,
        planes: Planes::EightBit([image.y, image.u, image.v]),
    }])
}
