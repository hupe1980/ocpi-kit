+++
title = "Install and features"
weight = 10
description = "Add the ocpi-kit Rust crate with cargo add and choose the cargo features your OCPI role needs: wire models, client, server, hub, tariffs."

[extra]
seo_title = "Install the OCPI crate for Rust"
+++

How to add `ocpi-kit` to a Rust project, and which cargo features to turn on for your OCPI role.

```console
cargo add ocpi-kit
cargo add ocpi-kit --features client,tariffs   # or whichever your role needs
```

The default features are `v2_3_0`, `v2_2_1` and `transport` — enough to decode, validate and
envelope OCPI messages without pulling in an HTTP stack.

## The feature map

| Feature | Pulls in | What it gives you |
|---|---|---|
| `v2_3_0` | — | the OCPI 2.3.0 **edition 2** wire model, 60 objects, Payments and Invoice Reconciliation included. The canonical model of this crate |
| `v2_2_1` | `v2_3_0` | the OCPI 2.2.1 wire model, 53 objects, defined as a delta |
| `v2_1_1` | `v2_3_0` | the OCPI 2.1.1 wire model, 33 objects; with `client` or `server`, 2.1.1 partners are served and called |
| `bookings` | `v2_3_0` | the Bookings module of the 2.3.0 `bookings` release branch, and the fields it adds to core objects |
| `transport` | — | envelope, status codes, headers, credentials tokens, pagination, routing, PATCH |
| `client` | `transport`, `v2_3_0`, `convert`, `reqwest`, `tokio` | async client and the registration handshake |
| `server` | `transport`, `v2_3_0`, `convert`, `axum`, `tokio` | the router and its module traits |
| `hub` | `client`, `server` | routing table, forwarder, aggregation, version bridging |
| `convert` | `v2_2_1`, `v2_3_0` | `Upgrade`/`Downgrade` with loss accounting, and the JSON-level bridge |
| `tariffs` | `v2_3_0`, `tzdb`, `tz-rs` | the pricing engine, the Tariff linter and the CDR verifier |
| `testkit` | `transport`, `v2_3_0`, `convert` | validated samples, a seeded generator, in-memory stores and `MockPeer` |
| `schema` | `schemars` | `JsonSchema` for every wire type |
| `exact-json` | `serde_json/arbitrary_precision` | exact JSON numbers, no float at the boundary — build-wide, so opt-in; see [Numbers](@/docs/concepts/numbers.md) |
| `full` | all of the above but `exact-json` | everything except `exact-json` and the CLI |
| `cli` | `full`, `clap` | the `ocpi` binary |

The [conformance runner](@/docs/layers/conformance.md) comes with `client`; it needs no feature of its
own.

**Payments is core; Bookings is a branch.** `v2_3_0` follows OCPI 2.3.0 *edition 2*, the text sent
to CEN-CENELEC, which includes Payments (with `Tariff.preauthorize_amount`) and Invoice
Reconciliation. Bookings is a release branch that adds a module and `Cdr.booking_id`; the
`bookings` feature mirrors it. Which release defines what is
[checked](@/docs/reference/traceability.md) against pinned sources, not remembered.

`client`, `server` and `hub` enable `convert` for the same reason they enable `v2_3_0`: they speak
the canonical model and translate the peer onto it, so a peer on OCPI 2.2.1 — most of the market —
is readable at all. See [Versions and conversion](@/docs/concepts/versions.md).

Feature selection is real dependency isolation: with the default features the crate has no
async runtime, no HTTP client and no TLS stack. `types` alone (`--no-default-features`) compiles
for `wasm32`, so the same models can power browser tooling.

## Version support at a glance

A version number this build does not model is still *parsed* — `VersionNumber::Custom("3.0")` —
so discovery against a future peer never fails outright. Only the wire models are gated.

Two questions that look alike and are not:

* `VersionNumber::is_supported()` — does this build have a **wire model** for that version?
* `convert::wire::bridgeable(&from, &to)` — can this build carry a **document between** two of
  them? 2.2.1 ↔ 2.3.0 always, and 2.1.1 with the `v2_1_1` feature. See [Versions and conversion](@/docs/concepts/versions.md).

## Minimum supported Rust version

1.96, edition 2024. Raising the MSRV is a minor-version change.

## Installing the CLI

```console
cargo install ocpi-kit --features cli
```
