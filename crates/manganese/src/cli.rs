use devtools_endpoint::cdp::UserAgentPolicy;
use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Help, Version, DumpDom, Screenshot,
    DevTools { port: u16, profile: Option<PathBuf>, user_agent: UserAgentPolicy },
}

#[derive(Clone, Copy)]
struct Argument {
    names: &'static [&'static str],
    value: Option<&'static str>,
    description: &'static str,
}

impl Argument {
    fn name(self) -> &'static str { self.names[0] }
    fn matches(self, arg: &OsStr) -> bool { self.names.iter().any(|name| arg == *name) }

    fn syntax(self) -> String {
        match self.value {
            Some(value) => format!("{}={value}", self.name()),
            None => self.name().into(),
        }
    }
}

const fn literal(names: &'static [&'static str], description: &'static str) -> Argument {
    Argument { names, value: None, description }
}

const HEADLESS: Argument = literal(&["--headless"], "Render without a window.");
const INPUT: Argument = literal(&["-"], "Read up to 1 MiB of UTF-8 HTML from stdin.");
const PORT: Argument = Argument {
    names: &["--remote-debugging-port"], value: Some("PORT"),
    description: "Listen for DevTools on PORT (0 to allocate). Print the WebSocket URL to stderr.",
};
const ADDRESS: Argument = Argument {
    names: &["--remote-debugging-address"], value: Some("127.0.0.1"),
    description: "Use the loopback address (required if specified).",
};
const AGENT_POLICY: Argument = Argument {
    names: &["--user-agent-policy"], value: Some("configurable|native-only"),
    description: "Allow DevTools user-agent overrides (configurable, the default) or refuse them (native-only).",
};
const PROFILE: Argument = Argument {
    names: &["--user-data-dir"], value: Some("DIR"),
    description: "Persist localStorage only (default: memory only). Create DIR in an existing parent or use your own private 0700 directory. One browser at a time.",
};
pub const BLANK: &str = "about:blank";
const START: Argument = literal(&[BLANK], "Optional starting page for DevTools (default).");

struct Form {
    command: Command,
    action: Argument,
}

const FORMS: &[Form] = &[
    Form { command: Command::Help, action: literal(&["--help", "-h"], "Show this help and exit.") },
    Form { command: Command::Version, action: literal(&["--version", "-v"], "Print the version and source revision.") },
    Form { command: Command::DumpDom, action: literal(&["--dump-dom"], "Write serialized UTF-8 HTML to stdout.") },
    Form { command: Command::Screenshot, action: literal(&["--screenshot"], "Write an 800 by 600 PNG to stdout.") },
    Form { command: Command::DevTools { port: 0, profile: None, user_agent: UserAgentPolicy::Configurable }, action: PORT },
];

impl Form {
    fn usage(&self, example: bool) -> String {
        let name = self.action.name();
        let headless = HEADLESS.name();
        match self.command {
            Command::Help | Command::Version => name.into(),
            Command::DumpDom | Command::Screenshot => format!("{headless} {name} {}", INPUT.name()),
            Command::DevTools { port, .. } if example => format!("{headless} {name}={port}"),
            Command::DevTools { .. } => format!("{headless} {} [{}] [{}] [{}] [{}]",
                self.action.syntax(), ADDRESS.syntax(), PROFILE.syntax(), AGENT_POLICY.syntax(), START.syntax()),
        }
    }
}

fn arguments() -> impl Iterator<Item = Argument> {
    std::iter::once(HEADLESS).chain(FORMS.iter().map(|form| form.action)).chain([ADDRESS, PROFILE, AGENT_POLICY, START, INPUT])
}

pub fn help() -> String {
    let mut text = String::from("Usage\n");
    for form in FORMS { writeln!(text, "  manganese {}", form.usage(false)).unwrap(); }
    text.push_str("\nOptions\n");
    for arg in arguments() {
        let names = if arg.value.is_some() { arg.syntax() } else { arg.names.join(", ") };
        writeln!(text, "  {names:20} {}", arg.description).unwrap();
    }
    text.push_str("\nUse one form above. No arguments show help. Options cannot repeat.\n\
                   Use -- to end options before the input. No environment settings.\n\
                   Exit codes are 0 for success, 1 for failure, 2 for usage and 3 for an\n\
                   unsupported page. Ctrl-C stops after the current operation (exit 130).\n\
                   A second Ctrl-C forces exit. Discard partial output and run again.\n\
                   DevTools grants local clients full control of the browser.\n\nExamples\n");
    for flag in FORMS {
        let args = flag.usage(true);
        match flag.command {
            Command::Help | Command::Version | Command::DevTools { .. } => writeln!(text, "  manganese {args}"),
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
    FORMS.iter().find(|flag| flag.action.matches(arg)).map(|flag| flag.command.clone())
}

fn split_option(arg: &OsStr) -> Option<(&str, Option<&OsStr>)> {
    let bytes = arg.as_bytes();
    match bytes.iter().position(|&byte| byte == b'=') {
        Some(i) => Some((str::from_utf8(&bytes[..i]).ok()?, Some(OsStr::from_bytes(&bytes[i+1..])))),
        None => Some((arg.to_str()?, None)),
    }
}

fn is_debugger(name: &str) -> bool {
    [PORT, ADDRESS, PROFILE, AGENT_POLICY].iter().any(|flag| flag.matches(name.as_ref()))
}

fn debugger(mut args: std::slice::Iter<'_, OsString>) -> Result<Command, String> {
    let mut port = None;
    let mut address = None;
    let mut profile = None;
    let mut user_agent = None;
    while let Some(arg) = args.next() {
        if START.matches(arg) || arg == "--" {
            if arg == "--" && args.as_slice().first().is_some_and(|s| START.matches(s)) {
                args.next();
            }
            if let Some(extra) = args.next() { return Err(format!("unexpected argument {extra:?}")); }
            break;
        }
        let Some((key, raw)) = split_option(arg) else { return Err(format!("invalid argument {arg:?}")); };
        let mut value = || {
            raw.or_else(|| args.next().map(OsString::as_os_str)).ok_or_else(|| format!("missing value after {key}"))
        };
        match key {
            key if PORT.matches(key.as_ref()) && port.is_none() => {
                let value = value()?;
                let text = value.to_str().ok_or_else(|| format!("invalid {key} {value:?}"))?;
                if !text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("invalid {key} {text:?}"));
                }
                port = Some(text.parse().map_err(|_| format!("invalid {key} {text:?}"))?);
            }
            key if ADDRESS.matches(key.as_ref()) && address.is_none() => {
                let text = value()?;
                if ADDRESS.value != text.to_str() { return Err(format!("expected {}, got {text:?}", ADDRESS.syntax())); }
                address = Some(text);
            }
            key if AGENT_POLICY.matches(key.as_ref()) && user_agent.is_none() => {
                let text = value()?;
                user_agent = Some(match text.to_str() {
                    Some("configurable") => UserAgentPolicy::Configurable,
                    Some("native-only") => UserAgentPolicy::NativeOnly,
                    _ => return Err(format!("expected {}, got {text:?}", AGENT_POLICY.syntax())),
                });
            }
            key if PROFILE.matches(key.as_ref()) && profile.is_none() => {
                let directory = value()?;
                if directory.is_empty() || directory.as_bytes().starts_with(b"--") {
                    return Err(format!("expected {}, got {directory:?}", PROFILE.syntax()));
                }
                profile = Some(PathBuf::from(directory));
            }
            key if is_debugger(key) => return Err(format!("repeated {key}")),
            _ => return Err(format!("unexpected argument {arg:?}")),
        }
    }
    let port = port.ok_or_else(|| format!("missing {}", PORT.name()))?;
    Ok(Command::DevTools { port, profile, user_agent: user_agent.unwrap_or(UserAgentPolicy::Configurable) })
}

pub fn parse(args: &[OsString]) -> Result<Command, String> {
    if args.is_empty() || args.iter().take_while(|s| *s != "--").any(|s| option(s) == Some(Command::Help)) {
        return Ok(Command::Help);
    }
    if let [arg] = args && option(arg) == Some(Command::Version) { return Ok(Command::Version); }
    let mut args = args.iter();
    let head = args.next().unwrap();
    if !HEADLESS.matches(head) { return Err(format!("expected {}, got {head:?}", HEADLESS.name())); }
    if let Some((name, _)) = args.as_slice().first().and_then(|arg| split_option(arg))
        && is_debugger(name) {
        return debugger(args);
    }
    let action = args.next().ok_or_else(|| format!("missing action after {}", HEADLESS.name()))?;
    let Some(command @ (Command::DumpDom | Command::Screenshot)) = option(action) else {
        return Err(format!("unexpected action {action:?}"));
    };
    let mut source = args.next();
    if source.is_some_and(|s| s == "--") { source = args.next(); }
    match source {
        Some(s) if INPUT.matches(s) => {}
        Some(s) => return Err(format!("expected {}, got {s:?}", INPUT.name())),
        None => return Err(format!("missing input {} after {action:?}", INPUT.name())),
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
        assert_eq!(check("--headless --remote-debugging-port=65535 -- about:blank"), Ok(Command::DevTools { port: 65535, profile: None, user_agent: UserAgentPolicy::Configurable }));
        assert_eq!(check("--headless --remote-debugging-address 127.0.0.1 --remote-debugging-port 0"), Ok(Command::DevTools { port: 0, profile: None, user_agent: UserAgentPolicy::Configurable }));
        for option in ["--user-data-dir=profile", "--user-data-dir profile"] {
            assert_eq!(check(&format!("--headless {option} --remote-debugging-port 9")),
                Ok(Command::DevTools { port: 9, profile: Some("profile".into()), user_agent: UserAgentPolicy::Configurable }));
        }
        assert_eq!(check("--headless --user-agent-policy configurable --remote-debugging-port=9"),
            Ok(Command::DevTools { port: 9, profile: None, user_agent: UserAgentPolicy::Configurable }));
        assert_eq!(check("--headless --user-agent-policy=native-only --remote-debugging-port=9"),
            Ok(Command::DevTools { port: 9, profile: None, user_agent: UserAgentPolicy::NativeOnly }));
        for flags in [
            "--user-agent-policy=native-only", "--remote-debugging-port 9 --user-agent-policy=0",
            "--remote-debugging-port 9 --user-agent-policy",
            "--user-agent-policy=configurable --remote-debugging-port 9 --user-agent-policy=native-only",
            "--remote-debugging-port", "--remote-debugging-port=", "--remote-debugging-port=-1",
            "--remote-debugging-port=65536", "--remote-debugging-port=+2",
            "--remote-debugging-address=0.0.0.0 --remote-debugging-port=3",
            "--remote-debugging-port=0 --remote-debugging-address localhost",
            "--remote-debugging-port 1 --remote-debugging-port 2",
            "--remote-debugging-address 127.0.0.1",
            "--user-data-dir= --remote-debugging-port 0",
            "--user-data-dir --remote-debugging-port 0",
            "--remote-debugging-port 0 --user-data-dir x --user-data-dir=y",
            "--remote-debugging-port 0 --user-data-dir",
            "--remote-debugging-port 0 about:blank about:blank",
            "--remote-debugging-port 0 --dump-dom -",
            "--remote-debugging-port 0 -- http://localhost/",
        ] {
            assert!(check(&format!("--headless {flags}")).is_err(), "{flags}");
        }
    }

    #[test]
    fn both_profile_forms_preserve_non_utf8_paths() {
        let path = OsStr::from_bytes(b"test-\xff=a");
        let mut joined = OsString::from("--user-data-dir=");
        joined.push(path);
        for option in [vec![joined], vec!["--user-data-dir".into(), path.to_owned()]] {
            let mut args = vec!["--headless".into()];
            args.extend(option);
            args.push("--remote-debugging-port=0".into());
            assert_eq!(parse(&args), Ok(Command::DevTools { port: 0, profile: Some(path.into()), user_agent: UserAgentPolicy::Configurable }));
        }
    }

    #[test]
    fn every_example_selects_its_command() {
        let mut names = std::collections::HashSet::new();
        let help = help();
        for arg in arguments() {
            for name in arg.names { assert!(names.insert(name)); }
            assert!(help.contains(&arg.syntax()));
            assert!(help.contains(arg.description));
        }
        for form in FORMS {
            let args = form.usage(true).split_ascii_whitespace().map(OsString::from).collect::<Vec<_>>();
            assert_eq!(parse(&args), Ok(form.command.clone()));
            assert!(help.contains(&form.usage(false)));
        }
    }
}
