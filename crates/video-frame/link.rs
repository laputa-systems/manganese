use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

fn main() {
    assert_eq!(env::var("TARGET").unwrap(), "x86_64-unknown-linux-musl");
    let package = env::var("CARGO_PKG_NAME").unwrap();
    let codec = package.strip_prefix("video-").unwrap();
    let input = format!("../../.work/tmp/video/first/libmn_{codec}.a");
    println!("cargo:rerun-if-changed={input}");
    let archive = fs::read(input).expect("run make video-harness to prepare the pinned static archives");
    let digest = format!("{:x}", Sha256::digest(&archive));
    let expected = include_str!("archives.sha256");
    assert!(expected.lines().any(|line| line == format!("{digest}  libmn_{codec}.a")));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join(format!("libmn_{codec}.a")), archive).unwrap();
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=mn_{codec}");
}
