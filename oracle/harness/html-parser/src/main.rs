//! Offline HTML tree comparison. Only live::test executes scripts.

mod bridge;
mod lady;
mod live;
mod sink;

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use html5ever::tendril::TendrilSink;
use js_engine::Context;
use web_dom::{Data, Tree};

use bridge::Bridge;
use sink::{Arena, Sink};

fn line(text: &mut String, depth: usize, data: &str) {
    write!(text, "\n|{:width$}{data}", "", width = depth * 2 - 1).unwrap();
}

fn attrs(text: &mut String, depth: usize, mut attributes: Vec<(String, String)>) {
    attributes.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    for (key, value) in attributes {
        line(text, depth + 1, &format!("{key}=\"{value}\""));
    }
}

fn dump(tree: &Tree<'_>) -> String {
    let mut text = String::from("#document");
    let mut stack = vec![tree.count()];
    for number in 1..tree.count() {
        let node = tree.node(number).unwrap();
        while number >= *stack.last().unwrap() { stack.pop(); }
        let depth = stack.len();
        match &*node.data() {
            Data::Document => panic!("multiple document nodes"),
            Data::Doctype => line(&mut text, depth, "<!DOCTYPE html>"),
            Data::Comment(s) => line(&mut text, depth, &format!("<!-- {s} -->")),
            Data::Text(s) => line(&mut text, depth, &format!("\"{s}\"")),
            Data::Element(element) => {
                line(&mut text, depth, &format!("<{}>", element.tag));
                attrs(&mut text, depth, element.attributes.as_slice().to_vec());
                stack.push(node.end());
            }
        }
    }
    text
}

fn vanadium<'a>(cx: &'a Context, source: &str) -> web_dom::Result<Tree<'a>> {
    web_html::parse_with_scripts(cx, source.as_bytes(), |_, _| Ok(()))
}

fn html5ever(source: &str) -> Arena {
    html5ever::parse_document(Sink::default(), Default::default()).one(source)
}

fn project<'a>(cx: &'a Context, arena: &Arena) -> bridge::Result<Tree<'a>> {
    let mut host = Bridge::new(cx)?;
    host.project(arena, true)?;
    Ok(host.tree)
}

enum Grade {
    Pass,
    Mismatch,
    Unsupported,
    Limit,
    Rejected(bridge::Rejection),
}

impl std::fmt::Display for Grade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Pass => "pass",
            Self::Mismatch => "mismatch",
            Self::Unsupported => "unsupported",
            Self::Limit => "limit",
            Self::Rejected(reason) => reason.label(),
        })
    }
}

fn grade(actual: String, expected: &str) -> Grade {
    if actual == expected { Grade::Pass } else { Grade::Mismatch }
}

fn compare(cx: &Context, id: &str, source: &str, expected: &str) {
    let stock = match vanadium(cx, source) {
        Ok(tree) => grade(dump(&tree), expected),
        Err(web_dom::Error::Unsupported(_)) => Grade::Unsupported,
        Err(_) => Grade::Limit,
    };
    print!("{id}\t{stock}");
    for arena in [lady::parse(source), html5ever(source)] {
        let raw = grade(arena.dump(), expected);
        let live = match project(cx, &arena) {
            Ok(tree) => grade(dump(&tree), expected),
            Err(reason) => Grade::Rejected(reason),
        };
        print!("\t{raw}\t{live}");
    }
    println!();
}

fn parse_dat(cx: &Context, name: &str, file: &str) {
    let mut sections: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut part = "";
    let mut number = 0;
    let source = file.strip_suffix('\n').unwrap_or(file);
    for row in source.split('\n').chain(["#description"]) {
        if let Some(heading) = row.strip_prefix('#') {
            if (heading == "description" || heading == "data" && part != "description")
                && sections.contains_key("data") {
                number += 1;
                let id = format!("{name}:{number}");
                if sections.contains_key("document-fragment") {
                    println!("{id}\tfragment");
                } else if name.starts_with("scripted") || sections.contains_key("script-on")
                    || sections.contains_key("script-off") {
                    println!("{id}\tscript-mode");
                } else {
                    let mut expected = sections["document"].join("\n");
                    if expected.ends_with('\n') { expected.pop(); }
                    compare(cx, &id, &sections["data"].join("\n"), &format!("#document\n{expected}"));
                }
                sections.clear();
            }
            part = heading;
            assert!(sections.insert(part, Vec::new()).is_none(), "{name}: duplicate section {part}");
        } else if !part.is_empty() {
            sections.get_mut(part).unwrap().push(row);
        }
    }
}

fn serialize(tree: &Tree<'_>) -> String {
    let html = web_html::serialize(tree).unwrap();
    let mut result = String::new();
    for byte in html.bytes() { write!(result, "{byte:02x}").unwrap(); }
    result
}

fn markup(cx: &Context, name: &str, source: &str) {
    let stock = vanadium(cx, source).map(|tree| serialize(&tree));
    print!("{name}\t{}", stock.as_deref().unwrap_or("unsupported"));
    for arena in [lady::parse(source), html5ever(source)] {
        let output = project(cx, &arena).map(|tree| serialize(&tree));
        print!("\t{}", output.as_deref().unwrap_or_else(|reason| reason.label()));
    }
    println!();
}

type Reader = fn(&Context, &str, &str);

struct Mode {
    name: &'static str,
    purpose: &'static str,
    input: Option<(&'static str, usize, Reader)>,
}

const MODES: &[Mode] = &[
    Mode { name: "dat", purpose: "Compare WPT tree-construction dumps (TSV)", input: Some(("tests1.dat", 64, parse_dat)) },
    Mode { name: "dom", purpose: "Serialize local HTML documents as hex (TSV)", input: Some(("page.html", 16, markup)) },
    Mode { name: "live", purpose: "Exercise built-in script checkpoints", input: None },
];

fn help() {
    println!("Usage: parser-probe COMMAND [FILE...]\n\nOptions:\n  -h, --help  Print this help\n\nCommands:");
    for mode in MODES {
        let name = mode.name;
        let arguments = if mode.input.is_some() { " FILE..." } else { "" };
        println!("  parser-probe {name}{arguments}\n    {}", mode.purpose);
        if let Some((example, _, _)) = mode.input {
            println!("    FILE  One or more pinned UTF-8 fixtures, in report order");
            println!("    Example: parser-probe {name} {example}");
        } else {
            println!("    Example: parser-probe {name}");
        }
    }
}

fn usage(message: &str) -> std::process::ExitCode {
    eprintln!("parser-probe: {message}\nTry 'parser-probe -h' for help.");
    std::process::ExitCode::from(2)
}

fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "-h" || arg == "--help") {
        help();
        return ExitCode::SUCCESS;
    }
    let Some(mode) = MODES.iter().find(|mode| args[0] == mode.name) else {
        return usage(&format!("unknown command {:?}", args[0]));
    };
    let files = &args[1..];
    let Some((_, limit_mib, process)) = mode.input else {
        if let Some(file) = files.first() { return usage(&format!("{} takes no files, got {file:?}", mode.name)); }
        live::test();
        return ExitCode::SUCCESS;
    };
    if files.is_empty() { return usage(&format!("{} requires at least one FILE", mode.name)); }
    let Ok(cx) = Context::new(limit_mib << 20, false) else {
        eprintln!("parser-probe: failed to create JavaScript context");
        return ExitCode::FAILURE;
    };
    for file in files {
        let path = Path::new(file);
        let Some(name) = path.file_name().and_then(|s| s.to_str()).filter(|s| !s.contains(['\n', '\r', '\t'])) else {
            return usage(&format!("invalid TSV filename {file:?}"));
        };
        match std::fs::read_to_string(path) {
            Ok(source) => process(&cx, name, &source),
            Err(error) => {
                eprintln!("parser-probe: cannot read {file:?}: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
