+++
title = "How this crate is verified"
weight = 10
description = "How the ocpi-kit Rust crate is tested against the OCPI spec: censuses, example round-trips, property tests, fuzzing, mock peers and benchmarks."
+++

How `ocpi-kit` is checked against the OCPI specification, and what its guarantees cost at run
time. Each technique below catches a class of problem the others cannot.

## The specification, pinned

The OCPI sources are CC BY-ND 4.0, so the repository does not vendor them. It commits
`spec-sources.toml`, naming each release, branch and **commit**, and `spec-sources.lock`, a SHA-256
of all 392 files the censuses read.

```console
$ cargo run -p xtask -- spec-sync --fetch    # materialise exactly those commits
$ cargo run -p xtask -- spec-sync --check    # 392 files match the lock exactly
$ cargo run -p xtask -- spec-sync --latest   # has upstream edited a released branch?
```

CI runs the first two before the censuses, so every check below runs against known sources on
every push. OCPI edits released branches **in place**, so a weekly job runs `--latest` and fails
when a pinned branch moves. See [Spec traceability](@/docs/reference/traceability.md).

## Field census against the specification's tables

`cargo run -p xtask -- spec-coverage --check` parses the `Property | Type | Card. | Description`
tables out of the AsciiDoc and the field lists out of the Rust source, per release, and reports
anything missing, extra or renamed.

```text
=== OCPI 2.3.0 ===                 60 object(s) match exactly
=== OCPI 2.2.1 ===                 53 object(s) match exactly
=== OCPI 2.1.1 ===                 33 object(s) match exactly
=== OCPI 2.3.0 bookings branch === 70 object(s) match exactly
```

A field one release adds to an object another release also defines is declared in the tool's
`BRANCH_ONLY_FIELDS` table, so it is checked where it belongs and ignored where it does not.

## Enum census against the specification's value tables

`cargo run -p xtask -- enum-coverage --check` does the same thing one level down: the **values**
of every enum, against the tables that define them.

```text
=== OCPI 2.3.0 enums ===   35 enum(s) match exactly
=== OCPI 2.2.1 enums ===   31
=== OCPI 2.1.1 enums ===   20
=== bookings branch ===    38
```

A missing enum value stops a conformant peer's object decoding on a closed enum; on an open one
the value survives in `Custom(_)` and silently never matches the `match` arm written for it. A
fixture round-trip finds neither unless the specification ships an example using that value.

## Field-shape census against the same tables

`cargo run -p xtask -- field-shapes --check` reads the two columns the other two censuses do not:
the cardinality marker and the declared length.

```text
=== OCPI 2.3.0 field shapes ===   310 field(s) match
=== OCPI 2.2.1 field shapes ===   249
=== OCPI 2.1.1 field shapes ===   145
=== bookings branch ===           377
```

A field the table marks `?` and the crate makes required rejects a conformant peer's object; one
marked `1` and modelled `Option` lets this crate emit an object missing a mandatory field. A length
that is too small reports a conformant value as `TooLong` and, with outgoing validation on, refuses
to send it.

## Round-trip of every example the specification ships

`tests/fixtures.rs` decodes each of the 218 JSON examples into the type the specification says it
is, validates it, re-encodes it, and asserts *canonical* equality with the source — same keys,
same values, with only key order and number formatting normalised.

| Corpus | Examples |
|---|---|
| 2.3.0 edition 2 (core and Payments) | 72 |
| 2.2.1 | 59 |
| 2.1.1 | 18 (extracted from the inline Markdown) |
| 2.3.0 bookings branch | 69 |

Every file must have a recorded expectation, so a newly synced example cannot pass unexamined:

* **`Ok`** — decodes, validates and round-trips.
* **`Erratum`** — the specification's own example is wrong and cannot decode, with the reason
  written down. The test asserts it still *fails*, so an upstream fix surfaces as a failure.
* **`Tolerated`** — decodes and validates, but does not round-trip byte-for-byte because the
  example is written in a way this crate accepts and normalises. The 2.1.1 CDR writes `price` as
  the JSON string `"2.00"`; it is parsed exactly and emitted unquoted.

See [Spec errata](@/docs/reference/errata.md).

## Nothing is dropped in silence

A round-trip cannot prove a downgrade is honest: going back always loses something, so comparing
values would pass a conversion that dropped a field without saying so. `tests/version_bridging.rs` walks the JSON: every leaf pointer present in a 2.3.0 example and
absent from its 2.2.1 downgrade has to be **named** by the `Lossy` report, exactly or by a prefix.
The only exceptions are an explicit table of *renames* — `before_taxes` → `excl_vat`, the tax
lines, and `tax_included` — which is itself the whole semantic difference between the two versions'
money. A field modelled without a matching `lossy.record` fails here.

## Property tests

`tests/properties.rs` proves the laws the rest of the crate relies on, for every input rather than
for the ones somebody wrote an example of:

* `CiString`'s `Eq`, `Hash` and `Ord` agree — the law every `HashMap` keyed on an identifier needs
* a length limit is reported, never enforced on ingest, and counts characters rather than bytes
* every realistic decimal survives the JSON boundary exactly, and integers stay integers
* decimal addition is order-independent
* a timestamp round-trips and its text form is idempotent
* a merge patch is idempotent, `null` removes exactly one key, and a patch without `last_updated`
  never applies
* a page query survives the URL, and clamping a limit only ever lowers it
* a `Price` crossing to 2.3.0 and back is unchanged, and every reported loss names a field and a
  reason
* every violation carries a well-formed RFC 6901 pointer
* every spelling of an eMAID — separators, case, with or without its check character — parses to
  one value with one hash, and only the computed check character is accepted
* loading an eMAID or EVSE ID from JSON is parsing it, and every position a refusal names lies
  inside the input

and nine that assert **panic-freedom** for every parser a peer controls the input of — the
`Authorization` and `Link` headers, the pagination headers, the envelope from arbitrary bytes,
`DateTime`/`Number`/`PartyRef`/`Url` from arbitrary text, RFC 7396 merge over values that are not
objects, the version bridge and its endpoint classifier, and the eMAID and EVSE ID parsers. This
crate forbids `unsafe`, so a hostile peer's leverage is a panic, and one inside a hub's forwarder
kills a task holding somebody else's message.

Plus three the pricing engine's output has to satisfy for **any** tariff and **any** session —
under all three readings of `tax_included`, since each one means something different by
`quantity × price`:

* the tax lines account for exactly the difference between the two totals
* the inclusive total is never below the exclusive one, and neither is ever negative
* the whole breakdown round-trips through JSON

The first catches what no assertion on a total can: tax lines accumulated at a different
precision from the totals they reconcile with.

## Lints against the specification's own tariffs

`tariffs::lint` reports the Tariff constructions that are legal, conformant and still not what
their author meant. A test runs it over the tariffs the specification publishes as models to copy,
where it must stay silent — with one recorded exception: `tariff_13` carries a `TIME` `step_size`
that its own chapter's rule makes inert. See [Spec errata](@/docs/reference/errata.md).

## Snapshots of what a person reads

Round-trip tests prove a value survives, not that it is *legible* — and a `Link` header, an error
envelope and a priced session are all read by people.

`tests/snapshots.rs` covers the pagination headers of a middle page and a last page, the crate's
**whole error vocabulary** rendered as the JSON a peer is shown, and two priced sessions: the
specification's own `step_size` worked example in full, and the same session under the OCPI 3.0
policy that has no `step_size`.

When one changes, the diff is the review — `cargo insta review`.

Rendering a `CostBreakdown` in full is also what shows a quantity with more significant digits
than a JSON number holds; a total alone never shows it.

## The client against peers that behave badly

`tests/end_to_end.rs` drives this crate's client against its server over a real TCP socket, which
proves the two agree — not that the client survives a peer that *disagrees*.

`tests/mock_peer.rs` covers that: peers each wrong in one specific way, and what the client does
about it. A peer offering only OCPI 3.0, one missing a required module, one wanting an unencoded
token, one whose pagination points at itself forever, one whose result set shrinks mid-crawl, one
answering `2003` inside a `200`, one sending a three-character `country_code`, one failing once with
a 503.

`tests/modules.rs` covers a third thing again: agreement between a **router mount and a URL
builder**. Those are two independent statements about one path, written in different files, and
unit tests on either side pass happily while the two disagree. Every test there drives this
crate's client against this crate's server over a real socket, for the modules whose callback URLs
the specification leaves to the implementation — Charging Profiles, Payments, Hub Client Info, and
the asynchronous half of Commands.

## The hub, against downstream servers that record what they got

The hub is where the specification's five routing tables become code, and where getting
`OCPI-to-`/`OCPI-from-` wrong is invisible until a partner complains.

`tests/hub.rs` therefore runs a real hub against real downstream servers over real sockets and
asserts on **the headers the downstream party actually received**, not on what the forwarder
intended to send. All four scenarios' rows, the new-`X-Request-ID`/same-`X-Correlation-ID` rule,
broadcast reaching opposite roles only and never its own sender, a suspended platform, an
unreachable one, and the `4001`/`4002`/`4003` mapping.

## Two versions on one wire

`tests/versions_on_the_wire.rs` asserts on the JSON that actually left the socket, because a test
using the crate's own types on both sides tests nothing about the crossing:

* a `Tariff` from a router published as 2.2.1 must **not** carry `tax_included`, and the same
  handler on a 2.3.0 router must;
* a `Location`'s `help_phone` is dropped at the 2.2.1 edge and is still there in the handler's own
  store, so the translation is at the boundary and nowhere else;
* a client whose peer registered as 2.2.1 reads canonical `v2_3_0` objects and writes 2.2.1 ones;
* a PATCH that both versions read the same way goes through, and one that writes `help_phone` is
  refused with the GET → PUT recovery;
* a hub relays between a 2.3.0 requester and a 2.2.1 CPO in both directions, and the loss report
  reaches the requester in the `status_message`;
* a router asked to publish a version this build cannot write refuses to start.

`tests/version_bridging.rs` carries every 2.2.1 spec example to 2.3.0 and back, and checks the one
claim `ObjectKind::divergent_fields` makes — that no top-level field outside its list moves across
the boundary. That list is what decides whether a merge patch may cross, and a patch is the one
document this crate cannot verify by decoding it, so it is verified against the corpus instead.

## The conformance runner, pointed at ourselves

The [conformance runner](@/docs/layers/conformance.md) runs against this crate's own server in the
test suite, and against the [reference peer](@/docs/layers/testkit.md) that `ocpi serve-mock`
serves. Every check it makes is a rule the router is supposed to follow, so the three keep each
other honest.

## Every field reaches the validator

`Validate` is written by hand, one `validate_fields!` call per object, and a field added to a
struct but not to that call is invisible: the object decodes, validates clean, and the peer's value
is never reported.

`cargo run -p xtask -- validate-coverage` compares the two — 728 fields across 114 objects — and is
type-driven rather than a list of names: a `bool` carries no constraint the specification could
state, while a `CiString`, a `Number` or an enum does.

## Fuzzing, seeded from the specification

The property tests assert panic-freedom for every parser a peer controls the input of, over
**generated values**. `fuzz/` makes the same claim over **generated bytes**, which is what finds
the input no generator would think to build.

Seven libFuzzer targets — `wire`, `envelope`, `patch`, `bridge`, `pricing`, `headers`, `ids` —
cover the decoders, the merge-patch path, the version bridge, the pricing engine, the transport
headers and the eMAID and EVSE ID parsers. `pricing` decodes a CDR and a Tariff out of one input,
prices one against the other, and **asserts the breakdown's own invariant** — the tax lines account
for exactly the difference between the two totals — on every input that gets that far.

**`wire` is generated, not listed.** It decodes every object in the model — 114 of them, every
non-generic `pub struct` that derives `Deserialize` in every version — from a list that
`cargo run -p xtask -- fuzz-targets` writes from the source. CI runs it with `--check`, so an
object added to the model and not to the list fails the build: a decoder that reads a peer's bytes
in production cannot go unfuzzed. The first byte of an input selects the object, so each input
exercises one decoder and the fuzzer's coverage feedback is about that one; the seeder tags every
example, and every object nested in one, with the byte of each object it decodes as.

```console
$ cargo run -p xtask -- fuzz-corpus     # seed from the 218 examples
$ cd fuzz && cargo +nightly fuzz run pricing -- -max_total_time=300
```

Seeding spares the fuzzer rediscovering that OCPI documents are JSON. A nightly workflow runs every
target for five minutes, carries the corpus over from the previous night, and keeps whatever
crashes.

The nightly run covers the number-reading targets twice, with and without `exact-json`, because the two
builds read numbers through different code.

`tests/hostile_numbers.rs` covers the same ground without a fuzzer: it puts the largest number that decodes
into every decimal field of generated Sessions, CDRs and Tariffs, then validates, prices, verifies, lints
and converts them.

## Mutation testing

`cargo mutants` over the pricing engine: 169 mutants, 121 caught, 32 unviable, 12 timeouts, 4
missed. It is where the boundary tests come from. The specification is explicit about which bounds
are inclusive and which exclusive — `min_kwh` inclusive, `max_kwh` exclusive, `min_duration`
inclusive, `max_duration` exclusive — and the only input that tells `<` from `<=` is a session
landing exactly on one, so there is a test per boundary quoting the sentence it is about.

The four survivors are listed rather than rounded away: three are equivalent mutants, and one is
the `+` in "one second before the period ends", where both readings land inside the same tariff
element.

## Everything else

Every test target runs under three feature sets on three platforms, and once more with the exact
JSON boundary (`exact-json`).

* Clippy at `pedantic` with `-D warnings`, under three feature sets.
* Every feature, and every pair of layer features, compiled — this is what catches a layer using a
  wire model it never declared a dependency on, invisible while that model is a default feature.
* `cargo deny` over bans, licences, sources and advisories.
* `xtask no-floats` over every source file, and `xtask dead-config` over every public configuration field.
* The benchmarks compile in CI, so they cannot rot.

```console
cargo test --all-features
cargo bench --bench wire            # what the guarantees cost
cargo run -p xtask -- no-floats
cargo run -p xtask -- spec-coverage --check
cargo run -p xtask -- enum-coverage --check
cargo run -p xtask -- dead-config

# The docs are built the way docs.rs builds them: nightly, with `--cfg docsrs` so the
# `doc(cfg(…))` feature badges are compiled in. Plain `cargo doc` on stable does not see
# them, and so does not see the warnings they can produce.
RUSTDOCFLAGS='-D warnings --cfg docsrs' cargo +nightly doc --no-deps --all-features
```

## What the guarantees cost

Every `number` is a `Decimal` rather than an `f64`, and every object carries a `#[serde(flatten)]`
map so unknown fields survive. Both have a price; `cargo bench --bench wire` measures it.

Indicative figures from one developer machine — the ratios are the point:

| | |
|---|---|
| decode one Location (2.5 KB) | 3.7 µs — about 650 MiB/s |
| encode one Location | 2.3 µs |
| decode a page of 200 Locations | 235 µs |
| validate a page of 200 Locations | 182 µs |
| parse / write one `Number` | 58 ns / 70 ns |
| **sum 1000 `Decimal`s** | **4.4 µs** |
| **sum 1000 `f64`s** | **0.46 µs** |
| apply a merge patch to a Location | 12.7 µs |
| price one session against a complex tariff | 0.7 µs |
| price a CDR of 1920 Charging Periods | 0.5 ms |

Exact arithmetic is about **9× slower** than binary floating point, and a thousand decimal
additions still cost under 2% of decoding the page they arrived on. The arithmetic is not where
the time goes.

`from_slice` is *slower* than `from_str` here, not faster: the input is already valid UTF-8, so
`from_str` skips a check `from_slice` must perform. If your bytes come off a socket, measure.
