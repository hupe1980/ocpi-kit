//! Parse the eMI3/IDACS identifiers a peer sends as `contract_id` and `evse_id`.
//!
//! Both parsers run on peer text before any other check, and both index into it. Neither may
//! panic, and whatever they accept must print to a form they parse back to the same value.
#![no_main]

use libfuzzer_sys::fuzz_target;
use ocpi_kit::types::{ContractIdParts, EvseIdParts};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };

    if let Ok(id) = ContractIdParts::parse(text) {
        assert_eq!(ContractIdParts::parse(&id.to_compact()).as_ref(), Ok(&id));
        assert_eq!(ContractIdParts::parse(&id.to_separated()).as_ref(), Ok(&id));
    }
    if let Ok(id) = EvseIdParts::parse(text) {
        assert_eq!(EvseIdParts::parse(&id.to_compact()).as_ref(), Ok(&id));
        assert_eq!(EvseIdParts::parse(&id.to_separated()).as_ref(), Ok(&id));
    }
});
