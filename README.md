# ocpi-kit

[![CI](https://github.com/hupe1980/ocpi-kit/actions/workflows/ci.yml/badge.svg)](https://github.com/hupe1980/ocpi-kit/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/ocpi-kit.svg)](https://crates.io/crates/ocpi-kit)
[![docs.rs](https://docs.rs/ocpi-kit/badge.svg)](https://docs.rs/ocpi-kit)
[![license](https://img.shields.io/crates/l/ocpi-kit.svg)](#license)

A Rust toolkit for [OCPI](https://evroaming.org/ocpi/) (Open Charge Point Interface), the protocol
that carries EV roaming traffic between Charge Point Operators (CPO), e-Mobility Service Providers
(eMSP) and roaming hubs.

It is not only a set of types. `ocpi-kit` gives you the wire models for **OCPI 2.3.0 edition 2**
(Payments and Invoice Reconciliation included), **2.2.1 and 2.1.1**, the transport envelope, an
async client, an `axum` server, the pieces a **roaming hub** needs, an **auditable tariff engine**,
invoice reconciliation, and a CLI — behind cargo features, in one crate.

```console
cargo add ocpi-kit
```

## The five properties that decide quality

**Money is never a float.** Every `number` in every object is an exact decimal
(`rust_decimal::Decimal` behind `types::Number`). No public field of any OCPI object in this crate
is an `f32` or `f64`, the pricing engine has none either, and `cargo run -p xtask -- no-floats`
enforces that in CI. A binary float cannot represent `0.10`, and cents decide real disputes.

**Nothing a peer sent is thrown away.** Undocumented JSON fields land in a `types::Extensions` map
and are written back verbatim. An enum value this crate has never heard of keeps its text in a
`Custom(String)` variant. A hub built on `ocpi-kit` forwards a vendor extension it does not
understand without damaging it, as OCPI 2.3.0's extensibility chapter asks.

**Parsing and conformance are separate questions.** A peer that overruns a `string(45)` cannot make
a whole page of Locations undecodable. The value arrives; `Validate::validate` reports it with an
RFC 6901 JSON Pointer:

```rust
use ocpi_kit::types::Validate;
use ocpi_kit::v2_3_0::locations::Location;

let location: Location = serde_json::from_str(&json)?;      // permissive
for v in location.validate().unwrap_err().iter() {
    println!("{} {:?}: {}", v.pointer, v.code, v.message);  // /evses/0/evse_id TooLong: …
}
```

The rule throughout is: **parse permissively, validate explicitly, construct strictly.**

**One model, whatever the peer speaks.** Your handlers, your client calls and your hub are written
against OCPI 2.3.0. The wire speaks whatever the other party runs — usually 2.2.1, sometimes still
2.1.1. `ocpi-kit` translates at the edge and tells you what the crossing lost or had to assume:

```rust
// The peer is on 2.2.1. What comes back is a v2_3_0::tariffs::Tariff.
let mut tariffs = client.peer(&peer, me).tariffs().list(PageQuery::new())?;
while let Some(tariff) = tariffs.next().await? { /* tariff.tax_included is TaxIncluded::No */ }
```

A 2.2.1 `Tariff` has no `tax_included`, which 2.3.0 made **required** — so a library that models both
versions and translates neither cannot decode most of the market.

**An answer about money comes with its argument.** `CostBreakdown` does not report a total; it
reports which quantity was billed per dimension, what `step_size` did to it, which Tariff Element
and Price Component priced it and why that element was selected — then audits the CDR it is
pricing, so a plausible total from a malformed CDR is reported rather than served. Beside the
engine sit a **linter**, for tariffs that are conformant and still not what their author meant, and
a **verifier**, which checks a CDR against its own tariff *and* against its own Charging Periods.
That is what lets two parties compare reasoning instead of comparing totals and each insisting.

## What is in the box

| Layer | Feature | What it gives you |
|---|---|---|
| `types` | *(always)* | `CiString`, `DateTime`, `Number`, `Url`, `Extensions`, RFC 6901 validation, eMAID and EVSE ID parsing |
| `v2_3_0` | `v2_3_0` | the OCPI 2.3.0 edition 2 wire model — 60 objects, Payments and Invoice Reconciliation included |
| `v2_2_1` | `v2_2_1` | the OCPI 2.2.1 wire model — 53 objects, as a delta from 2.3.0 |
| `v2_1_1` | `v2_1_1` | the OCPI 2.1.1 wire model — 33 objects; with it the client and server speak to 2.1.1 partners |
| `bookings` | `bookings` | the OCPI 2.3.0 bookings release branch, and the field it adds to the CDR |
| `convert` | `convert` | `Upgrade`/`Downgrade` between versions, with loss accounting — and the JSON-level bridge the client, server and hub use |
| `transport` | `transport` | envelope, status codes, headers, credentials tokens, pagination, routing, PATCH |
| `client` | `client` | async client over `reqwest`, registration handshake, paginated crawls, a typed client per module — canonical objects whatever the peer runs |
| `server` | `server` | one `axum` router for every version you serve, driven by one trait per module and interface |
| `hub` | `hub` | authenticated ingress with `OCPI-from` checks, routing table, broadcast push, open routing, GET All, version bridging |
| `tariffs` | `tariffs` | auditable pricing engine over CDRs and Sessions, a Tariff linter, and a CDR invoice check |
| `testkit` | `testkit` | validated samples in every version, a seeded `Generator` of valid objects and of valid ones broken in one field, in-memory stores with spec-accurate pagination, and `MockPeer` — a complete, conformant OCPI party to point a partner at |
| conformance runner | `client` | drive a live peer through the spec's rules, read-only |
| `schema` | `schema` | `JsonSchema` for every wire type |
| `ocpi` CLI | `cli` | `validate`, `versions`, `pull`, `price`, `reconcile`, `lint`, `convert`, `conformance`, `serve-mock`, `schema` |

Default features are `v2_3_0`, `v2_2_1` and `transport`. `full` turns on everything except the CLI.
`exact-json` makes the JSON boundary itself exact — every number read from and written as its
literal, no float in between ([numbers](https://hupe1980.github.io/ocpi-kit/docs/concepts/numbers/)).

## Client

```rust
use ocpi_kit::client::{OcpiClient, Registration};
use ocpi_kit::transport::{CredentialsToken, PageQuery};
use ocpi_kit::types::{PartyRef, Url};
use ocpi_kit::{InterfaceRole, ModuleId};

let client = OcpiClient::new()?;
let me = PartyRef::new("NL", "TNM")?;

// The registration handshake as a typestate: Registration → Discovered → Selected → Peer.
// You cannot call a module endpoint before discovery, or reuse TOKEN_A after registering.
let peer = Registration::new(
        Url::new("https://cpo.example.com/ocpi/versions")?,
        CredentialsToken::new("token-a-received-out-of-band")?,
    )
    .discover(client.transport()).await?
    .select_best(client.transport()).await?;

// Refuse to register with a peer that does not implement what we need — before POSTing.
peer.require(&[(ModuleId::Locations, InterfaceRole::Sender)])?;
let peer = peer.register(client.transport(), &my_credentials()).await?;

// Then pull, following every `Link: rel="next"` header.
// Bind the transport, the peer and the party you call as — once, not per call.
let cpo = client.peer(&peer, me);
let mut locations = cpo.locations().list(PageQuery::new())?;
while let Some(location) = locations.next().await? {
    println!("{} {}", location.id, location.name.as_deref().unwrap_or(""));
}
```

The client **refuses to connect where it should not.** Every URL a peer hands it is checked
against a `UrlPolicy` (HTTPS only, no private networks), on every redirect hop and on the address
actually connected to, so DNS rebinding and a `302` to cloud metadata both fail
([security](https://hupe1980.github.io/ocpi-kit/docs/reference/security/)). It **validates what it
sends**, **only retries `GET`**, as the spec requires, and never logs a token — or a card uid: a
URL is shown up to its module endpoint in spans and errors.

## Server

```rust
use ocpi_kit::server::{InMemoryTokenStore, OcpiRouter};
use ocpi_kit::{types::Url, VersionNumber};

// Answers /ocpi/versions, and each version under /ocpi/{version}.
let app = OcpiRouter::new(Url::new("https://cpo.example.com/ocpi")?, Arc::new(InMemoryTokenStore::new()))
    .versions([VersionNumber::V2_3_0, VersionNumber::V2_2_1])
    .credentials(my_credentials_handler)
    .locations_sender(my_locations)
    .build();

axum::serve(tokio::net::TcpListener::bind("0.0.0.0:8080").await?, app).await?;
```

One trait per module and interface — Locations, Sessions, CDRs, Tariffs, Tokens, Commands,
Charging Profiles, Payments, Hub Client Info, Invoice Reconciliation and Credentials — and the
router handles the rest:

* **The status-code rules.** Only the HTTP-layer errors get an HTTP error status; everything that
  reached the OCPI layer is `200 OK` with a four-digit code in the body. A rate limit returns
  `OcpiError::TooManyRequests` — `429` with `Retry-After`, which the client honours.
* **`CREDENTIALS_TOKEN_A` scoping.** A bootstrap token used on any module other than `credentials`
  and `versions` gets a 401.
* **Ownership of client-owned objects.** A platform writing under a `country_code`/`party_id` that
  is not one of its own roles gets a 404, and your handler is never called.
* **Roles, not just parties.** `context.requester_holds(Role::Cpo)` answers from the handshake, for
  a module you serve to one role only.
* **`X-Request-ID` / `X-Correlation-ID`**, echoed and generated.
* **`/versions` and version details generated from exactly what was mounted**, so discovery cannot
  disagree with reality.
* **The PATCH rule.** A patch without `last_updated` never reaches a handler.
* **Every version you serve.** Handlers are written against `v2_3_0`; the router upgrades each
  request and downgrades each response at the edge, for 2.2.1 and (with `serve_2_1_1_as`) 2.1.1.
  A partner may only call the version it registered, and `context.lossy` tells your handler what
  the translation lost or assumed.
* **The callback URLs OCPI leaves to you.** Charging Profiles' `ChargingProfileResult` and
  `ClearProfileResult` are the same JSON shape, so only the `response_url` can tell them apart. The
  router mounts one path per result kind and `server::CallbackUrls` builds the matching URLs; the
  CPO posts back with `commands().post_result(…)` and its Charging Profiles siblings.

## Hub

One call turns an authenticated request into something the hub can relay, and refuses what must
not be relayed: an `OCPI-from` the platform did not register, a configuration module, token A.

```rust
let request = Forwardable::from_request(&parts, &body, &peer, VersionNumber::V2_3_0, &config)?;
let relayed = forwarder.relay(&request, &to, request.routing.clone()).await;   // 2.3.0 ⇄ 2.2.1
// relayed.outcome?.status_message: "version bridged with 1 loss(es): /help_phone: …"
```

`Forwardable::scenario()` tells Direct, Broadcast Push, Open Routing and GET All apart from the
headers and method, and **refuses the combinations that are none of them**: a `GET` addressed to
the hub is never broadcast. Forwarded requests get a new `X-Request-ID` and keep the
`X-Correlation-ID`; `last_updated` is never touched. Fan-out is concurrent and bounded. A crossing
a hub cannot translate (anything involving 2.1.1) is refused unless you opt into
`Unbridgeable::RelayVerbatim`.

## Tariffs

OCPI is the only protocol that carries both the tariff and the metering data, so a session's cost
is computable from what crosses the wire. That is how an eMSP checks a CPO's invoice.

```rust
let breakdown = PricingEngine::new().price(&session, &tariffs)?;
assert_eq!(breakdown.total_excl_vat.to_string(), "5.00");
```

The arithmetic is exact, and what the specification leaves open — rounding, and `step_size`, which
OCPI 3.0 removes — are settings on `PricingPolicy`. The engine reads **`tax_included`**, so a
tax-inclusive price is not billed with the tax added a second time; where no rate is named, a
`TaxIncludedWithoutRate` note says the net figure is not derivable. The tax lines always sum to
exactly `total_incl - total_excl`, a property test under all three readings of `tax_included`.

It also **audits the CDR it is pricing**. A Charging Period that outlasts the Price Component
pricing it breaks the rule *"A CPO SHALL at least start (and add) a ChargingPeriod every
moment/event that has relevance for the total costs of a CDR"*. The engine prices it at the rate
that applied when it began — there is nothing better to do with the data — and then **says so**:

```console
$ ocpi price cdr.json --tariff tariff.json
ENERGY                10 billed (        10 measured)  =        2.0 excl. VAT,          0 VAT
TOTAL                2.0 excl. VAT,        2.0 incl. VAT

[period_spans_price_change] the ENERGY Charging Period starting here outlasts the Price Component
that prices it: element 1 applies at the start and element 0 by the time the period ends. …

the CDR's own total agrees
error: the CDR did not reconcile; see the breakdown above
```

The total agrees and the CDR is still malformed, so the command exits 1. `verify_cdr` also checks
the CDR against **itself** — `total_energy`, `total_parking_time` and `total_time` against its own
Charging Periods and timestamps — which needs no tariff and admits no interpretation.

## Linting a tariff

`validate()` answers *"is this object conformant?"*. `lint()` answers the question that costs
money: **does this tariff say what its author meant?**

```console
$ ocpi lint tariff.json
[unreachable_element] /elements/1/price_components/0: element 0 prices ENERGY and its restrictions
always match, so this Price Component can never apply. The unrestricted element is the fallback
and belongs last
```

Each finding carries a JSON Pointer: a dead element behind a fallback, a `TIME` `step_size` that
`PARKING_TIME` always absorbs, an impossible restriction, a VAT rate on a tariff that says no tax
applies. `ocpi lint --profile ocpi3` (`LintProfile::Ocpi3Ready`) also lists every `step_size` to
set to 1 before OCPI 3.0 drops the field.

## Conformance

Drive a live peer through the specification's rules and report where it disagrees.

```console
$ ocpi conformance https://cpo.example.com/ocpi/versions
```

```text
[+] versions.common   the peer offers a version this build speaks
                      2.3.0, 2.2.1
[x] headers.request_id  X-Request-ID is echoed
                      absent from the response
                      spec: 2.3.0 §transport_and_format_request_id
[!] module.xlimit     locations sends an X-Limit header
                      absent, so a client cannot tell whether its limit was reduced

21 passed, 1 failed, 1 warnings, 4 skipped
```

It checks discovery, the endpoint list, header echoing, clock skew, authentication, and one page
from every Sender interface the peer offers — pagination headers, limits, `Link: rel="next"`,
object conformance, whether every advertised URL is one a partner may call, and whether the peer
actually applies `offset` and `date_from`. Every check names the specification anchor behind it.

It is **read-only** — `GET`s plus two deliberately-unauthenticated requests — so it is safe against
a production partner. It exits non-zero on failure, and `ocpi_kit::client::Conformance` is the
same runner as a library type.

## CLI

```console
$ cargo install ocpi-kit --features cli

$ ocpi validate --as location location.json      # every length limit and cross-field rule
$ ocpi versions https://cpo.example.com/ocpi/versions --token "$OCPI_TOKEN"
$ ocpi pull locations https://cpo.example.com/ocpi/versions  # $OCPI_TOKEN, every page
$ ocpi pull payment-terminals https://ptp.example.com/ocpi/versions
$ ocpi price cdr.json --tariff tariff.json      # what it should have cost, and why
$ ocpi lint tariff.json                         # legal, conformant, and still wrong
$ ocpi convert --as cdr --from 2.2.1 --to 2.3.0 cdr.json
$ ocpi conformance https://cpo.example.com/ocpi/versions   # read-only, exits non-zero on failure
$ ocpi serve-mock                                # a conformant peer on :8080, for a partner to hit
$ ocpi schema location --version 2.3.0
```

`serve-mock` runs `testkit::MockPeer`, a conformant party a partner can point a half-written client
at; the test suite holds it to this crate's own conformance runner. `--version 2.2.1` serves 2.2.1
from the same handlers.

## Identifiers

`contract_id` and `evse_id` stay strings on the wire. Parse them when you compare or key them:

```rust
let id: ContractIdParts = "DE-8AA-CA2B3C4D5-L".parse()?;   // ISO 15118-1 eMAID, check character verified
assert_eq!(id, "de8aaca2b3c4d5".parse()?);                // one contract, one whitelist key
assert_eq!(EvseIdParts::parse("N*LTNM*E1"), Err(InvalidIdFormat::Separator { position: 1 }));
```

Both deserialise through `parse`, so a whitelist file loads into a `HashSet<ContractIdParts>`
([eMAIDs and EVSE IDs](https://hupe1980.github.io/ocpi-kit/docs/concepts/identifiers/)).

## How it is verified

Every public item names the specification anchor it implements (`Spec: 2.3.0 §…`), and CI checks
the crate against **pinned** specification sources: every object's fields, every enum's values,
every field's cardinality and length, and all 218 of the specification's own examples, each with a
recorded expectation. A weekly job fails when an upstream branch moves.

On top: property tests for the laws the crate relies on, seven fuzz targets seeded from the
examples (one decodes every object in the model), mutation testing over the pricing engine,
misbehaving mock peers, a hub relaying to real servers asserting on the headers they received,
every advertised endpoint called under five router layouts, and the conformance runner pointed at
this crate's own server. Clippy `pedantic`, every feature pair, `cargo deny`. Exact arithmetic costs about 9× an
`f64` add, under 2% of decoding the page it arrived on.
See [how it is verified](https://hupe1980.github.io/ocpi-kit/docs/reference/verification/) and
[spec traceability](https://hupe1980.github.io/ocpi-kit/docs/reference/traceability/).

## Documentation

* [API documentation](https://docs.rs/ocpi-kit) — every item, with the spec anchor it implements
* [Reading a CDR](https://hupe1980.github.io/ocpi-kit/docs/concepts/reading-a-cdr/) — period
  boundaries, signed metering data, token identity and delivery latency
* [eMAIDs and EVSE IDs](https://hupe1980.github.io/ocpi-kit/docs/concepts/identifiers/) — the
  formats, the check character, and why an id is refused
* [The guide](https://hupe1980.github.io/ocpi-kit/docs/) — the protocol in brief, concepts,
  per-layer walkthroughs, [interop notes](https://hupe1980.github.io/ocpi-kit/docs/reference/interop/),
  [how this is verified](https://hupe1980.github.io/ocpi-kit/docs/reference/verification/), the
  [spec errata](https://hupe1980.github.io/ocpi-kit/docs/reference/errata/) and the
  [design decisions](https://hupe1980.github.io/ocpi-kit/docs/reference/decisions/) behind the crate
* [CHANGELOG.md](CHANGELOG.md) — what changed in each release

## Minimum supported Rust version

1.96. Raising it is a minor-version change.

## Contributing

Issues and pull requests are welcome. `cargo test --all-features`, `cargo clippy --all-targets
--all-features` and the `xtask` checks must pass; CI runs them plus a feature-combination sweep,
`cargo deny` and a docs build.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

OCPI is a protocol owned and maintained by the [EVRoaming Foundation](https://evroaming.org/).
This project is not affiliated with the EVRoaming Foundation.
