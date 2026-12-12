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
    let mut cookie_witness = false;
    for argument in arguments {
        if argument == "--restore-last-session" { restore = true; }
        else if argument == "--cookie-cross-site-witness" { cookie_witness = true; }
        else if adblock_seed.is_none() { adblock_seed = Some(argument.into()); }
        else { return Err("expected the trust anchor, optional adblock seed, and restore flag".into()); }
    }
    let hsts_preloads = if let Some(path) = std::env::var_os("MANGANESE_HSTS_PRELOAD") {
        Some(HstsPreloads::from_hydrogen_snapshot(&std::fs::read(path)?)?)
    } else { None };
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--network-role");
    let directory = Path::new("/etc/chromium/policies/managed");
    let policy = managed_policy(directory)?;
    let anchor = std::fs::read(first)?;
    let role = NetworkRole::spawn_with_managed_ca_certificates(command, &anchor, &policy.certificates, policy.auth_schemes.as_deref())?;
    let profile = NavigationProfile { directory: "/profile".into(), disk_cache_root: Some("/tmp/cache".into()), adblock_seed, hsts_preloads };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 9221));
    let service = if restore { NavigationService::restore_with_profile_and_network_role(address, profile, role)? }
        else { NavigationService::start_with_profile_and_network_role(address, profile, role)? };
    let trace = if std::env::var_os("MANGANESE_NETWORK_TRACE").is_some_and(|value| value == "1") {
        service.enable_network_diagnostics()
    } else { None };
    if cookie_witness { cookie_cross_site_witness(&service)?; }
    service.wait_for_shutdown()?;
    if let Some(trace) = trace { write_network_trace(trace.take())?; }
    Ok(())
}

fn cookie_cross_site_witness(service: &NavigationService) -> Result<(), Box<dyn Error>> {
    use asm_headless_fetch::{DocumentResourceRequest, ResourceMode, ResourceRedirectMode, ResourceResponse};
    use net_policy::cors::CredentialsMode;
    use std::time::{Duration, Instant};

    let frame = devtools_endpoint::launch::PAGE_ID;
    let deadline = Instant::now() + Duration::from_secs(15);
    let document = loop {
        if let Some(document) = service.take_completion(frame) { break document; }
        if Instant::now() >= deadline { return Err("cookie witness document did not commit".into()); }
        std::thread::sleep(Duration::from_millis(10));
    };
    document.outcome?;
    for url in ["https://verified.https.test/cookie-same", "https://resource.other.test/cookie-seed",
        "https://resource.other.test/cookie-echo", "https://resource.other.test/cookie-redirect"] {
        let request = DocumentResourceRequest { frame_id: frame.into(), loader_id: document.loader_id.clone(),
            url: url.into(), method: http::Method::GET, headers: http::HeaderMap::new(), body: Vec::new(),
            credentials: CredentialsMode::Include, mode: ResourceMode::NoCors, redirect: ResourceRedirectMode::Follow };
        let response = smol::block_on(service.fetch_document_resource(request, runtime::Deadline::after(Duration::from_secs(5))?))?;
        let same_origin = url.ends_with("/cookie-same");
        if same_origin != matches!(response, ResourceResponse::Readable(_)) {
            return Err(format!("unexpected resource response for {url}: {response:?}").into());
        }
    }
    std::fs::write("/tmp/cookie-cross-site.complete", [])?;
    Ok(())
}

#[derive(Default)]
struct ManagedPolicy {
    auth_schemes: Option<String>,
    certificates: Vec<Vec<u8>>,
}

fn decode_managed_certificate(value: &str) -> Option<Vec<u8>> {
    use base64::{alphabet, engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig}, Engine};
    const DECODER: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));
    DECODER.decode(value).ok().filter(|der| !der.is_empty())
}

fn managed_policy(directory: &Path) -> io::Result<ManagedPolicy> {
    use serde::Deserialize;
    use serde_json_lenient::{Deserializer, Value};
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ManagedPolicy::default()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_file() { files.push(path); }
    }
    files.sort_unstable();
    let mut policy = ManagedPolicy::default();
    let (mut auth_seen, mut certs_seen) = (false, false);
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
                if !auth_seen && let Some(value) = values.get("AuthSchemes") {
                    auth_seen = true;
                    policy.auth_schemes = value.as_str().map(str::to_owned);
                }
                if !certs_seen && let Some(value) = values.get("CACertificates") {
                    certs_seen = true;
                    if let Some(entries) = value.as_array() {
                        policy.certificates = entries.iter().filter_map(|value| value.as_str())
                            .filter_map(decode_managed_certificate).collect();
                    }
                }
                if auth_seen && certs_seen { break; }
            }
            Ok(_) => eprintln!("{}: expected a policy dictionary", path.display()),
            Err(error) => eprintln!("{}: {error}", path.display()),
        }
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::{decode_managed_certificate, managed_policy};

    #[test]
    fn managed_certificates_use_chromium_strict_base64() {
        assert_eq!(decode_managed_certificate("AA=="), Some(vec![0]));
        assert_eq!(decode_managed_certificate("AB=="), Some(vec![0]));
        for value in ["AA", "AA==\n", " AA==", "AA===", "AA_="] {
            assert_eq!(decode_managed_certificate(value), None, "{value:?}");
        }
    }

    #[test]
    fn managed_policy_resolves_each_key_from_one_ordered_scan() {
        let directory = std::env::temp_dir().join(format!("manganese-managed-policy-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let result = (|| {
            std::fs::write(directory.join("a.json"), r#"{"AuthSchemes":"basic","CACertificates":["AQ=="]}"#).unwrap();
            std::fs::write(directory.join("b.json"), r#"{"CACertificates":["Ag==","AB==","AQ==\n",5]}"#).unwrap();
            let policy = managed_policy(&directory).unwrap();
            assert_eq!(policy.auth_schemes.as_deref(), Some("basic"));
            assert_eq!(policy.certificates, [vec![2], vec![0]]);
        })();
        std::fs::remove_dir_all(directory).unwrap();
        result
    }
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
