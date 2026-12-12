use std::fmt;

const FRAME_SAMPLES: usize = 960;
const MAX_PACKET_BYTES: usize = 1275;

#[derive(Debug)]
/// A rejected Opus configuration, PCM frame or encoder operation.
pub enum OpusEncodeError {
    UnsupportedChannelCount,
    InvalidBitrate,
    InvalidFrame,
    Codec(ruopus::EncodeError),
}

impl fmt::Display for OpusEncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedChannelCount => formatter.write_str("Opus encoding requires mono or stereo"),
            Self::InvalidBitrate => formatter.write_str("Opus bitrate must be between 500 and 512000 bits per second"),
            Self::InvalidFrame => formatter.write_str("expected 20 ms of finite, normalized 48 kHz PCM"),
            Self::Codec(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for OpusEncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Codec(error) => Some(error),
            _ => None,
        }
    }
}

/// Encodes 48 kHz mono or stereo, one 20 ms interleaved frame at a time.
pub struct OpusEncoder(ruopus::OpusEncoder);

impl fmt::Debug for OpusEncoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("OpusEncoder")
            .field("channels", &self.0.channels())
            .field("bitrate", &self.0.bitrate())
            .finish()
    }
}

impl OpusEncoder {
    /// Opens a variable-bitrate encoder. The bitrate applies to the whole stream.
    pub fn try_new(channels: u16, bitrate: u32) -> Result<Self, OpusEncodeError> {
        if !matches!(channels, 1 | 2) {
            return Err(OpusEncodeError::UnsupportedChannelCount);
        }
        if !(500..=512_000).contains(&bitrate) {
            return Err(OpusEncodeError::InvalidBitrate);
        }
        let mut encoder = ruopus::OpusEncoder::new(usize::from(channels));
        encoder.set_bitrate(Some(bitrate));
        Ok(Self(encoder))
    }

    /// Encodes one frame. The returned bytes are an Opus packet.
    pub fn encode(&mut self, samples: &[f32]) -> Result<Vec<u8>, OpusEncodeError> {
        if samples.len() != FRAME_SAMPLES * self.0.channels() ||
            samples.iter().any(|sample| !(-1.0..=1.0).contains(sample))
        {
            return Err(OpusEncodeError::InvalidFrame);
        }
        self.0.encode_auto(samples, MAX_PACKET_BYTES).map_err(OpusEncodeError::Codec)
    }

    /// Discards cross-frame encoder history and keeps the stream configuration.
    pub fn reset(&mut self) {
        self.0.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_incomplete_frame_and_resets_encoder_history() {
        let mut encoder = OpusEncoder::try_new(1, 32000).unwrap();
        let mut pcm = [0.0; FRAME_SAMPLES];
        pcm[64] = 0.5;
        assert!(matches!(encoder.encode(&pcm[..959]), Err(OpusEncodeError::InvalidFrame)));
        let first = encoder.encode(&pcm).unwrap();
        assert!(!first.is_empty());
        encoder.encode(&pcm).unwrap();
        encoder.reset();
        assert_eq!(encoder.encode(&pcm).unwrap(), first);
    }
}
