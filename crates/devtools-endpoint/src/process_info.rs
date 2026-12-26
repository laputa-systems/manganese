use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;

pub(crate) fn snapshot() -> Option<String> {
    let browser = std::process::id();
    let cpu = cpu_time(browser, None)?;
    let mut result = format!(r#"{{"processInfo":[{{"type":"browser","id":{browser},"cpuTime":{cpu}}}"#);
    let children: BTreeSet<u32> = fs::read_dir("/proc/self/task").into_iter().flatten()
        .filter_map(Result::ok)
        .filter_map(|task| fs::read_to_string(task.path().join("children")).ok())
        .flat_map(|list| list.split_ascii_whitespace().filter_map(|pid| pid.parse().ok()).collect::<Vec<_>>())
        .collect();
    for pid in children {
        match role(pid) {
            Some(Role::RendererLauncher) => {
                if let Ok(children) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                    for renderer in children.split_ascii_whitespace().filter_map(|child| child.parse().ok()) {
                        if matches!(role(renderer), Some(Role::Renderer)) {
                            append_renderer(&mut result, renderer, pid);
                        }
                    }
                }
            }
            Some(Role::Renderer) => append_renderer(&mut result, pid, browser),
            Some(Role::Network) => {
                if let Some(cpu) = cpu_time(pid, Some(browser)) {
                    let _ = write!(result, r#",{{"type":"network.mojom.NetworkService","id":{pid},"cpuTime":{cpu}}}"#);
                }
            }
            None => (),
        }
    }
    result.push_str("]}");
    Some(result)
}

fn append_renderer(result: &mut String, renderer: u32, parent: u32) {
    if let Some(cpu) = cpu_time(renderer, Some(parent)) {
        let _ = write!(result, r#",{{"type":"renderer","id":{renderer},"cpuTime":{cpu}}}"#);
    }
}

enum Role { RendererLauncher, Renderer, Network }

fn role(pid: u32) -> Option<Role> {
    let argv = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    match argv.split(|byte| *byte == 0).nth(1)? {
        b"--renderer-role" => Some(Role::RendererLauncher),
        b"--type=renderer" | b"--page" => Some(Role::Renderer),
        b"--network-role" | b"--network" => Some(Role::Network),
        _ => None,
    }
}

fn cpu_time(pid: u32, parent: Option<u32>) -> Option<f64> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end_of_name = stat.iter().rposition(|&byte| byte == b')')?;
    let mut fields = std::str::from_utf8(&stat[end_of_name + 1..]).ok()?.split_ascii_whitespace();
    if fields.next()? == "Z" { return None; }
    let ppid = fields.next()?.parse::<u32>().ok()?;
    if parent.is_some_and(|expected| ppid != expected) { return None; }
    let user = fields.nth(9)?.parse::<u64>().ok()?;
    let system = fields.next()?.parse::<u64>().ok()?;
    // The x86-64 Linux /proc stat CPU counters use 100 USER_HZ ticks per second.
    Some(user.saturating_add(system) as f64 / 100.0)
}
