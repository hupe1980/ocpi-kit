//! The *Invoice Reconciliation* module, new in OCPI 2.3.0 core.
//!
//! *Module Identifier: `invoicereconciliation`* — Data owner: CPO **or** eMSP.
//!
//! > *Invoice Reconciliation enables Parties that receive invoices for Charging Sessions to check
//! > the amounts of these invoices against the CDR data that they transferred via OCPI.*
//!
//! The record itself is deliberately small: an invoice identifier and the list of CDR ids that
//! invoice covers. Everything else — when to invoice, how the document is delivered, how it is
//! paid — is left to the parties.
//!
//! The reconciliation itself is a local computation, and this crate can do it:
//! [`reconcile`] adds up the CDRs a record names and compares the total to the invoice.
//!
//! Spec: 2.3.0 §mod_invoice_reconciliation_module

use bon::Builder;
use serde::{Deserialize, Serialize};

use crate::types::validate_fields;
use crate::types::{
    CiString, CountryCode, DateTime, Extensions, Number, PartyId, PartyRef, Validate, Validator,
    ViolationCode,
};

use super::cdrs::Cdr;

/// One invoice, and the CDRs it covers.
///
/// Spec: 2.3.0 §mod_invoice_reconciliation_record_object
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Builder)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[builder(on(_, into))]
pub struct InvoiceReconciliationRecord {
    /// ISO-3166 alpha-2 country code of the party that 'owns' this record.
    pub country_code: CountryCode,
    /// ID of the party that 'owns' this record.
    pub party_id: PartyId,
    /// Uniquely identifies this record.
    pub id: CiString<36>,
    /// An identifier for the invoice this record is about.
    pub invoice_id: CiString<255>,
    /// The CDRs invoiced by that invoice. Cardinality `+`.
    pub cdrs: Vec<CiString<36>>,
    /// When this record was issued.
    pub last_updated: DateTime,
    /// Undocumented JSON fields, preserved verbatim.
    #[serde(flatten, default, skip_serializing_if = "Extensions::is_empty")]
    #[builder(default)]
    pub extensions: Extensions,
}

impl InvoiceReconciliationRecord {
    /// The party that issued this record.
    #[must_use]
    pub fn owner_party(&self) -> PartyRef {
        PartyRef { country_code: self.country_code.clone(), party_id: self.party_id.clone() }
    }

    /// Whether this record covers a given CDR id, comparing case-insensitively.
    #[must_use]
    pub fn covers(&self, cdr_id: &str) -> bool {
        self.cdrs.iter().any(|id| id.eq_ignore_case(cdr_id))
    }
}

impl Validate for InvoiceReconciliationRecord {
    fn validate_in(&self, v: &mut Validator) {
        validate_fields!(self, v, country_code, party_id, id, invoice_id, cdrs, last_updated);
        if self.cdrs.is_empty() {
            v.report_at(
                "cdrs",
                ViolationCode::EmptyRequiredList,
                "an Invoice Reconciliation Record has cardinality `+` cdrs: an invoice that \
                 covers no CDR cannot be reconciled",
            );
        }
        // Keyed lower-cased, because CDR ids are CiStrings; a set, because a month of CDRs is
        // tens of thousands of ids and a pairwise scan of those is billions of comparisons.
        let mut seen = std::collections::HashSet::with_capacity(self.cdrs.len());
        for id in &self.cdrs {
            if !seen.insert(id.as_str().to_ascii_lowercase()) {
                v.report_at(
                    "cdrs",
                    ViolationCode::Inconsistent,
                    format!("the CDR {:?} is listed more than once", id.as_str()),
                );
            }
        }
    }
}

/// The outcome of checking an invoice against the CDRs it claims to cover.
///
/// The totals are exact sums of the CDRs as written. An EN 16931 invoice rounds each line to the
/// document's scale, so an invoice built from the same CDRs can differ from these totals by a few
/// minor units without anyone being wrong: the tolerance is the caller's to choose, which is why
/// [`difference_from`](Self::difference_from) returns the exact difference rather than a verdict.
///
/// It serialises, so a pipeline can store or diff it, and it displays as a short report:
///
/// ```text
/// invoice INV-2024-03 (EUR)
///   total excl. taxes  11.00
///   total incl. taxes  12.10
///   missing            CDR9
/// not conclusive: 1 CDR(s) the record names were not supplied
/// ```
#[derive(Clone, Debug, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Reconciliation {
    /// The record that was checked.
    pub invoice_id: String,
    /// The total of the CDRs that were found, excluding taxes.
    pub total_excl_taxes: Number,
    /// The total of the CDRs that were found, including the taxes each CDR carries.
    pub total_incl_taxes: Number,
    /// CDR ids the record names that were not among the CDRs supplied.
    ///
    /// A non-empty list means the check is incomplete, not that the invoice is wrong.
    pub missing_cdrs: Vec<String>,
    /// CDRs that were supplied but the record does not name.
    ///
    /// Not an error: an invoice covers the CDRs it lists, and *"the set of invoices referenced by
    /// an Invoice Reconciliation Record is not determined by timing, but by the list of invoice
    /// IDs"*.
    pub unlisted_cdrs: Vec<String>,
    /// CDRs the record names that were supplied more than once, compared case-insensitively.
    ///
    /// Each is counted once. A resent push makes duplicates ordinary; counting one twice would
    /// overstate the total by exactly the CDR that was resent.
    pub duplicate_cdrs: Vec<String>,
    /// The currencies encountered, in the order first seen.
    ///
    /// More than one is a problem: the totals are then not comparable to a single invoice amount.
    pub currencies: Vec<String>,
}

impl core::fmt::Display for Reconciliation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        writeln!(f, "invoice {} ({})", self.invoice_id, self.currencies.join(", "))?;
        writeln!(f, "  total excl. taxes  {}", self.total_excl_taxes)?;
        writeln!(f, "  total incl. taxes  {}", self.total_incl_taxes)?;
        for (label, ids) in [
            ("missing", &self.missing_cdrs),
            ("supplied twice", &self.duplicate_cdrs),
            ("not on the record", &self.unlisted_cdrs),
        ] {
            if !ids.is_empty() {
                writeln!(f, "  {label:<17}  {}", ids.join(", "))?;
            }
        }
        if self.is_conclusive() {
            return f.write_str("conclusive");
        }
        let mut reasons = Vec::new();
        if !self.missing_cdrs.is_empty() {
            reasons.push(format!("{} CDR(s) the record names were not supplied", self.missing_cdrs.len()));
        }
        if !self.duplicate_cdrs.is_empty() {
            reasons.push(format!("{} CDR(s) were supplied more than once", self.duplicate_cdrs.len()));
        }
        match self.currencies.len() {
            0 => reasons.push("no CDR the record names was supplied".to_owned()),
            1 => {}
            n => reasons.push(format!("{n} currencies, which no single invoice amount can match")),
        }
        write!(f, "not conclusive: {}", reasons.join("; "))
    }
}

impl Reconciliation {
    /// Whether every CDR the record names was available to check.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.missing_cdrs.is_empty()
    }

    /// Whether the totals are meaningful: complete, in a single currency, and built from CDRs that
    /// were each supplied once.
    #[must_use]
    pub fn is_conclusive(&self) -> bool {
        self.is_complete() && self.currencies.len() == 1 && self.duplicate_cdrs.is_empty()
    }

    /// The difference between an invoiced amount and the computed total excluding taxes.
    ///
    /// Positive means the invoice asks for more than the CDRs add up to.
    #[must_use]
    pub fn difference_from(&self, invoiced_excl_taxes: Number) -> Number {
        invoiced_excl_taxes - self.total_excl_taxes
    }

    /// The difference between an invoiced amount and the computed total including taxes.
    ///
    /// Positive means the invoice asks for more than the CDRs add up to.
    #[must_use]
    pub fn difference_from_incl_taxes(&self, invoiced_incl_taxes: Number) -> Number {
        invoiced_incl_taxes - self.total_incl_taxes
    }
}

/// Adds up the CDRs an Invoice Reconciliation Record names.
///
/// `cdrs` may contain more CDRs than the record covers; only the ones it names are counted, and
/// the rest are reported as [`Reconciliation::unlisted_cdrs`]. A CDR supplied twice is counted
/// once and reported as [`Reconciliation::duplicate_cdrs`].
///
/// Every amount is added **as written**. A Credit CDR already carries negative amounts —
/// *"Only the values in the `total_cost` field SHALL contain the negative amounts of the original
/// CDR"* — so it reduces the total without any help; a Credit CDR whose amounts are positive is
/// a defect [`Validate`] reports on the CDR, not something to correct here.
///
/// Linear in the number of ids and CDRs.
///
/// ```
/// # use ocpi_kit::v2_3_0::invoice_reconciliation::{reconcile, InvoiceReconciliationRecord};
/// # use ocpi_kit::v2_3_0::cdrs::Cdr;
/// # fn check(record: &InvoiceReconciliationRecord, cdrs: &[Cdr]) {
/// let result = reconcile(record, cdrs);
/// if !result.is_conclusive() {
///     eprintln!("cannot check invoice {}: {:?}", result.invoice_id, result.missing_cdrs);
/// }
/// println!("the CDRs add up to {}", result.total_incl_taxes);
/// # }
/// ```
///
/// Spec: 2.3.0 §mod_invoice_reconciliation_flow_and_lifecycle, §mod_cdrs_credit_cdrs
#[must_use]
pub fn reconcile(record: &InvoiceReconciliationRecord, cdrs: &[Cdr]) -> Reconciliation {
    use std::collections::HashSet;

    // CDR ids are CiStrings: compared case-insensitively, so keyed lower-cased.
    let named: HashSet<String> = record.cdrs.iter().map(|id| id.as_str().to_ascii_lowercase()).collect();
    let mut found: HashSet<String> = HashSet::with_capacity(named.len());

    let mut total_excl = Number::ZERO;
    let mut total_incl = Number::ZERO;
    let mut currencies: Vec<String> = Vec::new();
    let mut unlisted_cdrs = Vec::new();
    let mut duplicate_cdrs = Vec::new();

    for cdr in cdrs {
        let key = cdr.id.as_str().to_ascii_lowercase();
        if !named.contains(&key) {
            unlisted_cdrs.push(cdr.id.as_str().to_owned());
            continue;
        }
        if !found.insert(key) {
            duplicate_cdrs.push(cdr.id.as_str().to_owned());
            continue;
        }
        total_excl = total_excl + cdr.total_cost.before_taxes;
        total_incl = total_incl + cdr.total_cost.after_taxes();
        let currency = cdr.currency.as_str();
        if !currencies.iter().any(|c| c == currency) {
            currencies.push(currency.to_owned());
        }
    }

    // In the record's own order, each once, so a report reads like the invoice.
    let mut reported: HashSet<String> = HashSet::new();
    let missing_cdrs = record
        .cdrs
        .iter()
        .filter(|id| {
            let key = id.as_str().to_ascii_lowercase();
            !found.contains(&key) && reported.insert(key)
        })
        .map(|id| id.as_str().to_owned())
        .collect();

    Reconciliation {
        invoice_id: record.invoice_id.as_str().to_owned(),
        total_excl_taxes: total_excl,
        total_incl_taxes: total_incl,
        missing_cdrs,
        unlisted_cdrs,
        duplicate_cdrs,
        currencies,
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::types::Extensions;
    use crate::v2_3_0::types::Price;

    /// A CDR costing `cost` before 10 % VAT. A credit is given its amounts negative, as the
    /// specification requires of a Credit CDR's `total_cost`.
    fn cdr(id: &str, cost: &str, credit: bool) -> Cdr {
        let mut cdr = crate::testkit::sample::cdr(id).unwrap();
        let mut before_taxes: Number = cost.parse().unwrap();
        if credit {
            before_taxes = -before_taxes;
        }
        cdr.total_cost = Price {
            before_taxes,
            taxes: vec![
                super::super::types::TaxAmount::new(
                    "VAT",
                    Some(Number::from(10u32)),
                    (before_taxes / Number::from(10u32)).round_dp(2),
                )
                .unwrap(),
            ],
            extensions: Extensions::new(),
        };
        cdr.credit = credit.then_some(true);
        if credit {
            cdr.credit_reference_id = Some(CiString::new("CDR1").unwrap());
        }
        cdr
    }

    fn record(cdr_ids: &[&str]) -> InvoiceReconciliationRecord {
        InvoiceReconciliationRecord::builder()
            .country_code("NL")
            .party_id("TNM")
            .id("IRR1")
            .invoice_id("INV-2024-03")
            .cdrs(cdr_ids.iter().map(|id| CiString::new(*id).unwrap()).collect::<Vec<_>>())
            .last_updated("2024-04-01T00:00:00Z".parse::<DateTime>().unwrap())
            .build()
    }

    #[test]
    fn the_named_cdrs_are_added_up_and_the_rest_ignored() {
        let record = record(&["CDR1", "CDR2"]);
        let cdrs = vec![cdr("CDR1", "10.00", false), cdr("CDR2", "5.00", false), cdr("CDR3", "99.00", false)];
        let result = reconcile(&record, &cdrs);
        assert_eq!(result.total_excl_taxes.to_string(), "15.00");
        assert_eq!(result.total_incl_taxes.to_string(), "16.50");
        assert_eq!(result.unlisted_cdrs, vec!["CDR3".to_owned()]);
        assert!(result.is_conclusive());
        assert_eq!(result.difference_from("15.00".parse().unwrap()), Number::ZERO);
    }

    #[test]
    fn a_credit_cdr_counts_against_the_invoice_with_the_sign_it_carries() {
        // Negating the already-negative credit again would report 19.00 / 20.90.
        let record = record(&["CDR1", "CDR2", "CDR3"]);
        let cdrs = vec![cdr("CDR1", "10.00", false), cdr("CDR2", "5.00", false), cdr("CDR3", "4.00", true)];
        let result = reconcile(&record, &cdrs);
        assert_eq!(result.total_excl_taxes.to_string(), "11.00");
        assert_eq!(result.total_incl_taxes.to_string(), "12.10");
        assert_eq!(result.difference_from("11.00".parse().unwrap()), Number::ZERO);
        assert_eq!(result.difference_from_incl_taxes("12.10".parse().unwrap()), Number::ZERO);
    }

    #[test]
    fn a_cdr_supplied_twice_is_counted_once_and_reported() {
        let record = record(&["CDR1"]);
        let result = reconcile(&record, &[cdr("CDR1", "10.00", false), cdr("cdr1", "10.00", false)]);
        assert_eq!(result.total_excl_taxes.to_string(), "10.00");
        assert_eq!(result.duplicate_cdrs, vec!["cdr1".to_owned()]);
        assert!(result.is_complete());
        assert!(!result.is_conclusive(), "a duplicate means the input was not what the caller thought");
    }

    #[test]
    fn a_month_of_cdrs_reconciles_in_linear_time() {
        const N: usize = 50_000;
        let ids: Vec<String> = (0..N).map(|i| format!("CDR{i}")).collect();
        let record = InvoiceReconciliationRecord {
            cdrs: ids.iter().map(|id| CiString::new(id.as_str()).unwrap()).collect(),
            ..record(&["CDR1"])
        };
        let template = cdr("CDR0", "1.00", false);
        let cdrs: Vec<Cdr> = ids
            .iter()
            .map(|id| Cdr { id: CiString::new(id.as_str()).unwrap(), ..template.clone() })
            .collect();
        let started = std::time::Instant::now();
        let result = reconcile(&record, &cdrs);
        // Quadratic was 2.5 * 10^9 comparisons: minutes, not this.
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(result.total_excl_taxes, Number::from(50_000u32));
        assert!(result.is_conclusive());
    }

    #[test]
    fn a_month_of_ids_validates_in_linear_time() {
        let record = InvoiceReconciliationRecord {
            cdrs: (0..50_000).map(|i| CiString::new(format!("CDR{i}")).unwrap()).collect(),
            ..record(&["CDR1"])
        };
        let started = std::time::Instant::now();
        assert!(record.validate().is_ok());
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn a_credit_id_longer_than_the_record_allows_still_decodes_and_reconciles() {
        // A Credit CDR's id may be 39 characters; the record's `cdrs` says CiString(36).
        let long = "CDR-0123456789-0123456789-0123456-CRED"; // 38 characters
        let json = serde_json::json!({
            "country_code": "NL", "party_id": "TNM", "id": "IRR1", "invoice_id": "INV-1",
            "cdrs": [long], "last_updated": "2024-04-01T00:00:00Z",
        });
        let record: InvoiceReconciliationRecord =
            serde_json::from_value(json).expect("a peer's record decodes");
        let violations = record.validate().expect_err("the length is reported");
        assert!(violations.iter().any(|v| v.pointer == "/cdrs/0"), "{violations:?}");
        let result = reconcile(&record, &[cdr(long, "10.00", true)]);
        assert!(result.is_conclusive());
        assert_eq!(result.total_excl_taxes, "-10.00".parse::<Number>().unwrap());
    }

    #[test]
    fn the_report_says_why_a_check_is_not_conclusive() {
        let record = record(&["CDR1", "CDR2"]);
        let result = reconcile(&record, &[cdr("CDR1", "10.00", false), cdr("CDR1", "10.00", false)]);
        let text = result.to_string();
        assert!(text.contains("missing            CDR2"), "{text}");
        assert!(text.contains("supplied twice     CDR1"), "{text}");
        assert!(text.ends_with("not conclusive: 1 CDR(s) the record names were not supplied; 1 CDR(s) were supplied more than once"), "{text}");
        let json = serde_json::to_value(&result).unwrap();
        assert!(json["total_excl_taxes"].is_number(), "{json}");
        assert_eq!(json["duplicate_cdrs"], serde_json::json!(["CDR1"]));
    }

    #[test]
    fn a_missing_cdr_makes_the_check_inconclusive() {
        let record = record(&["CDR1", "CDR2"]);
        let result = reconcile(&record, &[cdr("CDR1", "10.00", false)]);
        assert_eq!(result.missing_cdrs, vec!["CDR2".to_owned()]);
        assert!(!result.is_complete() && !result.is_conclusive());
    }

    #[test]
    fn several_currencies_make_the_totals_meaningless() {
        let record = record(&["CDR1", "CDR2"]);
        let mut second = cdr("CDR2", "5.00", false);
        second.currency = crate::types::Currency::new("CHF").unwrap();
        let result = reconcile(&record, &[cdr("CDR1", "10.00", false), second]);
        assert_eq!(result.currencies.len(), 2);
        assert!(result.is_complete());
        assert!(!result.is_conclusive(), "two currencies cannot be compared to one amount");
    }

    #[test]
    fn a_record_that_covers_no_cdr_is_reported() {
        let empty = InvoiceReconciliationRecord { cdrs: Vec::new(), ..record(&["CDR1"]) };
        assert_eq!(empty.validate().unwrap_err().as_slice()[0].code, ViolationCode::EmptyRequiredList);
        let duplicated = record(&["CDR1", "cdr1"]);
        assert!(duplicated.validate().is_err(), "ids compare case-insensitively");
    }

    #[test]
    fn round_trips_through_json() {
        let json = r#"{"country_code":"NL","party_id":"TNM","id":"IRR1","invoice_id":"INV-2024-03","cdrs":["CDR1","CDR2"],"last_updated":"2024-04-01T00:00:00Z"}"#;
        let record: InvoiceReconciliationRecord = serde_json::from_str(json).unwrap();
        assert!(record.covers("cdr1"));
        assert_eq!(serde_json::to_string(&record).unwrap(), json);
    }
}
