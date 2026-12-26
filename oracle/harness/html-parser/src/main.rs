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

fn grade(actual: String, expected: &str) -> &'static str {
    if actual == expected { "pass" } else { "mismatch" }
}

fn compare(cx: &Context, id: &str, source: &str, expected: &str) {
    let stock = match vanadium(cx, source) {
        Ok(tree) => grade(dump(&tree), expected),
        Err(web_dom::Error::Unsupported(_)) => "unsupported",
        Err(_) => "limit",
    };
    print!("{id}\t{stock}");
    for arena in [lady::parse(source), html5ever(source)] {
        let raw = grade(arena.dump(), expected);
        let live = match project(cx, &arena) {
            Ok(tree) => grade(dump(&tree), expected),
            Err(reason) => reason,
        };
        print!("\t{raw}\t{live}");
    }
    println!();
}

fn parse_dat(cx: &Context, path: &str) {
    let file = std::fs::read_to_string(path).unwrap();
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    let mut sections: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut part = "";
    let mut number = 0;
    let source = file.strip_suffix('\n').unwrap_or(&file);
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

fn markup(cx: &Context, path: &str) {
    let source = std::fs::read_to_string(path).unwrap();
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    let stock = vanadium(cx, &source).map(|tree| serialize(&tree));
    print!("{name}\t{}", stock.as_deref().unwrap_or("unsupported"));
    for arena in [lady::parse(&source), html5ever(&source)] {
        let output = project(cx, &arena).map(|tree| serialize(&tree));
        print!("\t{}", output.as_deref().unwrap_or_else(|reason| reason));
    }
    println!();
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("dat") => {
            let cx = Context::new(64 << 20, false).unwrap();
            for path in args { parse_dat(&cx, &path); }
        }
        Some("dom") => {
            let cx = Context::new(16 << 20, false).unwrap();
            for path in args { markup(&cx, &path); }
        }
        Some("live") => live::test(),
        _ => panic!("expected dat, dom or live"),
    }
}
