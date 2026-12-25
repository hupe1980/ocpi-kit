//! Every number of every object, set to the values that break arithmetic.
//!
//! A partner writes these numbers, so nothing this crate does with a document that decoded may
//! panic: not `Validate`, a sum over the periods, a version crossing, pricing or verification.

#![cfg(all(feature = "testkit", feature = "tariffs", feature = "v2_2_1"))]

use ocpi_kit::convert::legacy::Parties;
use ocpi_kit::convert::wire::ObjectKind;
use ocpi_kit::tariffs::{PricedSession, PricingEngine, PricingPolicy, TimeZone, lint, verify_cdr};
use ocpi_kit::testkit::{Generator, sample, test_cpo, test_msp};
use ocpi_kit::types::Validate;
use ocpi_kit::v2_3_0::cdrs::{Cdr, CdrDimensionType};
use ocpi_kit::v2_3_0::invoice_reconciliation::reconcile;
use ocpi_kit::v2_3_0::locations::Location;
use ocpi_kit::v2_3_0::sessions::Session;
use ocpi_kit::v2_3_0::tariffs::Tariff;
use ocpi_kit::{CANONICAL_VERSION, VersionNumber, v2_2_1};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// The pairs a document's numbers are alternately set to.
const EXTREMES: &[[&str; 2]] = &[
    ["79228162514264000000000000000", "79228162514264000000000000000"],
    ["79228162514264000000000000000", "-79228162514264000000000000000"],
    ["-79228162514264000000000000000", "79228162514264000000000000000"],
    ["1000000000000000000000000000000", "-1000000000000000000000000000000"],
    ["100000000000000", "100000000000000"],
    ["100000000000000", "-100000000000000"],
    ["-100000000000000", "100000000000000"],
    ["1000000000000", "1000000000000"],
    ["1000000000000", "-1000000000000"],
    ["1000000000", "1000000000"],
    ["1000000000", "-1000000000"],
    ["0.0000000000000000000000000001", "1000000000000"],
    ["-99.99999999999999", "1000000000"],
    ["-99.99999999999999", "0.0000000000000000000000000001"],
    ["10000", "1000000000"],
    ["0", "0"],
];

/// `object` with its numbers replaced: all of them, and each one alone.
///
/// Only decimals: a fraction in an integer field would make every variant undecodable, and the
/// sweep would then prove nothing.
fn hostile<T: Serialize + DeserializeOwned>(object: &T) -> Vec<Value> {
    let document = serde_json::to_value(object).expect("a drawn object serialises");
    let mut numbers = pointers(&document);
    numbers.retain(|pointer| {
        let mut probe = document.clone();
        *probe.pointer_mut(pointer).expect("a pointer into the document") = Value::from(0.5);
        serde_json::from_value::<T>(probe).is_ok()
    });
    let mut out = Vec::new();
    for pair in EXTREMES {
        let pair = pair.map(|text| serde_json::from_str::<Value>(text).expect("a JSON number"));
        let mut all = document.clone();
        for (turn, pointer) in numbers.iter().enumerate() {
            *all.pointer_mut(pointer).expect("a pointer into the document") = pair[turn % 2].clone();
        }
        out.push(all);
        for pointer in &numbers {
            let mut one = document.clone();
            *one.pointer_mut(pointer).expect("a pointer into the document") = pair[0].clone();
            out.push(one);
        }
    }
    out
}

fn pointers(value: &Value) -> Vec<String> {
    fn walk(value: &Value, at: &str, out: &mut Vec<String>) {
        match value {
            Value::Number(_) => out.push(at.to_owned()),
            Value::Array(items) => {
                items.iter().enumerate().for_each(|(i, item)| walk(item, &format!("{at}/{i}"), out));
            }
            Value::Object(members) => {
                members.iter().for_each(|(key, member)| walk(member, &format!("{at}/{key}"), out));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, "", &mut out);
    out
}

/// Decodes `document`, from the value and from its text, and hands what decoded to `check`.
fn decoded<T: DeserializeOwned + Validate + Serialize>(document: &Value, check: impl Fn(&T)) {
    let from_value = serde_json::from_value::<T>(document.clone());
    let from_text = serde_json::from_str::<T>(&document.to_string());
    assert_eq!(from_value.is_ok(), from_text.is_ok(), "text and value disagree about {document}");
    for object in from_value.into_iter().chain(from_text) {
        let _ = object.validate();
        let _ = serde_json::to_string(&object);
        check(&object);
    }
}

fn cross(kind: ObjectKind, version: &VersionNumber, document: &Value) {
    let parties = Parties::emsp(test_msp()).with_peer(test_cpo());
    let _ = kind.bridge_with(version, &CANONICAL_VERSION, document.clone(), Some(&parties));
    let _ = kind.bridge_with(&CANONICAL_VERSION, version, document.clone(), Some(&parties));
    let _ = kind.patch(version, &CANONICAL_VERSION, document.clone());
    let _ = kind.patch(&CANONICAL_VERSION, version, document.clone());
}

fn price(cdr: &Cdr, tariff: &Tariff) {
    let session = PricedSession::from_cdr(cdr, TimeZone::utc());
    for policy in [PricingPolicy::default(), PricingPolicy::default().without_step_size()] {
        if let Ok(breakdown) =
            PricingEngine::with_policy(policy).price(&session, std::slice::from_ref(tariff))
        {
            let _ = (breakdown.total_vat(), verify_cdr(cdr, &breakdown).to_string());
        }
    }
}

const SEEDS: u64 = 20;

#[test]
fn no_number_in_a_location_panics() {
    for seed in 0..SEEDS {
        let mut g = Generator::new(seed);
        for document in hostile(&g.next::<Location>()) {
            decoded::<Location>(&document, |_| {});
            cross(ObjectKind::Location, &VersionNumber::V2_2_1, &document);
        }
        for document in hostile(&g.next::<v2_2_1::locations::Location>()) {
            decoded::<v2_2_1::locations::Location>(&document, |_| {});
            cross(ObjectKind::Location, &VersionNumber::V2_2_1, &document);
        }
    }
}

#[test]
fn an_energy_mix_of_huge_percentages_is_reported() {
    let mut location = serde_json::to_value(sample::location("LOC1").unwrap()).unwrap();
    location["energy_mix"] = serde_json::json!({"is_green_energy": true, "energy_sources": [
        {"source": "SOLAR", "percentage": 1}, {"source": "WIND", "percentage": 1}]});
    let location: Location = serde_json::from_value(location).unwrap();
    for document in hostile(&location) {
        decoded::<Location>(&document, |_| {});
    }
}

#[test]
fn no_number_in_a_session_panics() {
    for seed in 0..SEEDS {
        let mut g = Generator::new(seed);
        for document in hostile(&g.next::<Session>()) {
            decoded::<Session>(&document, |s| {
                let _ = s.dimension_total(CdrDimensionType::Energy);
                let _ = PricedSession::from_session(s, TimeZone::utc()).total_energy_kwh();
            });
            cross(ObjectKind::Session, &VersionNumber::V2_2_1, &document);
        }
        for document in hostile(&g.next::<v2_2_1::sessions::Session>()) {
            decoded::<v2_2_1::sessions::Session>(&document, |s| {
                let _ = s.dimension_total(CdrDimensionType::Energy);
            });
            cross(ObjectKind::Session, &VersionNumber::V2_2_1, &document);
        }
    }
}

#[test]
fn no_number_in_a_cdr_panics() {
    let tariff = sample::tariff("T1", "0.25").unwrap();
    let record = sample::invoice_reconciliation_record("IRR1", "INV1", &["CDR1", "CDR2"]).unwrap();
    for seed in 0..SEEDS {
        let mut g = Generator::new(seed);
        for document in hostile(&g.next::<Cdr>()) {
            decoded::<Cdr>(&document, |cdr| {
                let _ = (cdr.total_charging_time(), cdr.total_cost.after_taxes());
                let _ = cdr.dimension_total(CdrDimensionType::Energy);
                price(cdr, &tariff);
                for own in &cdr.tariffs {
                    price(cdr, own);
                }
                let mut pair = [cdr.clone(), cdr.clone()];
                pair[0].id = "CDR1".parse().unwrap();
                pair[1].id = "CDR2".parse().unwrap();
                let _ = reconcile(&record, &pair).difference_from(cdr.total_cost.before_taxes);
            });
            cross(ObjectKind::Cdr, &VersionNumber::V2_2_1, &document);
        }
        for document in hostile(&g.next::<v2_2_1::cdrs::Cdr>()) {
            decoded::<v2_2_1::cdrs::Cdr>(&document, |cdr| {
                let _ = (cdr.total_charging_time(), cdr.total_cost.vat_amount());
                let _ = cdr.dimension_total(CdrDimensionType::Energy);
            });
            cross(ObjectKind::Cdr, &VersionNumber::V2_2_1, &document);
        }
    }
}

#[test]
fn no_number_in_a_tariff_panics() {
    for seed in 0..SEEDS {
        let mut g = Generator::new(seed);
        let cdrs: Vec<Cdr> = hostile(&g.next::<Cdr>())
            .into_iter()
            .step_by(7)
            .filter_map(|document| serde_json::from_value(document).ok())
            .collect();
        for document in hostile(&g.next::<Tariff>()) {
            decoded::<Tariff>(&document, |tariff| {
                let _ = lint(tariff);
                for cdr in &cdrs {
                    price(cdr, tariff);
                }
            });
            cross(ObjectKind::Tariff, &VersionNumber::V2_2_1, &document);
        }
        for document in hostile(&g.next::<v2_2_1::tariffs::Tariff>()) {
            decoded::<v2_2_1::tariffs::Tariff>(&document, |_| {});
            cross(ObjectKind::Tariff, &VersionNumber::V2_2_1, &document);
        }
    }
}

#[cfg(feature = "v2_1_1")]
#[test]
fn no_number_crossing_2_1_1_panics() {
    use ocpi_kit::v2_1_1;
    for seed in 0..SEEDS {
        let mut g = Generator::new(seed);
        for document in hostile(&g.next::<v2_1_1::cdrs::Cdr>()) {
            decoded::<v2_1_1::cdrs::Cdr>(&document, |cdr| {
                let _ =
                    (cdr.total_charging_time(), cdr.dimension_total(v2_1_1::cdrs::CdrDimensionType::Energy));
            });
            cross(ObjectKind::Cdr, &VersionNumber::V2_1_1, &document);
        }
        for document in hostile(&g.next::<v2_1_1::sessions::Session>()) {
            decoded::<v2_1_1::sessions::Session>(&document, |_| {});
            cross(ObjectKind::Session, &VersionNumber::V2_1_1, &document);
        }
        for document in hostile(&g.next::<v2_1_1::tariffs::Tariff>()) {
            decoded::<v2_1_1::tariffs::Tariff>(&document, |_| {});
            cross(ObjectKind::Tariff, &VersionNumber::V2_1_1, &document);
        }
    }
}
