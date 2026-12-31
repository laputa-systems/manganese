use rustix::process::{Resource, Rlimit, setrlimit};
use std::io::{self, Read, Write};
use svg::{MAX_INPUT, raster};

pub fn run() -> io::Result<()> {
    for (resource, limit) in [(Resource::Core, 0), (Resource::As, 256 << 20), (Resource::Cpu, 2)] {
        setrlimit(resource, Rlimit { current: Some(limit), maximum: Some(limit) })?;
    }
    let mut xml = String::new();
    io::stdin().take(MAX_INPUT as u64 + 1).read_to_string(&mut xml)?;
    if let Some(image) = raster(&xml, (svg::MAX_SIDE as usize).pow(2)) {
        let mut output = io::stdout().lock();
        output.write_all(&image.width.to_be_bytes())?;
        output.write_all(&image.height.to_be_bytes())?;
        output.write_all(&image.premultiplied_rgba)?;
    }
    Ok(())
}
