+++
title = "Testkit"
weight = 70
description = "The ocpi-kit testkit: OCPI sample objects in 2.3.0, 2.2.1 and 2.1.1, a seeded generator of valid and deliberately broken documents, in-memory stores, and MockPeer, a conformant party."
+++

The `testkit` feature is the scaffolding every OCPI integration builds and nobody wants to
maintain: conformant sample objects in every version, hostile ones with the answer they must get,
stores that paginate the way the specification says, and a complete party you can run.

It is deliberately dependency-light — no HTTP mocking framework, no test runner — so it works from
a unit test, an integration test, a fuzz target or a demo binary.

## Sample objects

```rust
use ocpi_kit::testkit::sample;

let location = sample::location("LOC1")?;
let tariff = sample::tariff("T1", "0.25")?;
```

Every one validates and round-trips through JSON, asserted by a test — a sample that quietly
stopped conforming would make every test built on it meaningless.

`sample::start_session(response_url)` and `sample::command_result()` cover the two halves of a
remote start.

### In the 2.2.1 and 2.1.1 shapes

Playing a partner on an older version? `sample::v2_2_1` and `sample::v2_1_1` have the samples as
that version writes them:

```rust
let session = sample::v2_2_1::session("101")?;
let body = serde_json::to_string(&session)?; // what a 2.2.1 CPO pushes
```

Each is the canonical sample crossed by this crate's own conversion. For 2.2.1 a test asserts the
crossing records no loss and upgrades back to the canonical sample — so what your handler receives
behind a 2.2.1 router is exactly `sample::session("101")`. A 2.1.1 sample names no owner, carries
`auth_id`, and a Session or CDR embeds the sample Location.

## Many different objects: `Generator`

A sample is *an* object. For a property test, a load test or a fuzz seed you want many different
ones, and the same ones again tomorrow:

```rust
use ocpi_kit::testkit::Generator;
use ocpi_kit::{v2_2_1, v2_3_0};

let mut generator = Generator::new(42);
let location: v2_3_0::locations::Location = generator.next();
let cdr: v2_2_1::cdrs::Cdr = generator.next();
```

Locations, Sessions, CDRs, Tariffs and Tokens, in 2.3.0, 2.2.1 and 2.1.1. It varies identifiers, owning
parties, coordinates, statuses, energy, times and prices, and the number of EVSEs, connectors and
charging periods. Every draw validates, survives JSON, and crosses between the versions without
loss; the tests check that over thousands of seeds. A CDR's energy dimensions add up to its
`total_energy`, and its periods sit inside its start and end, because `Validate` would say so if
they did not.

The same seed draws the same objects on every platform: the state is one `u64` advanced by
SplitMix64, with no dependency, and a test pins the sequence so a change to it is deliberate.

## A hostile partner: one mutation, one verdict

A partner's bug is usually one field: missing, `null`, the wrong type, too long, an enum value in
the wrong case. `Generator::hostile` draws a valid object of any version, breaks it in one place,
and tells you what a conforming party answers:

```rust
use ocpi_kit::testkit::{Generator, Verdict};
use ocpi_kit::v2_2_1;

let mut generator = Generator::new(42);
let hostile = generator.hostile::<v2_2_1::tokens::Token>();

println!("{} was {:?}", hostile.mutation.pointer, hostile.mutation.kind);
let answer = my_endpoint.put(&hostile.document).await;
match hostile.verdict {
    Verdict::Valid => assert!(answer.is_ok()),         // an unknown member, a longer name
    Verdict::Invalid(_) | Verdict::Undecodable(_) => assert_eq!(answer.status_code(), 2001),
}
```

The verdict is this crate's own strict reading — the decoder, then `Validate` — so your endpoint is
held to the same rules as the mock. `Generator::mutate(&mut value)` applies one mutation to any
JSON document of your own, and `Verdict::of::<T>(&value)` judges one.

## In-memory stores

```rust
use ocpi_kit::testkit::InMemoryLocations;

let store = InMemoryLocations::with_page_size(10);
store.put(sample::location("LOC1")?);
let page = store.page(&query, &base);   // Link, X-Total-Count and X-Limit already right
```

`page()` is the part worth having: `offset`, `limit`, `date_from` **inclusive**, `date_to`
**exclusive**, `X-Total-Count` over the filtered set rather than the returned page, and a
`Link: rel="next"` carrying the original filters forward. Each is a rule the
[conformance runner](@/docs/layers/conformance.md) checks a real peer for.

## `MockPeer` — the other side of the socket

```rust
use ocpi_kit::server::OcpiRouter;
use ocpi_kit::testkit::MockPeer;

let peer = MockPeer::cpo(root_url).seeded();
let app = peer.router(&[VersionNumber::V2_3_0]).build();
```

A complete OCPI party over those stores: both interfaces of Locations, Sessions, CDRs, Tariffs and
Tokens, plus `credentials`. It is what [`ocpi serve-mock`](@/docs/getting-started/cli.md) runs.

Writing this is otherwise the first day of every OCPI project, and the same day for everybody — a
dozen handler traits over a `HashMap`, each an opportunity to get pagination or the ownership rule
slightly wrong and then test against your own mistake.

**Conformant, and checked rather than claimed.** The test suite runs this crate's own
[conformance runner](@/docs/layers/conformance.md) against it and requires a clean report: real-time
authorization answers `2004` for an unknown token, a `PUT` under someone else's party is a `404`, a
`PATCH` without `last_updated` never reaches a handler, a re-POSTed CDR is refused, and
`offset`/`date_from` are applied.

The stores are reachable through it, so a test can seed and inspect:

```rust
peer.locations.put(sample::location("LOC2")?);
assert_eq!(peer.cdrs.len(), 1);
```

`MockPeer::msp(base)` gives the other role. `token_store()` returns a store that accepts
`test_token("c")` as the *opposite* party, so the router's ownership check behaves the way it would
in a real deployment rather than waving everything through.

It serves Locations, Sessions, CDRs, Tariffs, Tokens and Invoice Reconciliation, both interfaces
of each. Its Invoice Reconciliation Sender lists only the records the peer issued itself: a record
a partner pushed to it is that partner's invoice, and is never listed to another partner.

### What it is not

Not a charge point. Commands, Charging Profiles and Payments are not mounted on purpose: a mock that
answered `ACCEPTED` and never called the `response_url` back would teach a client the wrong lesson,
and one that did call back would need a Charge Point to have an opinion. Version discovery
advertises exactly what is mounted.

### It speaks every version you name

```rust
let app = peer.router(&[VersionNumber::V2_3_0, VersionNumber::V2_2_1, VersionNumber::V2_1_1]).build();
```

One router, one `/versions`, each version under its own path. The handlers are written once,
against the canonical 2.3.0 model; `/2.2.1/tariffs` answers a `Tariff` with no `tax_included`, and
`/2.1.1/cdrs` a CDR with a whole Location. A partner may only call the version it registered, so
`test_token("c")` is registered in the first version and `test_token("2.2.1")`,
`test_token("2.1.1")` in the others. `peer.mount(router)` puts the same handlers on a router of
your own. See [Versions and conversion](@/docs/concepts/versions.md).

## Test parties and tokens

`test_cpo()` is `NL/TNM`, `test_msp()` is `DE/ABC`, `test_hub()` is `NL/HUB`, and `test_token("c")`
is the literal `test-token-c`. `registered_peer` and `bootstrap_peer` take the partner's
`PartyRole`s. Recognisable constants on purpose: one that leaks into a log or a
fixture is obvious at a glance.
