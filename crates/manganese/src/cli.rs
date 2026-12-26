use std::ffi::{OsStr, OsString};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command { Help, Version, DumpDom, Screenshot }

struct Flag {
    command: Command,
    names: &'static [&'static str],
    description: &'static str,
}

const HEADLESS: &str = "--headless";
const INPUT: &str = "-";
const FLAGS: &[Flag] = &[
    Flag { command: Command::Help, names: &["--help", "-h"], description: "Show this help and exit." },
    Flag { command: Command::Version, names: &["--version", "-v"], description: "Print the version and source revision." },
    Flag { command: Command::DumpDom, names: &["--dump-dom"], description: "Write serialized UTF-8 HTML to stdout." },
    Flag { command: Command::Screenshot, names: &["--screenshot"], description: "Write an 800 by 600 PNG to stdout." },
];

impl Flag {
    fn usage(&self) -> String {
        let name = self.names[0];
        match self.command {
            Command::Help | Command::Version => name.into(),
            Command::DumpDom | Command::Screenshot => format!("{HEADLESS} {name} {INPUT}"),
        }
    }
}

pub fn help() -> String {
    let mut text = String::from("Usage\n");
    for flag in FLAGS {
        writeln!(text, "  manganese {}", flag.usage()).unwrap();
    }
    writeln!(text, "\nOptions\n  {HEADLESS:20} Render without a window. Required for HTML input.").unwrap();
    for flag in FLAGS {
        writeln!(text, "  {:20} {}", flag.names.join(", "), flag.description).unwrap();
    }
    writeln!(text, "  {INPUT:20} Read up to 1 MiB of UTF-8 HTML from stdin.").unwrap();
    text.push_str("\nUse one form above. No arguments show help. Options cannot repeat.\n\
                   Use -- to end options before the input. No environment settings.\n\
                   Exit codes are 0 for success, 1 for failure, 2 for usage and 3 for an\n\
                   unsupported page. On interruption discard stdout and run again.\n\nExamples\n");
    for flag in FLAGS {
        let args = flag.usage();
        match flag.command {
            Command::Help | Command::Version => writeln!(text, "  manganese {args}"),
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

pub fn parse(args: &[OsString]) -> Result<Command, String> {
    if args.is_empty() || args.iter().take_while(|s| *s != "--").any(|s| option(s) == Some(Command::Help)) {
        return Ok(Command::Help);
    }
    if let [arg] = args && option(arg) == Some(Command::Version) { return Ok(Command::Version); }
    let mut args = args.iter();
    let head = args.next().unwrap();
    if head != HEADLESS { return Err(format!("expected {HEADLESS}, got {head:?}")); }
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
    fn every_example_selects_its_command() {
        let mut names = std::collections::HashSet::from([HEADLESS]);
        for flag in FLAGS {
            for name in flag.names { assert!(names.insert(name)); }
            let args = flag.usage().split_ascii_whitespace().map(OsString::from).collect::<Vec<_>>();
            assert_eq!(parse(&args), Ok(flag.command));
        }
    }
}
