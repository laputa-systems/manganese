mod opus;

use rusty_aac::AacDecoder;
use symphonia_bundle_flac::FlacDecoder;
use symphonia_bundle_mp3::MpaDecoder;
use symphonia_codec_opus::OpusDecoder;
use symphonia_codec_pcm::PcmDecoder;
use symphonia_codec_vorbis::VorbisDecoder;

#[doc(inline)]
pub use symphonia_core::audio::{Channels, Position};
#[doc(inline)]
pub use symphonia_core::codecs::audio::{AudioCodecParameters, well_known};
#[doc(inline)]
pub use symphonia_core::packet::PacketRef;
#[doc(inline)]
pub use symphonia_core::units::{Duration, Timestamp};
#[doc(inline)]
pub use opus::{OpusEncodeError, OpusEncoder};

use symphonia_core::audio::GenericAudioBufferRef;
use symphonia_core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use well_known::*;

#[derive(Debug)]
/// A track configuration or packet that the selected decoder could not process.
pub enum DecodeError {
    Unsupported,
    Symphonia(symphonia_core::errors::Error),
    Aac(rusty_aac::Error),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => formatter.write_str("unsupported audio configuration"),
            Self::Symphonia(error) => error.fmt(formatter),
            Self::Aac(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unsupported => None,
            Self::Symphonia(error) => Some(error),
            Self::Aac(error) => Some(error),
        }
    }
}

/// Native-rate PCM in frame order, with interleaved channels.
#[derive(Debug)]
pub struct Pcm {
    pub sample_rate: u32,
    pub channels: Channels,
    pub samples: Vec<f32>,
}

enum Backend {
    Symphonia(Box<dyn AudioDecoder>),
    Aac { decoder: Box<AacDecoder>, config: Option<Box<[u8]>> },
}

/// Stateful packet decoder for one track. Callers own demuxing, scheduling and resampling.
pub struct Decoder(Backend);

impl std::fmt::Debug for Decoder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Backend::Symphonia(decoder) => formatter.debug_tuple("Decoder").field(&decoder.codec_params().codec).finish(),
            Backend::Aac { .. } => formatter.debug_tuple("Decoder").field(&CODEC_ID_AAC).finish(),
        }
    }
}

impl Decoder {
    /// Opens a decoder from the demuxed track parameters. Raw AAC needs its AudioSpecificConfig.
    pub fn try_new(parameters: &AudioCodecParameters) -> Result<Self, DecodeError> {
        let options = AudioDecoderOptions::default().gapless(true);
        let decoder: Box<dyn AudioDecoder> = match parameters.codec {
            CODEC_ID_AAC => {
                let config = parameters.extra_data.clone();
                let decoder = open_aac(config.as_deref()).map_err(DecodeError::Aac)?;
                return Ok(Self(Backend::Aac { decoder: Box::new(decoder), config }));
            }
            CODEC_ID_FLAC => Box::new(FlacDecoder::try_new(parameters, &options).map_err(DecodeError::Symphonia)?),
            CODEC_ID_MP3 => Box::new(MpaDecoder::try_new(parameters, &options).map_err(DecodeError::Symphonia)?),
            CODEC_ID_OPUS => Box::new(OpusDecoder::try_new(parameters, &options).map_err(DecodeError::Symphonia)?),
            CODEC_ID_VORBIS => Box::new(VorbisDecoder::try_new(parameters, &options).map_err(DecodeError::Symphonia)?),
            codec if (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_MULAW).contains(&codec) => {
                Box::new(PcmDecoder::try_new(parameters, &options).map_err(DecodeError::Symphonia)?)
            }
            _ => return Err(DecodeError::Unsupported),
        };
        Ok(Self(Backend::Symphonia(decoder)))
    }

    /// Decodes the next chronological packet. Trims are measured in output PCM frames.
    /// A packet can succeed without yielding any samples.
    pub fn decode(&mut self, packet: &PacketRef<'_>) -> Result<Option<Pcm>, DecodeError> {
        match &mut self.0 {
            Backend::Symphonia(decoder) => {
                let parameters = decoder.codec_params();
                let backend_handles_trim = matches!(parameters.codec, CODEC_ID_OPUS | CODEC_ID_MP3 | CODEC_ID_VORBIS);
                let flac_s16 = parameters.codec == CODEC_ID_FLAC &&
                    parameters.bits_per_sample.is_some_and(|bits| bits <= 16);
                let buffer = decoder.decode_ref(packet).map_err(DecodeError::Symphonia)?;
                let scale = match &buffer {
                    GenericAudioBufferRef::U8(_) => Some(128.0 / 127.0),
                    GenericAudioBufferRef::S16(_) => Some(32768.0 / 32767.0),
                    GenericAudioBufferRef::S32(_) if flac_s16 => Some(32768.0 / 32767.0),
                    _ => None,
                };
                let mut samples = Vec::new();
                buffer.copy_to_vec_interleaved(&mut samples);
                if let Some(scale) = scale {
                    for sample in &mut samples {
                        if *sample > 0.0 {
                            *sample *= scale;
                        }
                    }
                }
                let channels = buffer.spec().channels();
                if !backend_handles_trim {
                    trim_samples(&mut samples, channels.count(), packet);
                }
                if samples.is_empty() {
                    return Ok(None);
                }
                Ok(Some(Pcm {
                    sample_rate: buffer.spec().rate(),
                    channels: channels.clone(),
                    samples,
                }))
            }
            Backend::Aac { decoder, .. } => {
                let decoded = match decoder.decode(packet.data, Some(packet.pts.get())) {
                    Ok(decoded) => decoded,
                    Err(rusty_aac::Error::Again) => return Ok(None),
                    Err(error) => return Err(DecodeError::Aac(error)),
                };
                let channels = match decoded.channels {
                    1 => Channels::Positioned(Position::FRONT_CENTER),
                    2 => Channels::Positioned(Position::FRONT_LEFT | Position::FRONT_RIGHT),
                    _ => return Err(DecodeError::Unsupported),
                };
                let mut samples = decoded.samples;
                trim_samples(&mut samples, channels.count(), packet);
                Ok((!samples.is_empty()).then_some(Pcm {
                    sample_rate: decoded.sample_rate,
                    channels,
                    samples,
                }))
            }
        }
    }

    /// Discards decoder history at a seek. Callers supply any required preroll after the reset.
    pub fn reset(&mut self) -> Result<(), DecodeError> {
        match &mut self.0 {
            Backend::Symphonia(decoder) => decoder.reset(),
            Backend::Aac { decoder, config } => {
                **decoder = open_aac(config.as_deref()).map_err(DecodeError::Aac)?;
            }
        }
        Ok(())
    }
}

fn open_aac(config: Option<&[u8]>) -> rusty_aac::Result<AacDecoder> {
    match config {
        Some(config) => AacDecoder::with_config_bytes(config),
        None => Ok(AacDecoder::new()),
    }
}

fn trim_samples(samples: &mut Vec<f32>, channels: usize, packet: &PacketRef<'_>) {
    if samples.is_empty() {
        return;
    }
    let frames = samples.len() / channels;
    let first = usize::try_from(packet.trim_start.get()).unwrap_or(usize::MAX).min(frames);
    let last = frames.saturating_sub(usize::try_from(packet.trim_end.get()).unwrap_or(usize::MAX)).max(first);
    samples.truncate(last * channels);
    samples.drain(..first * channels);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_pcm_scales_both_extrema_and_trims_whole_frames() {
        let mut parameters = AudioCodecParameters::new();
        parameters.for_codec(CODEC_ID_PCM_S16LE).with_sample_rate(48000)
            .with_channels(Channels::Positioned(Position::FRONT_LEFT | Position::FRONT_RIGHT));
        let mut decoder = Decoder::try_new(&parameters).unwrap();
        let packet_bytes: Vec<u8> = [0i16, 0, i16::MIN, i16::MAX, 1, -1]
            .into_iter().flat_map(i16::to_le_bytes).collect();
        let mut packet = PacketRef::new(0, Timestamp::ZERO, Duration::new(1), &packet_bytes);
        packet.trim_start = Duration::new(1);
        packet.trim_end = Duration::new(1);
        let pcm = decoder.decode(&packet).unwrap().unwrap();
        assert_eq!(pcm.sample_rate, 48000);
        assert_eq!(pcm.channels, parameters.channels.unwrap());
        assert_eq!(pcm.samples, [-1.0, 1.0]);
    }
}
