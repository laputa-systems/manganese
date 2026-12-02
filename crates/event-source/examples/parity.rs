use std::io::{self, Read};
use event_source::EventSource;

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }

fn main() -> io::Result<()> {
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    let mut source = EventSource::default();
    let mut input = bytes.as_slice();
    while !input.is_empty() {
        if input.len() < 4 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "frame length")); }
        let size = u32::from_be_bytes(input[..4].try_into().unwrap()) as usize;
        input = &input[4..];
        if size == u32::MAX as usize {
            source = EventSource::default();
            continue;
        }
        if input.len() < size { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "frame body")); }
        for byte in &input[..size] {
            for event in source.push(&[*byte]) {
                let event = event.map_err(io::Error::other)?;
                println!("e|{}|{}|{}", hex(event.event_type.as_bytes()), hex(event.data.as_bytes()), hex(event.last_event_id.as_bytes()));
            }
        }
        source.end_response();
        println!("s|{}|{}", hex(source.last_event_id().as_bytes()), source.retry_millis());
        input = &input[size..];
    }
    Ok(())
}
