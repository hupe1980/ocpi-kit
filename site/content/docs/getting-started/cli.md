+++
title = "The CLI"
weight = 30
description = "The ocpi command-line tool: validate OCPI payloads, inspect a peer, pull a module, price and lint tariffs, check conformance, serve a mock."

[extra]
seo_title = "OCPI command-line tool"
+++

The `ocpi` binary puts the crate on a command line: check a partner's payloads, debug a handshake,
or settle an invoice dispute without writing code.

```console
cargo install ocpi-kit --features cli
```

## `validate` — is this file conformant?

```console
$ ocpi validate --as location location.json
$ ocpi validate --as cdr --version 2.2.1 cdr.json
$ cat location.json | ocpi validate --as location -
```

Reports every violation with a JSON Pointer, so the output pastes straight into a support ticket.
`--as` accepts `location`, `evse`, `connector`, `session`, `cdr`, `tariff`, `token`,
`credentials` and `version-details`, and for 2.3.0 also `invoice-reconciliation-record`,
`terminal` and `financial-advice-confirmation`; `--version` accepts `2.1.1`, `2.2.1` and `2.3.0`.

## `versions` — what does this peer speak?

```console
$ export OCPI_TOKEN=…
$ ocpi versions https://cpo.example.com/ocpi/versions
```

Fetches the peer's version list and the details of the newest version this build has in common
with it, or of `--version`, printing every endpoint, its role and its URL. Start here when a
handshake fails.

## `pull` — crawl a Sender list endpoint

```console
$ ocpi pull locations https://cpo.example.com/ocpi/versions
$ ocpi pull cdrs https://cpo.example.com/ocpi/versions --since 2024-03-01T00:00:00Z
$ ocpi pull payment-terminals https://ptp.example.com/ocpi/versions
```

Follows every `Link: rel="next"` header to the end and prints the objects, one JSON document per
line, so the output pipes into `jq`. `--since` filters by `date_from`, `--limit` sets the page size,
`--max` stops early, `--version` names the version your token is registered in, and
`--from NL/TNM` sets the party sent in the `OCPI-from-*` headers.

Modules: `locations`, `sessions`, `cdrs`, `tariffs`, `tokens`, `hub-client-info`,
`invoice-reconciliation`, `payment-terminals` and `financial-advice-confirmations`. The last two
are the two collections under the one `payments` endpoint a peer advertises.

## `price` — what should this session have cost?

```console
$ ocpi price cdr.json --tariff tariff.json --time-zone Europe/Berlin
```

Prices the CDR against the given Tariffs and prints the auditable breakdown, then every figure the
CDR claims: the two totals, the five per-dimension costs, and its own `total_energy`,
`total_time` and `total_parking_time` against what its Charging Periods actually add up to. The
invoice check, in one command. `--tariff` may be given several times. `--no-step-size` bills
measured quantities exactly, as OCPI 3.0 will.

**It exits non-zero when the CDR does not check out**, so this is a pipeline step rather than
something a person has to read. A note is enough on its own: a CDR whose Charging Periods span a
price change can total correctly by luck and still be malformed, and the breakdown says which
period and which dimension. See [Tariffs](@/docs/layers/tariffs.md).

## `reconcile` — does the invoice add up?

```console
$ ocpi pull cdrs https://cpo.example.com/ocpi/versions --since 2026-11-01T00:00:00Z > cdrs.ndjson
$ ocpi reconcile record.json --cdrs cdrs.ndjson --invoiced 1234.56 --tolerance 0.05
invoice INV-2026-11 (EUR)
  total excl. taxes  1020.30
  total incl. taxes  1234.56
conclusive
invoiced minus CDRs (incl. taxes): 0.00
```

Adds up the CDRs an Invoice Reconciliation Record names — credits with the sign they carry, each
CDR once — and compares the total with the invoiced amount. `--cdrs` takes a JSON array or the
one-per-line output of `pull`. `--tolerance` allows for an invoice's per-line rounding; `--json`
prints the result for a pipeline.

**It exits non-zero** when a named CDR is missing, one was supplied twice, the currencies differ,
or the invoice is off by more than the tolerance. See
[Reconciling an invoice](@/docs/concepts/invoice-reconciliation.md).

## `lint` — is this Tariff what its author meant?

```console
$ ocpi lint tariff.json
[unreachable_element] /elements/1/price_components/0: element 0 prices ENERGY and its
restrictions always match, so this Price Component can never apply. …

1 finding(s)
```

`validate` answers whether a Tariff conforms. This answers the question that costs money: an
element made unreachable by a fallback placed before it, a `step_size` that `PARKING_TIME` will
always absorb, a restriction window that excludes everything, a VAT rate on a tariff that says no
tax applies. Every finding decodes, validates and prices sessions — and bills something other than
what was written down. `--profile ocpi3` adds every `step_size` OCPI 3.0 no longer has.

`--json` for a pipeline. **Exits non-zero when there are findings**, so tariff publishing can be
gated on it. See [Tariffs](@/docs/layers/tariffs.md).

## `convert` — move an object between versions

```console
$ ocpi convert --as cdr --from 2.2.1 --to 2.3.0 cdr.json
```

Prints the converted object on stdout and everything that did not survive the crossing on stderr,
one `pointer<TAB>reason` per line, so a lossy conversion is visible in a pipeline rather than
silent.

## `conformance` — check a live peer, without changing it

```console
$ ocpi conformance https://cpo.example.com/ocpi/versions
```

Drives the peer through discovery, the transport rules, authentication and one page of every
Sender interface it offers, and prints a report naming the specification anchor behind each check.
Read-only, and non-zero on failure so it drops into CI as a partner-integration gate. `--version`
checks the version your token is registered in when that is not the newest one offered. See
[Conformance](@/docs/layers/conformance.md).

## `serve-mock` — a conformant peer to integrate against

```console
$ ocpi serve-mock                                   # a CPO on 127.0.0.1:8080, one of each object
$ ocpi serve-mock --role emsp --version 2.3.0 --version 2.2.1 --version 2.1.1
$ ocpi serve-mock --bind 0.0.0.0:8080 --base-url https://mock.internal/ocpi
```

The other side of an integration, on a socket: an endpoint that paginates, applies `date_from`,
refuses a write under the wrong party, answers `2004` for an unknown token and rejects a `PATCH`
with no `last_updated`. It runs [`testkit::MockPeer`](@/docs/layers/testkit.md), which the test
suite holds to this crate's own [conformance runner](@/docs/layers/conformance.md).

`--version` may be repeated: each version is served in its own wire format under `/{version}`,
from the same handlers, behind one `/versions` —
[one model, every version](@/docs/concepts/versions.md). The start-up lines print the token
registered in each.

It mounts Locations, Sessions, CDRs, Tariffs, Tokens and Invoice Reconciliation on both interfaces,
plus `credentials`. Commands, Charging Profiles and Payments need a charge point or terminal to
answer, so they are neither mounted nor advertised.

```console
$ ocpi serve-mock &
$ ocpi --insecure conformance http://127.0.0.1:8080/versions --token test-token-c
…
51 passed, 0 failed, 0 warnings, 9 skipped
```

## `schema` — JSON Schema for non-Rust partners

```console
$ ocpi schema location --version 2.3.0 > location.schema.json
```

## A note on `--insecure`

Every subcommand that fetches a URL refuses plain HTTP, loopback and private network addresses by
default. `Credentials.url`, `Endpoint.url` and every `response_url` come from a peer; a tool that
fetches them unconditionally is an SSRF proxy. `--insecure` lifts the restriction for local
testing. See [Security](@/docs/reference/security.md).
