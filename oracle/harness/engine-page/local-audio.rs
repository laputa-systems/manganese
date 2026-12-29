use super::{AudioBuffer, Ref, Vm};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::containers::wav::reader::Reader;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;

#[path = "resample.rs"]
mod resample;

pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;

// Chromium normalizes the positive and negative ranges of narrow integer PCM separately.
fn converter(codec: CodecID) -> Option<fn(&[u8]) -> f32> {
    match codec {
        CodecID::U8 => Some(|b| {
            let value = i16::from(b[0]) - 128;
            f32::from(value) * if value < 0 { 1.0 / 128.0 } else { 1.0 / 127.0 }
        }),
        CodecID::S16LE => Some(|b| {
            let value = i16::from_le_bytes([b[0], b[1]]);
            f32::from(value) * if value < 0 { 1.0 / 32768.0 } else { 1.0 / 32767.0 }
        }),
        CodecID::S24LE => Some(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2147483648.0),
        CodecID::S32LE => Some(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0),
        CodecID::F32LE => Some(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        _ => None,
    }
}

pub(super) fn decode(vm: &Vm, bytes: Vec<u8>, rate: f32) -> Option<Ref<AudioBuffer>> {
    if bytes.is_empty() {
        return None;
    }
    let mut cursor = IncrementallyPopulatedStream::create_from_owned_data(bytes).create_cursor();
    let reader = Reader::from_stream(&mut *cursor).ok()?;
    let format = reader.sample_format();
    let convert = converter(format.codec_id)?;
    let channels = usize::from(format.channel_map.channel_count());
    let stride = usize::from(format.bytes_per_frame);
    let size = usize::try_from(reader.sample_data_end()?).ok()?.checked_sub(reader.sample_data_offset())?;
    let ratio = f64::from(format.sample_rate) / f64::from(rate);
    let frames = ((size / stride) as f64 / ratio) as usize;
    if frames == 0 || frames > MAX_BYTES / size_of::<f32>() / channels {
        return None;
    }
    cursor.seek_to_position(reader.sample_data_offset()).ok()?;
    let data = cursor.read_bytes(size).ok()?;
    drop(cursor);
    let buffer = AudioBuffer::create(vm, channels as u32, frames as u32, rate).ok()?;
    let mut resampler = if ratio == 1.0 {
        None
    } else {
        Some(resample::SincResampler::try_create(ratio, 512)?)
    };
    for channel in 0..channels {
        let offset = channel * (stride / channels);
        let mut input = data.chunks_exact(stride).map(|frame| convert(&frame[offset..]));
        let (ptr, length) = buffer.channel_data(channel as u32).ok()?;
        // SAFETY: This new AudioBuffer has no exposed views. No JS runs until all channels are filled.
        let destination = unsafe { ak::slice_from_raw_parts_mut(ptr, length) };
        if let Some(resampler) = &mut resampler {
            resampler.reset();
            let mut scratch = [0.0_f32; 512];
            for block in destination.chunks_mut(size_of_val(&scratch)) {
                let output = &mut scratch[..block.len() / size_of::<f32>()];
                resampler.process(output, |source| {
                    for sample in source {
                        *sample = input.next().unwrap_or(0.0);
                    }
                });
                for (bytes, sample) in block.chunks_exact_mut(4).zip(output) {
                    bytes.copy_from_slice(&sample.to_ne_bytes());
                }
            }
        } else {
            for (bytes, sample) in destination.chunks_exact_mut(4).zip(input) {
                bytes.copy_from_slice(&sample.to_ne_bytes());
            }
        }
    }
    Some(buffer)
}
