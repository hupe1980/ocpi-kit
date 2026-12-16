//! `fuzz-targets`: generate the object list the `wire` fuzz target decodes.
//!
//! The target used to name its objects by hand, and covered 22 of them. A hand-kept list has one
//! failure mode, and it is the one that matters: a new object is added to the model, decodes
//! bytes from a peer in production, and is never fuzzed. So the list is generated from the model
//! itself — every non-generic `pub struct` that derives `Deserialize` in every version module —
//! and CI runs `--check`, which fails when the committed list and the model disagree.
//!
//! The list is a macro, `for_each_object!`, that hands a callback one line per object:
//!
//! ```text
//! ocpi_kit::v2_3_0::cdrs::Cdr => full,
//! ```
//!
//! The word after the arrow says what the object supports beyond decoding: `full` (validate and
//! re-encode), `validated`, `encoded`, or `decoded`. The fuzz target turns the lines into a table
//! of functions and picks one per input with its first byte; `fuzz-corpus` turns the same lines
//! into decoders and tags each seed with the byte of every object it decodes as. One input
//! exercises one type, so the fuzzer's coverage feedback is about that type rather than about
//! which of a hundred decoders happened to accept the bytes first.
//!
//! ```text
//! cargo run -p xtask -- fuzz-targets           # rewrite fuzz/objects.rs
//! cargo run -p xtask -- fuzz-targets --check   # CI: fail when it is out of date
//! ```

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use regex::Regex;

use crate::Failure;

/// The version modules whose objects a peer can send.
const MODULES: &[&str] = &["v2_3_0", "v2_2_1", "v2_1_1"];

/// Where the list lives, relative to the repository root.
pub const OUTPUT: &str = "fuzz/objects.rs";

/// The selector is one byte.
const MAX_OBJECTS: usize = 256;

/// One object the target decodes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Object {
    path: String,
    validated: bool,
    encoded: bool,
}

impl Object {
    fn kind(&self) -> &'static str {
        match (self.validated, self.encoded) {
            (true, true) => "full",
            (true, false) => "validated",
            (false, true) => "encoded",
            (false, false) => "decoded",
        }
    }
}

/// Writes or checks `fuzz/objects.rs`.
///
/// # Errors
///
/// Fails when the source cannot be read, or the list cannot be written.
pub fn run(root: &Path, check: bool) -> Result<bool, Failure> {
    let objects = scan(root)?;
    if objects.len() >= MAX_OBJECTS {
        return Err(format!(
            "{} objects do not fit a one-byte selector; split the wire target by version",
            objects.len()
        )
        .into());
    }
    let generated = render(&objects);
    let path = root.join(OUTPUT);
    let current = std::fs::read_to_string(&path).unwrap_or_default();

    if check {
        if current == generated {
            println!("{OUTPUT}: {} objects, up to date", objects.len());
            return Ok(true);
        }
        println!("{OUTPUT} is out of date with the model; run `cargo run -p xtask -- fuzz-targets`");
        let had: BTreeSet<&str> = current.lines().map(str::trim).collect();
        for object in &objects {
            let line = format!("{} => {},", object.path, object.kind());
            if !had.contains(line.as_str()) {
                println!("  missing: {line}");
            }
        }
        return Ok(false);
    }

    std::fs::write(&path, generated)?;
    println!("{OUTPUT}: {} objects", objects.len());
    Ok(true)
}

/// Every fuzzable object, sorted by path.
fn scan(root: &Path) -> Result<Vec<Object>, Failure> {
    let declaration = Regex::new(r"^pub struct (\w+)(\s*[\{;(]|\s*$)")?;
    let generic = Regex::new(r"^pub struct \w+\s*<")?;
    let validate_impl = Regex::new(r"^impl (?:crate::types::)?Validate for (\w+)\b")?;
    let manual_de = Regex::new(r"Deserialize<'de> for (\w+)\b")?;
    let manual_ser = Regex::new(r"Serialize for (\w+)\b")?;

    let mut objects = Vec::new();
    for module in MODULES {
        let dir = root.join("src").join(module);
        let mut files: Vec<_> = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "rs"))
            .collect();
        files.sort();

        for file in files {
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
            let text = std::fs::read_to_string(&file)?;
            // A test fixture is not a wire object.
            let text = text.split("#[cfg(test)]\nmod tests").next().unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();

            let validated: BTreeSet<&str> = lines
                .iter()
                .filter_map(|l| validate_impl.captures(l))
                .filter_map(|c| c.get(1))
                .map(|m| m.as_str())
                .collect();
            let manually_decoded: BTreeSet<&str> = lines
                .iter()
                .filter_map(|l| manual_de.captures(l))
                .filter_map(|c| c.get(1))
                .map(|m| m.as_str())
                .collect();
            let manually_encoded: BTreeSet<&str> = lines
                .iter()
                .filter_map(|l| manual_ser.captures(l))
                .filter_map(|c| c.get(1))
                .map(|m| m.as_str())
                .collect();

            for (i, line) in lines.iter().enumerate() {
                if generic.is_match(line) {
                    continue;
                }
                let Some(name) = declaration.captures(line).and_then(|c| c.get(1)).map(|m| m.as_str()) else {
                    continue;
                };
                let attributes = attributes_above(&lines, i);
                let derives =
                    |what: &str| attributes.iter().any(|a| a.contains("derive(") && a.contains(what));
                let decodes = derives("Deserialize") || manually_decoded.contains(name);
                if !decodes {
                    continue;
                }
                let module_path =
                    if stem == "mod" { (*module).to_owned() } else { format!("{module}::{stem}") };
                objects.push(Object {
                    path: format!("ocpi_kit::{module_path}::{name}"),
                    validated: validated.contains(name),
                    encoded: derives("Serialize") || manually_encoded.contains(name),
                });
            }
        }
    }
    objects.sort();
    objects.dedup();
    Ok(objects)
}

/// The attribute and doc lines directly above line `i`, joined where an attribute spans lines.
fn attributes_above(lines: &[&str], i: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut pending = String::new();
    for line in lines[..i].iter().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("pub ")
            || trimmed == "}"
            || trimmed.ends_with(';') && !trimmed.starts_with("#[") && !trimmed.starts_with("//")
        {
            break;
        }
        if trimmed.starts_with("///") || trimmed.starts_with("//") {
            continue;
        }
        pending = format!("{trimmed} {pending}");
        if trimmed.starts_with("#[") {
            out.push(std::mem::take(&mut pending));
        }
    }
    out
}

fn render(objects: &[Object]) -> String {
    let mut out = String::new();
    out.push_str(
        "// @generated by `cargo run -p xtask -- fuzz-targets` from the wire model. Do not edit:\n\
         // CI runs `fuzz-targets --check`, which fails when this list and the model disagree.\n\
         //\n\
         // One line per object a peer can send: its path, then what it supports beyond decoding\n\
         // (`full` = validate and re-encode, `validated`, `encoded`, `decoded`).\n\n",
    );
    let _ = writeln!(out, "/// How many objects the list holds; the `wire` target selects one with a byte.");
    let _ = writeln!(out, "#[allow(dead_code)]");
    let _ = writeln!(out, "pub const OBJECT_COUNT: usize = {};\n", objects.len());
    out.push_str("/// Calls `$callback!` with every object, one `path => kind,` line each.\n");
    out.push_str("macro_rules! for_each_object {\n    ($callback:ident) => {\n        $callback! {\n");
    for object in objects {
        let _ = writeln!(out, "            {} => {},", object.path, object.kind());
    }
    out.push_str("        }\n    };\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_spread_over_several_lines_are_seen() {
        let lines = vec![
            "/// A thing.",
            "#[derive(Clone, Debug,",
            "    Serialize, Deserialize)]",
            "#[serde(deny_unknown_fields)]",
            "pub struct Thing {",
        ];
        let attributes = attributes_above(&lines, 4);
        assert!(attributes.iter().any(|a| a.contains("Deserialize")), "{attributes:?}");
    }

    #[test]
    fn the_previous_item_is_not_read_as_an_attribute() {
        let lines = vec!["#[derive(Deserialize)]", "pub struct A;", "", "pub struct B {"];
        assert!(attributes_above(&lines, 3).is_empty());
    }

    #[test]
    fn the_kind_names_what_the_object_supports() {
        let object = |validated, encoded| Object { path: String::new(), validated, encoded };
        assert_eq!(object(true, true).kind(), "full");
        assert_eq!(object(false, false).kind(), "decoded");
    }
}
