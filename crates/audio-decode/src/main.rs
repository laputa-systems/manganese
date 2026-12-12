use std::io::{self, Read, Write};

use audio_decode::{AudioCodecParameters, Channels, Decoder, Duration, OpusEncoder, PacketRef, Position, Timestamp};
use audio_decode::well_known::*;

const MAX_REQUEST: u32 = 1 << 20;
const MAX_OUTPUT: usize = 64 << 20;

fn u32_field(bytes: &mut &[u8]) -> Option<u32> {
    let (value, rest) = bytes.split_first_chunk::<4>()?;
    *bytes = rest;
    Some(u32::from_be_bytes(*value))
}

fn decode_request(mut input: &[u8]) -> Option<Vec<u8>> {
    let codec = match *input.split_off_first()? {
        1 => CODEC_ID_PCM_U8,
        2 => CODEC_ID_PCM_S16LE,
        3 => CODEC_ID_PCM_S24LE,
        4 => CODEC_ID_PCM_S32LE,
        5 => CODEC_ID_PCM_F32LE,
        6 => CODEC_ID_FLAC,
        7 => CODEC_ID_MP3,
        8 => CODEC_ID_VORBIS,
        9 => CODEC_ID_OPUS,
        10 => CODEC_ID_AAC,
        _ => return None,
    };
    let rate = u32_field(&mut input)?;
    let count = u32_field(&mut input)?;
    let size = u32_field(&mut input)? as usize;
    let extra = input.split_off(..size)?;
    if !(3000..=192_000).contains(&rate) || !(1..=8).contains(&count) || input.is_empty() {
        return None;
    }
    let channels = Channels::Positioned(Position::from_wave_channel_count(count)?);
    let mut parameters = AudioCodecParameters::new();
    parameters.for_codec(codec).with_sample_rate(rate).with_channels(channels);
    if !extra.is_empty() {
        parameters.with_extra_data(extra.into());
    }
    let mut decoder = Decoder::try_new(&parameters).ok()?;
    let mut output = vec![1];
    while !input.is_empty() {
        let size = u32_field(&mut input)? as usize;
        if size == 0 {
            return None;
        }
        let data = input.split_off(..size)?;
        let packet = PacketRef::new(0, Timestamp::ZERO, Duration::ZERO, data);
        let pcm = decoder.decode(&packet).ok()?;
        if let Some(pcm) = pcm {
            let count = pcm.channels.count();
            if output.len() + 16 + 4 * pcm.samples.len() > MAX_OUTPUT {
                return None;
            }
            output.extend_from_slice(&pcm.sample_rate.to_be_bytes());
            output.extend_from_slice(&(count as u32).to_be_bytes());
            output.extend_from_slice(&((pcm.samples.len() / count) as u32).to_be_bytes());
            for sample in pcm.samples {
                output.extend_from_slice(&sample.to_be_bytes());
            }
        }
        output.extend_from_slice(&0u32.to_be_bytes());
    }
    Some(output)
}

fn encode_request(mut input: &[u8]) -> Option<Vec<u8>> {
    let channels = u16::try_from(u32_field(&mut input)?).ok()?;
    let bitrate = u32_field(&mut input)?;
    let frame_bytes = 960 * usize::from(channels) * 4;
    let mut encoder = OpusEncoder::try_new(channels, bitrate).ok()?;
    if input.is_empty() || !input.len().is_multiple_of(frame_bytes) {
        return None;
    }
    let mut output = vec![1];
    for frame in input.chunks_exact(frame_bytes) {
        let samples: Vec<f32> = frame.as_chunks::<4>().0.iter().map(|value| f32::from_be_bytes(*value)).collect();
        let packet = encoder.encode(&samples).ok()?;
        output.extend_from_slice(&(packet.len() as u32).to_be_bytes());
        output.extend_from_slice(&packet);
    }
    Some(output)
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut magic = [0; 4];
    input.read_exact(&mut magic)?;
    if magic != *b"MGB1" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected MGB1"));
    }
    output.write_all(&magic)?;
    output.flush()?;
    loop {
        let mut size = [0; 4];
        if input.read(&mut size[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut size[1..])?;
        let size = u32::from_be_bytes(size);
        if size > MAX_REQUEST {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized audio request"));
        }
        let mut request = vec![0; size as usize];
        input.read_exact(&mut request)?;
        let response = match request.split_first() {
            Some((11, input)) => encode_request(input),
            _ => decode_request(&request),
        }.unwrap_or_else(|| vec![0]);
        output.write_all(&(response.len() as u32).to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
}
