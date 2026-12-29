#![allow(dead_code)]

use std::fs;
use std::path::PathBuf;

pub fn fixture_lines(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/protocol")
        .join(name);
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read fixture {name}: {error}"))
        .lines()
        .map(str::to_owned)
        .collect()
}
