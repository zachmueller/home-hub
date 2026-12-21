//! Fails if a Modbus write function appears anywhere in this crate's
//! source, the rule the old logger kept. The firmware must never be able to
//! write to the inverter.
//!
//! The write functions are 5 (write single coil), 6 (write single
//! register), 15 (write multiple coils), 16 (write multiple registers), 21
//! (write file record), 22 (mask write register) and 23 (read/write multiple
//! registers). A decimal 5 or 16 is everywhere in ordinary code, so this
//! looks for the forms a function code would actually take:
//!
//! - any hex literal or `\x` escape with one of those values
//! - any decimal one of those values right after `fc` or "function code"
//! - a name for a write function, such as `write_single` or `WriteMultiple`
//! - a `FunctionCode` variant other than 3 or 4
//!
//! The structural guarantee is in `src/modbus.rs`: a request can only be
//! built from `FunctionCode`, which has two read variants. This test stops
//! anyone adding a third, or sending raw bytes some other way.

use std::fs;
use std::path::{Path, PathBuf};

const WRITE_CODES: [u128; 7] = [5, 6, 15, 16, 21, 22, 23];

const WRITE_NAMES: [&str; 12] = [
    "write_single",
    "writesingle",
    "write_multiple",
    "writemultiple",
    "write_coil",
    "writecoil",
    "write_register",
    "writeregister",
    "write_file",
    "mask_write",
    "maskwrite",
    "readwritemultiple",
];

/// Every source file in the crate, apart from this one and the data the
/// tables are generated from (register descriptions aren't code).
fn sources() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("build.rs"), root.join("Cargo.toml")];
    let mut dirs = vec![
        root.join("src"),
        root.join("tests"),
        root.join("examples"),
        root.join("benches"),
    ];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs" || e == "toml")
                && path.file_name().unwrap() != "no_write_function_codes.rs"
            {
                files.push(path);
            }
        }
    }
    files.push(root.join("data/fields.toml"));
    files
}

/// The numbers written as hex literals (`0x10`, `0x0F_u8`) or `\x`
/// escapes in `line`.
fn hex_numbers(line: &str) -> Vec<u128> {
    let mut out = Vec::new();
    for prefix in ["0x", "\\x"] {
        for (at, _) in line.match_indices(prefix) {
            if prefix == "0x"
                && line[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                continue;
            }
            let digits: String = line[at + 2..]
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                .filter(|c| *c != '_')
                .collect();
            if let Ok(value) = u128::from_str_radix(&digits, 16) {
                out.push(value);
            }
        }
    }
    out
}

/// The decimal numbers written right after `fc` or "function code" in
/// `line`, as in `fc6`, `fc: 16` or "function code 5".
fn function_code_numbers(line: &str) -> Vec<u128> {
    let mut out = Vec::new();
    for marker in ["fc", "function code", "function_code", "functioncode"] {
        for (at, _) in line.match_indices(marker) {
            if line[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphabetic())
            {
                continue;
            }
            let rest =
                line[at + marker.len()..].trim_start_matches([' ', ':', '=', '(', '\t', '"']);
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(value) = digits.parse() {
                out.push(value);
            }
        }
    }
    out
}

fn problems(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut in_function_code_enum = false;
    for (number, line) in source.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let at = |what: String| format!("line {}: {what}: {}", number + 1, line.trim());
        for value in hex_numbers(&lower) {
            if WRITE_CODES.contains(&value) {
                found.push(at(format!("hex {value}")));
            }
        }
        for value in function_code_numbers(&lower) {
            if WRITE_CODES.contains(&value) {
                found.push(at(format!("function code {value}")));
            }
        }
        for name in WRITE_NAMES {
            if lower.replace("::", "").contains(name) {
                found.push(at(format!("`{name}`")));
            }
        }
        if line.contains("enum FunctionCode") {
            in_function_code_enum = true;
        } else if in_function_code_enum {
            if line.trim_start().starts_with('}') {
                in_function_code_enum = false;
            } else if let Some((_, value)) = line.split_once('=') {
                let value = value.trim().trim_end_matches(',');
                if value != "3" && value != "4" {
                    found.push(at("a FunctionCode that isn't 3 or 4".to_owned()));
                }
            }
        }
    }
    found
}

#[test]
fn no_write_function_code_appears_in_the_source() {
    let files = sources();
    assert!(files.len() > 5, "found only {files:?}");
    let mut found = Vec::new();
    for path in files {
        let source = fs::read_to_string(&path).unwrap();
        for problem in problems(&source) {
            found.push(format!("{}: {problem}", path.display()));
        }
    }
    assert!(
        found.is_empty(),
        "write function codes:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_finds_each_form() {
    for bad in [
        "let fc = 0x06;",
        "frame[7] = 0x10;",
        "b\"\\x0f\"",
        "const WRITE: u8 = 0x0010_u8;",
        "send(fc: 16)",
        "fc6",
        "// function code 5",
        "fn write_single_register() {}",
        "WriteMultipleRegisters",
        "enum FunctionCode {\n    ReadHolding = 3,\n    WriteSingle = 6,\n}",
        "enum FunctionCode {\n    Sneaky = 23,\n}",
    ] {
        assert!(!problems(bad).is_empty(), "missed {bad:?}");
    }
    for fine in [
        "let count = 16;",
        "0x7FFF",
        "fc4 and fc3",
        "the function returns 5 values",
        "addr 0x1005",
        "enum FunctionCode {\n    ReadHoldingRegisters = 3,\n    ReadInputRegisters = 4,\n}",
    ] {
        assert!(
            problems(fine).is_empty(),
            "flagged {fine:?}: {:?}",
            problems(fine)
        );
    }
}
