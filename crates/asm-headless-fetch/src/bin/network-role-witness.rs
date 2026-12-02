use std::io;

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--network-role") {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the witness expects --network-role followed by a relay address"));
    }
    let relay = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing relay address"))?
        .parse().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if args.next().is_some() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected network role argument")); }
    asm_headless_fetch::network_role::serve(relay, asm_headless_fetch::fixture_tls())
}
