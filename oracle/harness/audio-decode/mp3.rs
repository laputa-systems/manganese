use std::ffi::c_void;

use symphonia_bundle_mp3::MpaDecoder;
use symphonia_core::audio::{Audio, Channels, GenericAudioBufferRef, Position};
use symphonia_core::codecs::audio::well_known::CODEC_ID_MP3;
use symphonia_core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia_core::packet::PacketRef;
use symphonia_core::units::{Duration, Timestamp};

fn read_u32(input: &mut &[u8]) -> Option<u32> {
    let (value, rest) = input.split_first_chunk::<4>()?;
    *input = rest;
    Some(u32::from_be_bytes(*value))
}

fn decode_mp3(mut input: &[u8]) -> Option<Vec<u8>> {
    let rate = read_u32(&mut input)?;
    let channels = read_u32(&mut input)?;
    let extra_size = read_u32(&mut input)? as usize;
    let extra = input.split_off(..extra_size)?;
    if !(3000..=192_000).contains(&rate) || !(1..=8).contains(&channels) || input.is_empty() {
        return None;
    }
    let mut params = AudioCodecParameters::new();
    params.for_codec(CODEC_ID_MP3)
        .with_sample_rate(rate)
        .with_channels(Channels::Positioned(Position::from_wave_channel_count(channels)?));
    if !extra.is_empty() {
        params.with_extra_data(extra.into());
    }
    let mut decoder = MpaDecoder::try_new(&params, &AudioDecoderOptions::default()).ok()?;
    let mut output = vec![1];
    while !input.is_empty() {
        let size = read_u32(&mut input)? as usize;
        if size == 0 {
            return None;
        }
        let packet = PacketRef::new(0, Timestamp::ZERO, Duration::ZERO, input.split_off(..size)?);
        let GenericAudioBufferRef::F32(pcm) = decoder.decode_ref(&packet).ok()? else {
            return None;
        };
        let channels = pcm.spec().channels().count();
        let frames = pcm.frames();
        if output.len() + 16 + 4 * channels * frames > 64 << 20 {
            return None;
        }
        if frames != 0 {
            output.extend_from_slice(&pcm.spec().rate().to_be_bytes());
            output.extend_from_slice(&(channels as u32).to_be_bytes());
            output.extend_from_slice(&(frames as u32).to_be_bytes());
            for frame in 0..frames {
                for channel in 0..channels {
                    output.extend_from_slice(&pcm.plane(channel)?[frame].to_be_bytes());
                }
            }
        }
        output.extend_from_slice(&0u32.to_be_bytes());
    }
    Some(output)
}

unsafe extern "C" {
    unsafe fn avio_write(out: *mut c_void, bytes: *const u8, size: i32);
}

/// # Safety
/// `input` points to `size` initialized bytes in one allocation and remains valid and
/// unmodified during the call. `out` points to an open, exclusively accessed FFmpeg AVIO context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn decode_symphonia_mp3(input: *const u8, size: usize, out: *mut c_void) -> i32 {
    // SAFETY: The C caller owns the input allocation and output context for this call.
    let Some(reply) = decode_mp3(unsafe { std::slice::from_raw_parts(input, size) }) else {
        return 0;
    };
    // SAFETY: The caller supplies the open context. The reply lives through the write.
    unsafe { avio_write(out, reply.as_ptr(), reply.len() as i32) };
    1
}
