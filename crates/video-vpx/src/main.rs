use std::io::{self, Read, Write};
use video_vpx::{Codec, Decoder, Frame, Planes};

const MAX_REQUEST: usize = 1 << 20;
const MAX_PACKETS: usize = 64;
const MAX_PIXELS: u32 = 4096 * 2160;

fn append_frame(out: &mut Vec<u8>, frame: Frame) {
    out.extend(frame.width.to_be_bytes());
    out.extend(frame.height.to_be_bytes());
    out.extend([frame.bit_depth, u8::from(frame.subsampling_x), u8::from(frame.subsampling_y)]);
    match frame.planes {
        Planes::EightBit(planes) => {
            for plane in planes {
                out.extend(plane);
            }
        }
        Planes::HighBitDepth(planes) => {
            for plane in planes {
                out.extend(plane.into_iter().flat_map(u16::to_le_bytes));
            }
        }
    }
}

fn decode(request: &[u8]) -> Option<Vec<u8>> {
    let (&codec, mut packets) = request.split_first()?;
    let codec = match codec {
        0 => Codec::Vp8,
        1 => Codec::Vp9,
        _ => return None,
    };
    let mut decoder = Decoder::new(codec, MAX_PIXELS);
    let mut response = vec![1];
    for _ in 0..MAX_PACKETS {
        if packets.is_empty() {
            return Some(response);
        }
        let (length, rest) = packets.split_first_chunk::<4>()?;
        let length = u32::from_be_bytes(*length) as usize;
        let (packet, rest) = rest.split_at_checked(length)?;
        for frame in decoder.decode(packet).ok()? {
            append_frame(&mut response, frame);
        }
        packets = rest;
    }
    packets.is_empty().then_some(response)
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut word = [0u8; 4];
    input.read_exact(&mut word)?;
    if &word != b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&word)?;
    output.flush()?;
    while input.read(&mut word[..1])? != 0 {
        input.read_exact(&mut word[1..])?;
        let length = u32::from_be_bytes(word) as usize;
        if length > MAX_REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let response = decode(&request).unwrap_or_else(|| vec![0]);
        let length = u32::try_from(response.len()).map_err(|_| io::ErrorKind::InvalidData)?;
        output.write_all(&length.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
