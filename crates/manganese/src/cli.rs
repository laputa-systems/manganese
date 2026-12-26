use std::ffi::{OsStr, OsString};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command { Help, Version, DumpDom, Screenshot, DevTools(u16) }

struct Flag {
    command: Command,
    names: &'static [&'static str],
    description: &'static str,
}

const HEADLESS: &str = "--headless";
const INPUT: &str = "-";
const PORT: &str = "--remote-debugging-port";
const ADDRESS: &str = "--remote-debugging-address";
const LOOPBACK: &str = "127.0.0.1";
const FLAGS: &[Flag] = &[
    Flag { command: Command::Help, names: &["--help", "-h"], description: "Show this help and exit." },
    Flag { command: Command::Version, names: &["--version", "-v"], description: "Print the version and source revision." },
    Flag { command: Command::DumpDom, names: &["--dump-dom"], description: "Write serialized UTF-8 HTML to stdout." },
    Flag { command: Command::Screenshot, names: &["--screenshot"], description: "Write an 800 by 600 PNG to stdout." },
    Flag { command: Command::DevTools(0), names: &[PORT], description: "Listen for DevTools on PORT (0 to allocate). Print the WebSocket URL to stderr." },
];

impl Flag {
    fn usage(&self) -> String {
        let name = self.names[0];
        match self.command {
            Command::Help | Command::Version => name.into(),
            Command::DumpDom | Command::Screenshot => format!("{HEADLESS} {name} {INPUT}"),
            Command::DevTools(port) => format!("{HEADLESS} {name}={port}"),
        }
    }
}

pub fn help() -> String {
    let mut text = String::from("Usage\n");
    for flag in FLAGS {
        if matches!(flag.command, Command::DevTools(_)) {
            writeln!(text, "  manganese {HEADLESS} {PORT}=PORT [{ADDRESS}={LOOPBACK}] [about:blank]").unwrap();
        } else {
            writeln!(text, "  manganese {}", flag.usage()).unwrap();
        }
    }
    writeln!(text, "\nOptions\n  {HEADLESS:20} Render without a window. Required for HTML input.").unwrap();
    for flag in FLAGS {
        writeln!(text, "  {:20} {}", flag.names.join(", "), flag.description).unwrap();
    }
    writeln!(text, "  {ADDRESS}  Optional. Only {LOOPBACK} (the default) is accepted.").unwrap();
    writeln!(text, "  {:20} Optional starting page for DevTools (default).", "about:blank").unwrap();
    writeln!(text, "  {INPUT:20} Read up to 1 MiB of UTF-8 HTML from stdin.").unwrap();
    text.push_str("\nUse one form above. No arguments show help. Options cannot repeat.\n\
                   Use -- to end options before the input. No environment settings.\n\
                   Exit codes are 0 for success, 1 for failure, 2 for usage and 3 for an\n\
                   unsupported page. Ctrl-C stops after the current operation (exit 130).\n\
                   A second Ctrl-C forces exit. Discard partial output and run again.\n\
                   DevTools grants local clients full control of the browser.\n\nExamples\n");
    for flag in FLAGS {
        let args = flag.usage();
        match flag.command {
            Command::Help | Command::Version | Command::DevTools(_) => writeln!(text, "  manganese {args}"),
            Command::DumpDom | Command::Screenshot => {
                let output = if flag.command == Command::Screenshot { " >page.png" } else { "" };
                writeln!(text, "  printf '%s' '<div></div>' | manganese {args}{output}")
            }
        }.unwrap();
    }
    text.push_str("\nReport problems at https://github.com/laputa-systems/manganese/issues\n");
    text
}

pub fn version() -> String {
    let revision = option_env!("MANGANESE_REVISION").unwrap_or("unversioned");
    format!("Manganese {} (git {revision})\n", env!("CARGO_PKG_VERSION"))
}

fn option(arg: &OsStr) -> Option<Command> {
    FLAGS.iter().find(|flag| flag.names.iter().any(|name| arg == *name)).map(|flag| flag.command)
}

fn debugger(mut args: std::slice::Iter<'_, OsString>) -> Result<Command, String> {
    let mut port = None;
    let mut address = None;
    while let Some(arg) = args.next() {
        if arg == "about:blank" || arg == "--" {
            if arg == "--" && args.as_slice().first().is_some_and(|s| s == "about:blank") {
                args.next();
            }
            if let Some(extra) = args.next() { return Err(format!("unexpected argument {extra:?}")); }
            break;
        }
        let Some(arg) = arg.to_str() else { return Err(format!("invalid argument {arg:?}")); };
        let (key, raw) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        let mut value = || {
            raw.or_else(|| args.next()?.to_str()).ok_or_else(|| format!("missing value after {key}"))
        };
        match key {
            PORT if port.is_none() => {
                let text = value()?;
                if !text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("invalid {key} {text:?}"));
                }
                port = Some(text.parse().map_err(|_| format!("invalid {key} {text:?}"))?);
            }
            ADDRESS if address.is_none() => {
                let text = value()?;
                if text != LOOPBACK { return Err(format!("{key} requires {LOOPBACK}, got {text:?}")); }
                address = Some(text);
            }
            PORT | ADDRESS => return Err(format!("repeated {key}")),
            _ => return Err(format!("unexpected argument {arg:?}")),
        }
    }
    port.map(Command::DevTools).ok_or_else(|| format!("missing {PORT}"))
}

pub fn parse(args: &[OsString]) -> Result<Command, String> {
    if args.is_empty() || args.iter().take_while(|s| *s != "--").any(|s| option(s) == Some(Command::Help)) {
        return Ok(Command::Help);
    }
    if let [arg] = args && option(arg) == Some(Command::Version) { return Ok(Command::Version); }
    let mut args = args.iter();
    let head = args.next().unwrap();
    if head != HEADLESS { return Err(format!("expected {HEADLESS}, got {head:?}")); }
    if let Some(name) = args.as_slice().first().and_then(|arg| arg.to_str())
        && matches!(name.split('=').next(), Some(PORT | ADDRESS)) {
        return debugger(args);
    }
    let action = args.next().ok_or_else(|| format!("missing action after {HEADLESS}"))?;
    let Some(command @ (Command::DumpDom | Command::Screenshot)) = option(action) else {
        return Err(format!("unexpected action {action:?}"));
    };
    let mut source = args.next();
    if source.is_some_and(|s| s == "--") { source = args.next(); }
    match source {
        Some(s) if s == INPUT => {}
        Some(s) => return Err(format!("expected {INPUT}, got {s:?}")),
        None => return Err(format!("missing input {INPUT} after {action:?}")),
    }
    if let Some(arg) = args.next() { return Err(format!("unexpected argument {arg:?}")); }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devtools_requires_one_loopback_listener() {
        let check = |line: &str| parse(&line.split_ascii_whitespace().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(check("--headless --remote-debugging-port=65535 -- about:blank"), Ok(Command::DevTools(65535)));
        assert_eq!(check("--headless --remote-debugging-address 127.0.0.1 --remote-debugging-port 0"), Ok(Command::DevTools(0)));
        for flags in [
            "--remote-debugging-port", "--remote-debugging-port=", "--remote-debugging-port=-1",
            "--remote-debugging-port=65536", "--remote-debugging-port=+2",
            "--remote-debugging-address=0.0.0.0 --remote-debugging-port=3",
            "--remote-debugging-port=0 --remote-debugging-address localhost",
            "--remote-debugging-port 1 --remote-debugging-port 2",
            "--remote-debugging-address 127.0.0.1",
            "--remote-debugging-port 0 about:blank about:blank",
            "--remote-debugging-port 0 --dump-dom -",
            "--remote-debugging-port 0 -- http://localhost/",
        ] {
            assert!(check(&format!("--headless {flags}")).is_err(), "{flags}");
        }
    }

    #[test]
    fn every_example_selects_its_command() {
        let mut names = std::collections::HashSet::from([HEADLESS]);
        for flag in FLAGS {
            for name in flag.names { assert!(names.insert(name)); }
            let args = flag.usage().split_ascii_whitespace().map(OsString::from).collect::<Vec<_>>();
            assert_eq!(parse(&args), Ok(flag.command));
        }
    }
}
