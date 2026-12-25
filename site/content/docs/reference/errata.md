+++
title = "Spec errata"
weight = 30
description = "Where the OCPI 2.1.1, 2.2.1 and 2.3.0 specifications contradict themselves or their own examples, and how ocpi-kit handles each."

[extra]
seo_title = "Errata in the OCPI specification"
+++

Places where the OCPI specification contradicts itself, and what `ocpi-kit` does about each.

Every example below is a test in
[`tests/fixtures.rs`](https://github.com/hupe1980/ocpi-kit/blob/main/tests/fixtures.rs) that
asserts it still fails, so an upstream fix turns the build red and says to promote it.

Most entries in the text are predicates over the pinned sources (`cargo run -p xtask -- errata`),
re-checked on every CI run. A weekly job also checks every pinned branch's head and the unmerged
`2.3.0/hotfix/core-editorial`, so a fix upstream arrives as a named failure, not as silence.
Entries marked **fixed upstream** are corrected there but not yet in a pinned release; the
workaround stands until the pin moves. The 2.3.0 pin is *edition 2*, the text sent to
CEN-CENELEC, and several Payments corrections landed on the payments branch after it was cut: they
are listed here as fixed upstream, and this crate follows the corrected reading. See [Spec traceability](@/docs/reference/traceability.md).

## In the specification's own examples

| Example | Problem |
|---|---|
| `cdr_example.json` (2.3.0) | The Tariff embedded in `tariffs[0]` omits `tax_included`, which 2.3.0 adds as a required field (cardinality 1) of the Tariff object |
| `location_put_example_add_evse.json` (2.2.1 **and** 2.3.0) | Uses `floor` where the EVSE field is `floor_level`, and gives `floor` and `physical_reference` as JSON numbers where the spec says `string(16)` |
| `tariff_put_example.json` (2.2.1 and 2.3.0) | A PUT body "must specify all required fields of an object" (§transport_and_format_put), but this one omits `last_updated` |
| `payment_financial_advice_confirmation_example_failure.json` (2.3.0) | Omits `eft_data`, which the object's own table makes required (`+`) |
| `payment_financial_advice_confirmation_create.json`, `…_example_success.json`, `…_example_failure.json` (2.3.0) | Write `total_costs` in the 2.2.1 Price shape, `excl_vat`/`incl_vat`, where the field is a 2.3.0 Price (`before_taxes`/`taxes`). **Fixed upstream** on the payments branch, after edition 2 was cut |
| `payment_terminal_create_minimal.json` (2.3.0) | Omits `last_updated`, which the Terminal object requires. **Fixed upstream** on the payments branch |
| `cdr_example.json` (2.3.0) | `cdr_location.coordinates` has latitude and longitude transposed (3.73 N, 51.05 E for an address in Ghent). **Fixed upstream** |
| `cdrs_example_of_a_cdr.json` (2.1.1) | The embedded Tariff writes `price` as the JSON *string* `"2.00"` where §types_number_type requires a number. Recorded as `Tolerated`: this crate parses it exactly and emits it unquoted |
| `location_example.json`, `location_example_parking_garage_opening_hours.json` (bookings branch) | Give `EVSE.parking` as a list of bare id strings, although the branch's *own* property table defines it as `EVSEParking*`, identically to core 2.3.0 |
| `booking_example.json` (bookings branch) | Every `booking_requests[].booking_request` omits `booking_location_id`, which the BookingRequest table gives cardinality 1; and `party_id` is `INF12` where the table says `CiString(3)` |
| `tariff_13_simple_3hour_5parking.json` (2.2.1 and 2.3.0) | The `TIME` component carries `step_size: 60` on a tariff that also prices `PARKING_TIME` — and the chapter's own normative sentence says `step_size` is then *"only taken into account for the total parking duration"*. It changes nothing in the worked example, whose charging time is exactly 150 minutes, and it is exactly the shape on which two implementations reading that sentence differently disagree about a real session. `ocpi lint` reports it as `unused_time_step_size` |
| `booking_location_example.json` (bookings branch) | `booking_option.evse_position` is a single string, but the BookingOption table gives it cardinality `*` — a list |

## In the text

| Where | Problem | How `ocpi-kit` handles it |
|---|---|---|
| `mod_hub_client_info` (2.2.1 and 2.3.0) | The Sender GET endpoint structure is written as `{locations_endpoint_url}?…` — a copy-paste from Locations | Treated as `{hubclientinfo_endpoint_url}` |
| `mod_hub_client_info` receiver PUT | The example URL uses path `clientinfo`, though the module id is `hubclientinfo` (and, until the hotfix, version `2.0`) | URL builders use the discovered endpoint URL; examples are not normative |
| `mod_bookings` | The module identifier is literally `Booking`, where every other id is a lowercase plural; the receiver-interface tables link to `mod_locations` anchors | `ModuleId::Booking` matches `bookings` case-insensitively, as a documented interop accommodation |
| `mod_locations`, `GeoLocation` (2.2.1 and 2.3.0) | The coordinate regexes admit one character more than the field lengths: `-179.1234567` matches the longitude pattern but exceeds `string(11)` | The constructors enforce both; `GeoLocation::from_decimal` writes six decimals where seven would not fit |
| Core's `ModuleID` table | Does not list `invoicereconciliation`, although core defines the module. **Fixed upstream** | `ModuleId::InvoiceReconciliation` is a known module |
| Edition 2's `ModuleID` table | Does not list `payments`, although edition 2 defines the module. **Fixed upstream** on the payments branch | `ModuleId::Payments` is a known module |
| `mod_payments` endpoint structures (2.3.0) | One module identifier, `payments`, but the URLs are written with two variables, `{payments_terminals_endpoint_url}` and `{payments_financial_advice_confirmation_endpoint_url}`, that no version-details document can carry. **Fixed upstream** on the payments branch | Both collections are derived from the one discovered `payments` URL, as `…/terminals` and `…/financial-advice-confirmations`; a peer that advertised a collection URL directly is tolerated |
| `mod_payments`, terminal activation | The activation body is a Terminal whose `terminal_id` is optional — an exception stated only in a NOTE, although the Terminal table makes the field required. **Fixed upstream** on the payments branch | The body is typed as a Terminal with fields left out, and deliberately not treated as a merge patch |
| `mod_invoice_reconciliation`, `cdrs` | Lists CDR ids as `CiString(36)`, but a Credit CDR's id may be longer: the credit is commonly the original id plus a suffix, and a CDR id is itself `CiString(39)` | A longer id decodes and reconciles; `Validate` reports the length |
| `transport_and_format`, the `Authorization` examples | Both base64-encode a trailing newline (`…NGQyCg==` is the UUID plus `\n`). A peer that copies one registers a token nobody else will match. **Fixed upstream** | Not accommodated: a token is what it is. The likeliest cause of a first registration failing |
| `mod_tariffs`, Complex Tariff example | The Saturday breakdown prices 114 minutes at the row's € 1.25/h as € 2.28 (that is € 1.20/h), so both totals are wrong: € 12.28 / € 13.861 instead of € 12.375 / € 13.975. **Fixed upstream** | The engine follows the rules, not the arithmetic; the worked-example test asserts the corrected figures |
| 2.3.0 `credentials` examples | No example shows `hub_party_id`, although the text mandates it for routing platforms | This crate's fixtures add one, marked non-spec |
| `types.asciidoc` `string(N)` | Silent on whether `N` counts bytes or characters | This crate counts Unicode scalar values, and is lenient on ingest |
| `mod_tariffs` | Explicitly states there are no rounding rules, and notes `step_size` is removed in OCPI 3.0 | Both are settings on `PricingPolicy` |
| `mod_tariffs`, `tax_included` **with** a `vat` | The Tariff-level field says the prices include tax; a component-level `vat` says at what rate. Nothing states how the two combine, and `N/A` beside a rate is a flat contradiction | `YES` + a rate: the tax is taken back **out** of the stated amount, so `net + tax` is what the component says. `YES` with no rate: both totals are the gross amount and a `TaxIncludedWithoutRate` note says the split is not derivable. `N/A` + a rate: the Tariff-level statement governs, and `ocpi lint` reports the contradiction |
| `mod_tariffs`, reserved time | *"When this field is present, the TariffElement describes reservation costs"* says which elements **are** about reservations. It does not say what prices reserved time when none of them matches | Nothing does: reserved time no reservation element prices is free, with a note, which is the specification's own answer for an unpriced dimension. The alternative — letting an unrestricted element price it at the charging rate — bills a driver at a rate the CPO never published for it |
| `mod_tariffs`, `step_size` of `0` | The text nowhere describes what a `step_size` of `0` means, yet the specification's own `tariff_5_free_of_charge.json` writes one | Read as "no quantisation": there is no multiple of nothing to round up to. A `step_size` of `1` is a different statement and *is* applied, because 1 Wh is a real unit |
| `mod_cdrs`, Charging Periods | *"A CPO SHALL at least start (and add) a ChargingPeriod every moment/event that has relevance for the total costs of a CDR."* A period carries totals, not a curve, so one that outlasts its price cannot be apportioned after the fact — and every implementation silently prices it at the rate that applied when it began | This one prices it the same way, because there is nothing better to do with the data, and then **says so**: a `PeriodSpansPriceChange` note naming the dimension and the moment. See [Tariffs](@/docs/layers/tariffs.md) |
| `mod_cdrs` `step_size`, `TIME` vs `PARKING_TIME` | The normative sentence is unconditional — *"In the cases that `TIME` and `PARKING_TIME` Tariff Elements are both used, `step_size` is only taken into account for the total parking duration"* — but the worked example beneath it justifies the same answer *sequentially*: *"the charging duration is not rounded up, as it is followed by another time based period."* The two part only on a session that parks and then charges | The sentence governs: `PARKING_TIME` absorbs the rounding whenever the session has any |
| `mod_cdrs` / `mod_sessions`, period ordering | Neither says the Charging Periods must be in chronological order — yet `step_size` is defined in terms of *"the last relevant PriceComponent"*, and a period's duration is only knowable as the gap to the next one | Order and session bounds are validated in all three versions; the engine raises a `PeriodsOutOfOrder` note for an input built by hand rather than read off a CDR |
| `mod_tariffs`, price limits and tax | The `min_price`/`max_price` rules are stated independently for before and after taxes, and the specification never describes a breakdown, so nothing says what the tax lines should read once a limit has moved a total | A clamp moves the tax lines with the base, in proportion, so they always account for the difference between the two totals. Where an `after_taxes` bound demands tax no rate explains, the line carries `percentage: None` |
| `mod_charging_profiles`, Sender interface | The three objects a result callback can carry are posted to one implementation-defined URL, but `ChargingProfileResult` and `ClearProfileResult` are **byte-identical in shape** — one `result` field each. Nothing in the specification says how a Sender is meant to tell a rejected `PUT` from a rejected `DELETE` | The Sender's freedom over the `response_url` is the mechanism. `OcpiRouter` mounts one path per result kind and `server::CallbackUrls` builds them, so the URL carries the distinction the body cannot |
| `mod_tariffs`, `TariffRestrictions` | Silent on what `start_time == end_time` means. Read as an empty interval the element never matches; read through the wrap-around rule it always does | **The whole day.** It is what the wrap rule produces with no special case, and it is the reading that fails safe: an element that never matches leaves its dimension with no Price Component, and the specification's answer to that is that the dimension is *free*. A tariff writer who meant "all day" would have silently given the energy away |
| 2.1.1 `mod_locations`, `EnvironmentalImpact` | The field is `source` in 2.1.1 and `category` from 2.2 onwards, though nothing marks the rename | 2.1.1 gets its own `EnvironmentalImpact` type. Reusing the later one would drop a 2.1.1 peer's value into `extensions` — silently, and only in the field that says how clean the electricity was |
| 2.1.1 `mod_locations`, `Hours` | *"Choice: one of two"* between `regular_hours` and `twentyfourseven`, which makes `twentyfourseven` **optional** in 2.1.1; OCPI 2.2 made it required without saying so | 2.1.1 gets its own `Hours` type with `twentyfourseven: Option<bool>` |
| 2.3.0 `mod_tokens`, the `APP_USER` whitelist | *"The eMSP is RECOMMENDED to push Tokens with type `AD_HOC_USER` or `APP_USER` with `whitelist` set to `NEVER`."* That is a recommendation, not a constraint — and the specification's own `APP_USER` example uses `ALLOWED`, so validating against it would reject the spec's own document | `Validate` does not report it. `Token::follows_whitelist_recommendation()` answers the question for a caller who wants to ask it |
| The `bookings` branch `Tariff` table | Lacks `preauthorize_amount`, which core 2.3.0 added after the branch forked | Declared in `xtask`'s `BRANCH_ONLY_FIELDS`, so the field census verifies it where it belongs and ignores it where it does not |
| `mod_cdrs`, `SignedData.url` | Typed `string(512)` — not the `URL` type (`string(255)`) every other URL-shaped field in OCPI uses — and the row's cross-reference points at the **CiString** anchor while the text reads `string`, so the row does not agree with itself about case sensitivity either | Modelled as the `string(512)` the text says, so a conformant link past 255 characters is carried and validated as one. Case-sensitive, following the text rather than the cross-reference |
