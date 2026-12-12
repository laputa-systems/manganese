#![forbid(unsafe_code)]

use std::fmt;
use std::num::NonZeroU32;

/// Limits and output options for an AV1 sequence.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub max_pixels: NonZeroU32,
    pub operating_point: u8,
    pub apply_grain: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidInput,
    FrameTooLarge,
    OutOfMemory,
    UnsupportedStream,
    ResetRequired,
    Decode,
}

impl fmt::Display for Error {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(match self {
            Self::InvalidInput => "invalid AV1 input or decoder configuration",
            Self::FrameTooLarge => "AV1 frame exceeds the configured pixel limit",
            Self::OutOfMemory => "AV1 decoder allocation failed",
            Self::UnsupportedStream => "unsupported AV1 stream",
            Self::ResetRequired => "reset the AV1 decoder after a decode error",
            Self::Decode => "AV1 decoder failed",
        })
    }
}

impl std::error::Error for Error {}

impl From<rav1d::Rav1dError> for Error {
    fn from(error: rav1d::Rav1dError) -> Self {
        use rav1d::Rav1dError;
        match error {
            Rav1dError::InvalidArgument => Self::InvalidInput,
            Rav1dError::OutOfRange => Self::FrameTooLarge,
            Rav1dError::OutOfMemory => Self::OutOfMemory,
            Rav1dError::UnsupportedBitstream => Self::UnsupportedStream,
            _ => Self::Decode,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelLayout {
    I400,
    I420,
    I422,
    I444,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Component {
    Y,
    U,
    V,
}

/// A visible plane as borrowed rows, skipping padding. High-bit-depth samples use native-endian u16.
#[derive(Clone, Debug)]
pub struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    row_bytes: usize,
    height: usize,
}

impl<'a> Plane<'a> {
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &'a [u8]> + '_ {
        self.data.chunks(self.stride).take(self.height).map(|row| &row[..self.row_bytes])
    }
}

/// An owned decoded picture. Its storage remains valid after decoding resumes or the decoder closes.
#[derive(Clone, Debug)]
pub struct Frame(rav1d::Picture);

impl Frame {
    pub fn width(&self) -> u32 {
        self.0.width()
    }

    pub fn height(&self) -> u32 {
        self.0.height()
    }

    pub fn timestamp(&self) -> Option<i64> {
        self.0.timestamp()
    }

    pub fn duration(&self) -> i64 {
        self.0.duration()
    }

    pub fn bit_depth(&self) -> u8 {
        self.0.bits_per_component().expect("AV1 specifies 8-, 10-, and 12-bit samples").0
    }

    pub fn layout(&self) -> PixelLayout {
        match self.0.pixel_layout() {
            rav1d::PixelLayout::I400 => PixelLayout::I400,
            rav1d::PixelLayout::I420 => PixelLayout::I420,
            rav1d::PixelLayout::I422 => PixelLayout::I422,
            rav1d::PixelLayout::I444 => PixelLayout::I444,
        }
    }

    pub fn plane(&self, component: Component) -> Option<Plane<'_>> {
        use rav1d::PlanarImageComponent;
        let (width, height) = (self.width(), self.height());
        let (width, height) = match (component, self.layout()) {
            (Component::Y, _) | (_, PixelLayout::I444) => (width, height),
            (_, PixelLayout::I400) => return None,
            (_, PixelLayout::I420) => (width.div_ceil(2), height.div_ceil(2)),
            (_, PixelLayout::I422) => (width.div_ceil(2), height),
        };
        let component = match component {
            Component::Y => PlanarImageComponent::Y,
            Component::U => PlanarImageComponent::U,
            Component::V => PlanarImageComponent::V,
        };
        let bytes_per_sample = if self.bit_depth() == 8 { 1 } else { 2 };
        Some(Plane {
            data: self.0.plane(component),
            stride: self.0.stride(component) as usize,
            row_bytes: width as usize * bytes_per_sample,
            height: height as usize,
        })
    }
}

/// Decodes AV1 low-overhead OBU packets in one thread and emits display-order frames.
pub struct Decoder {
    config: Config,
    backend: Option<rav1d::Decoder>,
}

impl fmt::Debug for Decoder {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.debug_struct("Decoder")
            .field("config", &self.config)
            .field("reset_required", &self.backend.is_none())
            .finish()
    }
}

impl Decoder {
    pub fn new(config: Config) -> Result<Self, Error> {
        if config.operating_point > 31 {
            return Err(Error::InvalidInput);
        }
        let mut decoder = Self { config, backend: None };
        decoder.reset()?;
        Ok(decoder)
    }

    /// Submit a packet containing complete OBUs. Frames already emitted remain valid on error.
    /// Timestamp and duration use caller-defined units. `i64::MIN` represents an absent timestamp.
    /// Reset the decoder after an error before submitting a new sequence.
    pub fn decode(
        &mut self,
        packet: Box<[u8]>,
        timestamp: Option<i64>,
        duration: Option<i64>,
        mut output: impl FnMut(Frame),
    ) -> Result<(), Error> {
        let mut backend = self.backend.take().ok_or(Error::ResetRequired)?;
        let mut status = backend.send_data(packet, None, timestamp, duration);
        while status == Err(rav1d::Rav1dError::TryAgain) {
            output(Frame(backend.get_picture()?));
            status = backend.send_pending_data();
        }
        status?;
        drain(&mut backend, output)?;
        self.backend = Some(backend);
        Ok(())
    }

    /// Emit any remaining display frames at the end of a sequence.
    pub fn drain(&mut self, output: impl FnMut(Frame)) -> Result<(), Error> {
        let mut backend = self.backend.take().ok_or(Error::ResetRequired)?;
        drain(&mut backend, output)?;
        self.backend = Some(backend);
        Ok(())
    }

    /// Discard references and queued data, then accept a new sequence header and key frame.
    pub fn reset(&mut self) -> Result<(), Error> {
        let mut settings = rav1d::Settings::new();
        settings.set_n_threads(1);
        settings.set_max_frame_delay(1);
        settings.set_all_layers(false);
        settings.set_operating_point(self.config.operating_point);
        settings.set_apply_grain(self.config.apply_grain);
        settings.set_frame_size_limit(self.config.max_pixels.get());
        self.backend = Some(rav1d::Decoder::with_settings(&settings)?);
        Ok(())
    }
}

fn drain(backend: &mut rav1d::Decoder, mut output: impl FnMut(Frame)) -> Result<(), Error> {
    loop {
        match backend.get_picture() {
            Ok(frame) => output(Frame(frame)),
            Err(rav1d::Rav1dError::TryAgain) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Decoder, Error};
    use std::num::NonZeroU32;

    #[test]
    fn error_requires_reset_before_the_next_packet() {
        let mut decoder = Decoder::new(Config {
            max_pixels: NonZeroU32::new(1 << 20).unwrap(),
            operating_point: 0,
            apply_grain: true,
        }).unwrap();
        let decode = |decoder: &mut Decoder, packet: &[u8]| {
            decoder.decode(packet.into(), None, None, |_| panic!("unexpected picture"))
        };
        assert_eq!(decode(&mut decoder, &[0x0a, 0x40]), Err(Error::InvalidInput));
        assert_eq!(decode(&mut decoder, &[0x12, 0x00]), Err(Error::ResetRequired));
        assert_eq!(decoder.reset(), Ok(()));
        assert_eq!(decode(&mut decoder, &[0x12, 0x00]), Ok(()));
    }
}
