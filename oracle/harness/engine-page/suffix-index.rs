//! Build the page's read-only index with the browser's pinned URL dependencies.
use publicsuffix::{List, Psl};
use std::collections::BTreeSet;

fn main() {
    let data = include_str!("effective_tld_names.dat");
    let list = List::from_bytes(data.as_bytes()).expect("valid browser suffix data");
    let mut names = BTreeSet::new();
    for token in data.lines().filter_map(|line| line.split_whitespace().next()) {
        if token.starts_with("//") { continue; }
        let rule = token.trim_start_matches('!').trim_start_matches("*.");
        let ascii = idna::domain_to_ascii(rule).expect("ASCII suffix");
        let mut tail = ascii.as_str();
        loop {
            if !names.insert(tail.to_owned()) { break; }
            let Some((_, parent)) = tail.split_once('.') else { break; };
            tail = parent;
        }
    }
    let known = |name: &str| list.suffix(name.as_bytes())
        .is_some_and(|suffix| suffix.as_bytes() == name.as_bytes() && suffix.is_known());
    let mut text = String::new();
    println!("static SUFFIX_ENTRIES: &[SuffixEntry] = &[");
    for name in names {
        let start = text.len();
        let len = name.len();
        let exact = known(&name);
        let children = known(&format!("*.{name}"));
        println!("SuffixEntry {{ start:{start}, len:{len}, exact:{exact}, children:{children} }},");
        text.push_str(&name);
    }
    println!("];");
    println!("static SUFFIX_NAMES: &[u8] = {text:?}.as_bytes();");
}
