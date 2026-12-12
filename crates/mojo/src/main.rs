use std::io::{self, Read, Write};

use mojo::{HandleClaims, HandleKind, Message, Nullability, OutgoingHeader};
use mojo::control::{RUN, Run};
use mojo::viz::{FrameSinkRequest, begin_frame_paused};

const MAX_RECORD: usize = 1 << 20;

fn inspect(wire: &[u8]) -> Option<Vec<u8>> {
    let message = Message::decode(wire).ok()?;
    let header = message.header();
    let mut response = vec![1];
    for word in [header.version, header.interface_id, header.name, header.flags, header.trace_nonce] {
        response.extend_from_slice(&word.to_le_bytes());
    }
    response.extend_from_slice(&header.request_id.unwrap_or(0).to_le_bytes());
    response.extend_from_slice(&header.creation_ticks_us.unwrap_or(0).to_le_bytes());
    response.extend_from_slice(&(message.payload().len() as u32).to_le_bytes());
    response.extend_from_slice(message.payload());
    let ids = message.interface_ids();
    response.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for id in ids {
        response.extend_from_slice(&id.to_le_bytes());
    }
    Some(response)
}

fn serialize(request: &[u8]) -> Option<Vec<u8>> {
    let (header, data) = request.split_at_checked(40)?;
    let words = header.as_chunks::<4>().0;
    let longs = header.as_chunks::<8>().0;
    let outgoing = OutgoingHeader {
        interface_id: u32::from_le_bytes(words[0]),
        name: u32::from_le_bytes(words[1]),
        flags: u32::from_le_bytes(words[2]),
        trace_nonce: u32::from_le_bytes(words[3]),
        request_id: u64::from_le_bytes(longs[2]),
        creation_ticks_us: i64::from_le_bytes(longs[3]),
    };
    let (payload, ids) = data.split_at_checked(u32::from_le_bytes(words[8]) as usize)?;
    let (ids, remainder) = ids.as_chunks::<4>();
    if !remainder.is_empty() || ids.len() != u32::from_le_bytes(words[9]) as usize {
        return None;
    }
    let ids: Vec<_> = ids.iter().copied().map(u32::from_le_bytes).collect();
    let wire = outgoing.encode(payload, &ids).ok()?;
    let mut response = vec![1];
    response.extend(wire);
    Some(response)
}

fn decode_payload(wire: &[u8]) -> Option<Vec<u8>> {
    let message = Message::decode(wire).ok()?;
    if message.header().name == RUN {
        return Some(match Run::decode(&message).ok()? {
            Run::QueryVersion => vec![1, 0],
            Run::FlushForTesting => vec![1, 1],
            Run::Version(version) => {
                let mut response = vec![1, 2];
                response.extend_from_slice(&version.to_le_bytes());
                response
            }
            Run::Unsupported => vec![1, 3],
        });
    }
    if let Ok(paused) = begin_frame_paused(&message) {
        return Some(vec![1, 8, u8::from(paused)]);
    }
    Some(match FrameSinkRequest::decode(&message).ok()? {
        FrameSinkRequest::SetParams {
            wants_animate_only_begin_frames,
            auto_needs_begin_frame,
            no_compositor_frame_acks,
        } => vec![1, 4, u8::from(wants_animate_only_begin_frames),
                  u8::from(auto_needs_begin_frame), u8::from(no_compositor_frame_acks)],
        FrameSinkRequest::SetNeedsBeginFrame(needs) => vec![1, 5, u8::from(needs)],
        FrameSinkRequest::DidNotProduceFrame { source_id, sequence_number, trace_id, has_damage } => {
            let mut response = vec![1, 6];
            response.extend_from_slice(&source_id.to_le_bytes());
            response.extend_from_slice(&sequence_number.to_le_bytes());
            response.extend_from_slice(&trace_id.to_le_bytes());
            response.push(u8::from(has_damage));
            response
        }
        FrameSinkRequest::NotifyNewLocalSurfaceIdExpectedWhilePaused => vec![1, 7],
    })
}

fn validate_claims(request: &[u8]) -> Option<Vec<u8>> {
    let (counts, claims) = request.split_at_checked(8)?;
    let attached = u32::from_le_bytes(counts[..4].try_into().ok()?);
    let associated = u32::from_le_bytes(counts[4..].try_into().ok()?);
    let mut validator = HandleClaims::new(attached, associated);
    let (claims, extra) = claims.as_chunks::<5>();
    if !extra.is_empty() {
        return None;
    }
    for &[tag, first, second, third, fourth] in claims {
        let (kind, nullability) = match tag {
            0 => (HandleKind::Attached, Nullability::Required),
            1 => (HandleKind::Associated, Nullability::Required),
            2 => (HandleKind::Attached, Nullability::Nullable),
            3 => (HandleKind::Associated, Nullability::Nullable),
            _ => return None,
        };
        let index = u32::from_le_bytes([first, second, third, fourth]);
        validator.claim(kind, index, nullability).ok()?;
    }
    Some(vec![1])
}

fn record(input: &[u8]) -> Vec<u8> {
    match input.split_first() {
        Some((0, wire)) => inspect(wire),
        Some((1, request)) => serialize(request),
        Some((2, wire)) => decode_payload(wire),
        Some((3, request)) => validate_claims(request),
        _ => None,
    }.unwrap_or_else(|| vec![0])
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut frame = [0; 4];
    input.read_exact(&mut frame)?;
    if &frame != b"MGB1" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid MGB1 magic"));
    }
    output.write_all(&frame)?;
    output.flush()?;
    while input.read(&mut frame[..1])? != 0 {
        input.read_exact(&mut frame[1..])?;
        let size = u32::from_be_bytes(frame) as usize;
        if size > MAX_RECORD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized Mojo record"));
        }
        let mut request = vec![0; size];
        input.read_exact(&mut request)?;
        let response = record(&request);
        output.write_all(&(response.len() as u32).to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
