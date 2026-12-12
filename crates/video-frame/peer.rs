use std::io::{self, Read, Write};
use video_frame::Frame;

fn response(bytes: &[u8], decode: impl Fn(u8, &[&[u8]]) -> Option<Vec<Frame>>) -> Option<Vec<u8>> {
    let (&variant, mut body) = bytes.split_first()?;
    let mut packets = Vec::new();
    while !body.is_empty() {
        if packets.len() == 8 { return None; }
        let (size, rest) = body.split_first_chunk::<4>()?;
        let (packet, tail) = rest.split_at_checked(u32::from_be_bytes(*size) as usize)?;
        packets.push(packet);
        body = tail;
    }
    let frames = decode(variant, &packets)?;
    let mut reply = vec![1, frames.len() as u8];
    for frame in frames {
        reply.extend(frame.packet_index.to_be_bytes());
        for field in [0, 0, frame.width, frame.height, frame.depth] {
            reply.extend(field.to_be_bytes());
        }
        let color = frame.color;
        for field in [color.primaries, color.transfer, color.matrix, color.range] {
            reply.extend(field.to_be_bytes());
        }
        for plane in frame.planes {
            reply.extend(plane.source_stride.to_be_bytes());
            reply.extend(plane.packed_rows);
        }
    }
    Some(reply)
}

pub fn run(decode: impl Fn(u8, &[&[u8]]) -> Option<Vec<Frame>>) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut word = [0; 4];
    input.read_exact(&mut word)?;
    if &word != b"MGB1" { return Err(io::ErrorKind::InvalidData.into()); }
    output.write_all(&word)?;
    output.flush()?;
    while input.read(&mut word[..1])? != 0 {
        input.read_exact(&mut word[1..])?;
        let size = u32::from_be_bytes(word) as usize;
        if size > 1 << 20 { return Err(io::ErrorKind::InvalidData.into()); }
        let mut request = vec![0; size];
        input.read_exact(&mut request)?;
        let result = response(&request, &decode);
        let reply = result.as_deref().unwrap_or(&[0]);
        output.write_all(&(reply.len() as u32).to_be_bytes())?;
        output.write_all(reply)?;
        output.flush()?;
    }
    Ok(())
}
