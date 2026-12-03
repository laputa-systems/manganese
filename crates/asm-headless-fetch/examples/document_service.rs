use std::error::Error;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Command;

use asm_headless_fetch::network_role::{self, NetworkRole};
use asm_headless_fetch::{NavigationProfile, NavigationService};
use diagnostics::OwnedValue;
use net_policy::hsts::HstsPreloads;
use serde_json_lenient::json;

fn main() -> Result<(), Box<dyn Error>> {
    network_role::install_broken_pipe_policy()?;
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next().ok_or("expected the fixture trust anchor path")?;
    if first == "--network-role" {
        if arguments.next().is_some() { return Err("unexpected network role argument".into()); }
        network_role::serve_with_inherited_trust_anchor(SocketAddr::from((Ipv4Addr::LOCALHOST, 1080)))?;
        return Ok(());
    }
    let mut adblock_seed = None;
    let mut restore = false;
    for argument in arguments {
        if argument == "--restore-last-session" { restore = true; }
        else if adblock_seed.is_none() { adblock_seed = Some(argument.into()); }
        else { return Err("expected the trust anchor, optional adblock seed, and restore flag".into()); }
    }
    let hsts_preloads = if let Some(path) = std::env::var_os("MANGANESE_HSTS_PRELOAD") {
        Some(HstsPreloads::from_hydrogen_snapshot(&std::fs::read(path)?)?)
    } else { None };
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--network-role");
    let directory = Path::new("/etc/chromium/policies/managed");
    let schemes = managed_auth_schemes(directory)?
        .unwrap_or_else(|| "basic,digest,ntlm,negotiate".into());
    let anchor = std::fs::read(first)?;
    let managed = managed_ca_certificates(directory)?;
    let role = NetworkRole::spawn_with_managed_ca_certificates(command, &anchor, &managed, &schemes)?;
    let profile = NavigationProfile { directory: "/profile".into(), disk_cache_root: Some("/tmp/cache".into()), adblock_seed, hsts_preloads };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 9221));
    let service = if restore { NavigationService::restore_with_profile_and_network_role(address, profile, role)? }
        else { NavigationService::start_with_profile_and_network_role(address, profile, role)? };
    let trace = if std::env::var_os("MANGANESE_NETWORK_TRACE").is_some_and(|value| value == "1") {
        service.enable_network_diagnostics()
    } else { None };
    service.wait_for_shutdown()?;
    if let Some(trace) = trace { write_network_trace(trace.take())?; }
    Ok(())
}

fn managed_auth_schemes(directory: &Path) -> io::Result<Option<String>> {
    Ok(managed_policy_value(directory, "AuthSchemes")?.and_then(|value| value.as_str().map(str::to_owned)))
}

fn managed_ca_certificates(directory: &Path) -> io::Result<Vec<Vec<u8>>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(value) = managed_policy_value(directory, "CACertificates")? else { return Ok(Vec::new()); };
    let Some(entries) = value.as_array() else { return Ok(Vec::new()); };
    Ok(entries.iter().filter_map(|value| value.as_str()).filter_map(|value| STANDARD.decode(value).ok())
        .filter(|der| !der.is_empty()).collect())
}

fn managed_policy_value(directory: &Path, key: &str) -> io::Result<Option<serde_json_lenient::Value>> {
    use serde::Deserialize;
    use serde_json_lenient::{Deserializer, Value};
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_file() { files.push(path); }
    }
    files.sort_unstable();
    for path in files.into_iter().rev() {
        let contents = match std::fs::read(&path) {
            Ok(contents) => contents,
            Err(error) => { eprintln!("{}: {error}", path.display()); continue; }
        };
        let mut json = Deserializer::from_slice(contents.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&contents));
        json.set_ignore_trailing_commas(true);
        json.set_allow_comments(true);
        match Value::deserialize(&mut json).and_then(|value| json.end().map(|()| value)) {
            Ok(Value::Object(values)) => {
                if let Some(value) = values.get(key) { return Ok(Some(value.clone())); }
            }
            Ok(_) => eprintln!("{}: expected a policy dictionary", path.display()),
            Err(error) => eprintln!("{}: {error}", path.display()),
        }
    }
    Ok(None)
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
