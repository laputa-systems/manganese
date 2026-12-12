use std::io::{self, Read, Write};
use std::num::NonZeroU32;
use video_av1::{Component, Config, Decoder, Frame, PixelLayout};

const MAX_RECORD: usize = 1 << 20;
const MAX_PIXELS: NonZeroU32 = NonZeroU32::new(1 << 20).unwrap();
const MAX_FRAMES: usize = 8;

fn append_frame(reply: &mut Vec<u8>, frame: Frame) {
    let layout = match frame.layout() {
        PixelLayout::I400 => 0,
        PixelLayout::I420 => 1,
        PixelLayout::I422 => 2,
        PixelLayout::I444 => 3,
    };
    let depth = frame.bit_depth();
    let width = frame.width();
    let height = frame.height();
    reply.extend(frame.timestamp().unwrap().to_be_bytes());
    reply.extend(width.to_be_bytes());
    reply.extend(height.to_be_bytes());
    reply.extend([layout, depth]);
    for component in [Component::Y, Component::U, Component::V] {
        if let Some(plane) = frame.plane(component) {
            for row in plane.rows() {
                reply.extend(row);
            }
        }
    }
}

fn decode(request: &[u8]) -> Option<Vec<u8>> {
    let (&[grain, operating_point], mut packets) = request.split_first_chunk::<2>()?;
    if grain > 1 || packets.is_empty() {
        return None;
    }
    let mut decoder = Decoder::new(Config {
        max_pixels: MAX_PIXELS,
        operating_point,
        apply_grain: grain == 1,
    }).ok()?;
    let mut reply = vec![1, 0];
    let mut frames = 0;
    let mut output = |frame| {
        frames += 1;
        if frames <= MAX_FRAMES {
            append_frame(&mut reply, frame);
        }
    };
    let mut timestamp = 0;
    while !packets.is_empty() {
        let (&size, data) = packets.split_first_chunk::<4>()?;
        let size = u32::from_be_bytes(size) as usize;
        let (packet, remaining) = data.split_at_checked(size)?;
        if packet.is_empty() {
            return None;
        }
        decoder.decode(packet.into(), Some(timestamp), None, &mut output).ok()?;
        timestamp += 1;
        packets = remaining;
    }
    decoder.drain(output).ok()?;
    if frames > MAX_FRAMES {
        return None;
    }
    reply[1] = frames as u8;
    Some(reply)
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut magic = [0; 4];
    input.read_exact(&mut magic)?;
    if &magic != b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&magic)?;
    output.flush()?;
    let mut size = [0; 4];
    while input.read(&mut size[..1])? != 0 {
        input.read_exact(&mut size[1..])?;
        let size = u32::from_be_bytes(size) as usize;
        if size > MAX_RECORD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut request = vec![0; size];
        input.read_exact(&mut request)?;
        let reply = decode(&request).unwrap_or_else(|| vec![0]);
        output.write_all(&(reply.len() as u32).to_be_bytes())?;
        output.write_all(&reply)?;
        output.flush()?;
    }
    Ok(())
}
