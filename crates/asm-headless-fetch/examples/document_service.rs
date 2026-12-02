use std::error::Error;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::process::Command;

use asm_headless_fetch::network_role::{self, NetworkRole};
use asm_headless_fetch::{NavigationProfile, NavigationService};
use diagnostics::OwnedValue;
use net_policy::hsts::HstsPreloads;
use serde_json_lenient::json;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next().ok_or("expected the fixture trust anchor path")?;
    if first == "--network-role" {
        if arguments.next().is_some() { return Err("unexpected network role argument".into()); }
        // SAFETY: this fresh role has one thread and only stdio has been claimed.
        unsafe { services::close_inherited_fds_except_stdio()? };
        network_role::serve_with_inherited_trust_anchor(SocketAddr::from((Ipv4Addr::LOCALHOST, 1080)))?;
        return Ok(());
    }
    let adblock_seed = arguments.next().map(Into::into);
    if arguments.next().is_some() { return Err("expected the trust anchor and optional adblock seed paths".into()); }
    let hsts_preloads = if let Some(path) = std::env::var_os("MANGANESE_HSTS_PRELOAD") {
        Some(HstsPreloads::from_hydrogen_snapshot(&std::fs::read(path)?)?)
    } else { None };
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--network-role");
    let role = NetworkRole::spawn_with_trust_anchor(command, &std::fs::read(first)?)?;
    let service = NavigationService::start_with_profile_and_network_role(SocketAddr::from((Ipv4Addr::LOCALHOST, 9221)),
        NavigationProfile { directory: "/profile".into(), disk_cache_root: Some("/tmp/cache".into()), adblock_seed, hsts_preloads }, role)?;
    let trace = if std::env::var_os("MANGANESE_NETWORK_TRACE").is_some_and(|value| value == "1") {
        service.enable_network_diagnostics()
    } else { None };
    service.wait_for_shutdown()?;
    if let Some(trace) = trace { write_network_trace(trace.take())?; }
    Ok(())
}

fn write_network_trace(mut trace: diagnostics::Batch) -> Result<(), Box<dyn Error>> {
    trace.records.sort_by_key(|record| record.context.time_ns);
    let mut events = Vec::with_capacity(trace.records.len());
    for record in trace.records {
        let [field] = record.fields.as_slice() else { return Err("expected the network trace request ID".into()); };
        let OwnedValue::Unsigned(request) = field.value else { return Err("expected a numeric network trace request ID".into()); };
        events.push(json!({"name": record.name, "cat": "manganese.network", "ph": "I", "s": "t",
            "pid": record.context.process, "tid": record.context.thread, "ts": record.context.time_ns / 1000,
            "args": {"request": request}}));
    }
    if trace.dropped != 0 { eprintln!("network trace dropped {} records", trace.dropped); }
    let mut output = io::stdout().lock();
    serde_json_lenient::to_writer(&mut output, &events)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
