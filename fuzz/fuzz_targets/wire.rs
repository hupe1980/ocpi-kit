//! Decode arbitrary bytes as an OCPI object a peer can send, then validate and re-encode.
//!
//! A peer controls every byte of these documents, and this crate forbids `unsafe`, so the leverage
//! a hostile one has is a panic — in a hub's forwarder, that is a task holding somebody else's
//! message. The property tests cover the same surface with generated *values*; this covers it with
//! generated *bytes*, which is what finds the decoder that panics on input no generator would
//! think to build.
//!
//! The objects are not listed here: `fuzz/objects.rs` is generated from the model by
//! `cargo run -p xtask -- fuzz-targets`, and CI fails when it falls behind, so an object added to
//! the model is fuzzed from the day it is added. The first byte of an input picks the object and
//! the rest is the document, so each input exercises one decoder and the fuzzer's coverage
//! feedback is about that one.
#![no_main]

use libfuzzer_sys::fuzz_target;
use ocpi_kit::types::Validate;
use serde::Serialize;
use serde::de::DeserializeOwned;

include!("../objects.rs");

fn full<T: DeserializeOwned + Validate + Serialize>(text: &str) {
    if let Ok(value) = serde_json::from_str::<T>(text) {
        let _ = value.validate();
        let _ = serde_json::to_string(&value);
    }
}

#[allow(dead_code)]
fn validated<T: DeserializeOwned + Validate>(text: &str) {
    if let Ok(value) = serde_json::from_str::<T>(text) {
        let _ = value.validate();
    }
}

#[allow(dead_code)]
fn encoded<T: DeserializeOwned + Serialize>(text: &str) {
    if let Ok(value) = serde_json::from_str::<T>(text) {
        let _ = serde_json::to_string(&value);
    }
}

#[allow(dead_code)]
fn decoded<T: DeserializeOwned>(text: &str) {
    let _ = serde_json::from_str::<T>(text);
}

macro_rules! table {
    ($($path:path => $kind:ident,)*) => {
        const OBJECTS: &[fn(&str)] = &[$($kind::<$path>),*];
    };
}
for_each_object!(table);

fuzz_target!(|data: &[u8]| {
    let Some((&selector, document)) = data.split_first() else { return };
    let Ok(text) = std::str::from_utf8(document) else { return };
    OBJECTS[usize::from(selector) % OBJECTS.len()](text);
});
