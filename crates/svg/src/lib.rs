use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

mod raster;
pub use raster::raster;

pub const MAX_INPUT: usize = 128 * 1024;
pub const MAX_SIDE: u32 = 2048;

#[derive(Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub premultiplied_rgba: Vec<u8>,
}

/// Run the trusted svg executable once with a separate address space and CPU budget.
/// Invalid, unsupported and over-budget images return InvalidData.
pub fn render(worker: &Path, xml: &[u8]) -> io::Result<Image> {
    let rejected = || io::Error::new(io::ErrorKind::InvalidData, "SVG rejected");
    if xml.is_empty() || xml.len() > MAX_INPUT {
        return Err(rejected());
    }
    let mut child = Command::new(worker).arg("--render")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let sent = child.stdin.take().unwrap().write_all(xml);
    let result = child.wait_with_output()?;
    if !result.status.success() || result.stdout.len() < 8 {
        return Err(rejected());
    }
    sent?;
    let mut data = result.stdout;
    let width = u32::from_be_bytes(data[..4].try_into().unwrap());
    let height = u32::from_be_bytes(data[4..8].try_into().unwrap());
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height)
        || data.len() != 8 + (width * height * 4) as usize {
        return Err(rejected());
    }
    data.drain(..8);
    Ok(Image { width, height, premultiplied_rgba: data })
}
