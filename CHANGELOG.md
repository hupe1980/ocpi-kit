# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.0] — 2026-12-25

A partner's number cannot stop the process, and a request can be followed across a hub.

### Changed (breaking)

- **A number read from JSON or text is at most 10^14 in magnitude** (`Number::MAX`), so sums and products of
  a partner's numbers do not overflow. Anything beyond is a decode error. `Number::new` is not limited.
- `OcpiError::Decode::path` is an RFC 6901 pointer (`/evses/0/uid`, was `evses[0].uid`), empty when the
  message as a whole is the problem.
- `BridgeError::Decode` has a `pointer`.
- `PricingEngine` refuses a quantity or price above 10^9, a VAT above 10 000 % and a price limit above 10^12.
- `PricedSession::energy_before` and `duration_before` are gone.
- `Generator::mutate` draws other mutations for the same seed: numbers beyond the range are among them.
- An unknown path or a wrong method below a served version is answered in the OCPI envelope, with the
  request's ids. The HTTP status is still `404` or `405`.

### Fixed

- **A whole number beyond the decimal range panicked with `exact-json`**, for example a `PATCH` with
  `"kwh": 1000000000000000000000000000000`. The partner is answered `2001`, naming `/kwh`.
- **Large numbers that did decode could panic a sum** in the energy-mix check, in pricing and in the
  2.1.1 translation.
- A request without `X-Request-ID` or `X-Correlation-ID` got a different generated pair in the handler and in
  the answer.
- A refused body named no field when the partner was on another version than 2.3.0.

### Added

- **The server opens a `tracing` span per request**, and `Forwarder` one per relay that connects the incoming
  `X-Request-ID` to the outgoing one. The fields are in the
  [telemetry reference](https://hupe1980.github.io/ocpi-kit/docs/reference/telemetry/).
- `Number::MAX`, `BridgeError::pointer()`.

### Performance

- Pricing is linear in the number of Charging Periods: 1920 of them take 0.5 ms, was 16 ms.
- The client and the server decode a page of 200 Locations twice as fast.

## [0.12.2] — 2026-12-25

A `PATCH` crosses a hub, and a refused one says who has to act.

### Fixed

- **A hub refused every `PATCH` between a 2.2.1 and a 2.3.0 party**, EVSE status updates included: it
  read the patch as a whole object. It now crosses field by field.
- **A server answered `3000` to a patch its sender had got wrong**: a field the sender's version does
  not have, such as `end_date_time` in 2.1.1, or a malformed `total_cost`. Both are `2001` now, and
  the message names the right field. A correct field that cannot cross alone stays `3000`.
- A request refused at the version edge is answered with its `X-Request-ID` and `X-Correlation-ID`.

### Added

- `Selected::into_peer(&theirs, &ours)`: the `Peer` for a party that was registered with.
- `Selected::quirks`: among others, whether the partner only reads the token unencoded.
- `BridgeError::UnknownField`, returned by `ObjectKind::patch` where it returned `Refused` for a field
  the version does not have.

## [0.12.1] — 2026-12-25

Sessions reach OCPI 2.1.1 partners, with the real Location when you have it.

### Fixed

- **A Session pushed to a 2.1.1 partner was refused.** Its embedded EVSE had no connector, which
  2.1.1 requires; this crate's own 2.1.1 endpoint answered `2001`. The connector now carries the
  Session's `connector_id`, and every other value it needs is reported as assumed.
- **A CDR written for 2.1.1 failed validation.** The connector's unknown voltage and amperage were
  written as 0. They are now `convert::legacy::ASSUMED_RATING`, 1, and still reported.
- The loss account of a CDR now also names an assumed location type and an empty postal code.
- `testkit`: 2.1.1 Sessions and CDRs embed only the EVSE and connector used, as the edge writes them.

### Added

- `SessionsReceiver::put_session_at` and `CdrsClient::post_at` take the Location the object names.
  A 2.1.1 partner receives it, cut down to the EVSE and connector used; a CDR takes only the location type,
  voltage and amperage from it. Later versions receive the same body as before. A Location with
  another id is refused before anything is sent.
- `convert::legacy::Parties::at` does the same for a conversion you call yourself.

## [0.12.0] — 2026-12-25

OCPI 2.1.1 partners are served and called from the canonical model, one router serves every
version, and a card uid no longer reaches the client's telemetry.

### Migrating

```rust
// before
let app = OcpiRouter::new(VersionNumber::V2_3_0, base.join("2.3.0"), tokens).…build();
// after: the root, not the version base; `{root}/versions` is answered too
let app = OcpiRouter::new(root, tokens).versions([VersionNumber::V2_3_0, VersionNumber::V2_2_1]).…build();
```

- Two routers nested by hand become one `.versions([..])` call. Remove your own `/versions` route.
- `router.version_details()` takes the version and returns an `Option`.
- A token-store entry's `AuthenticatedPeer::version` is now enforced: set it to the version the
  partner registered.
- `ObjectKind::patch_crosses_unchanged` is gone; call `ObjectKind::patch`.
- A span filter that hid `ocpi_kit::client::http` to keep uids out of logs can go.

### Fixed

- **A card uid in client telemetry.** A Tokens URL ends in the uid. The `url.full` span field, the
  retry log line and the `UrlRefused`, `NotFound` and `MethodNotAllowed` errors now show a URL up
  to its module endpoint (`…/tokens/…`); a redirect target is shown by its origin.
- **Negotiation selected a version it could not register in.** With `v2_1_1` enabled,
  `select_best` picked 2.1.1 and `register` failed. Negotiation now selects only versions this
  build can translate.
- **A partner could call a version it did not register.** Its body was then read in the wrong
  shape. A functional request to another version's endpoints is refused with `2001`, naming both;
  versions, details and credentials stay reachable.
- **Version details listed modules the version does not have.** A 2.2.1 router with Invoice
  Reconciliation or Payments mounted advertised them; they are now served in 2.3.0 only.
- **The conformance runner held every peer to the 2.3.0 model.** Objects are now validated against
  the version being checked, and a 2.1.1 peer can be checked at all.

### Added

- **OCPI 2.1.1 at the edge** (`v2_1_1` feature). `OcpiRouter::serve_2_1_1_as(party_role)` serves
  it; `Registration` negotiates it and `Peer::acting_as` records the role you registered in.
  Flat credentials, objects without an owner, endpoints without a role, `auth_id`, a CDR with a
  whole Location, the callback as a `CommandResponse`, integer `reservation_id`, the unencoded
  token and the missing routing headers are translated. Values the crossing assumes are in the
  loss account with a reason starting `assumed`; what has no honest form is refused.
- `convert::legacy::Parties`, `ObjectKind::bridge_with` and `BridgeError::{PartiesRequired,
  Refused}` for crossing 2.1.1 yourself; `bridgeable_without_parties`.
- **One router for every version**: `OcpiRouter::new(root, tokens)`, `.versions([..])`, one
  `/versions`, each version under `/{version}`. `CallbackUrls::for_version`.
- `RequestContext::lossy`: what translating the request lost or assumed.
- **Merge patches cross field by field**: `ObjectKind::patch`. A Session's `total_cost` and the
  fields 2.1.1 names differently are translated instead of refused.
- `OcpiRequest::within` and `shown_url`.
- **Testkit:** `sample::v2_1_1`; `Generator` draws 2.1.1 objects; `Generator::hostile::<T>()` and
  `Generator::mutate` break one field of a valid document and return the `Mutation` and the strict
  `Verdict`; `MockPeer::router(&versions)` and `token_store_for`.
- `ocpi serve-mock --version` may be repeated, and accepts `2.1.1`.
- `ocpi versions`, `pull` and `conformance` take `--version`, and `Conformance::with_version`: the
  version the token is registered in, when that is not the newest one offered.

### Changed

- **Breaking:** `OcpiRouter::new` takes the root URL and no version; see *Migrating*.
- **Breaking:** `RequestContext` has a new public field, `lossy`.
- **Breaking:** the client refuses to send an OCPI 2.1.1 peer what that version does not have
  (`CANCEL_RESERVATION`, charging preferences) with `Unsupported`, before anything leaves.
- A hub still refuses 2.1.1: its objects name no owner and it has no routing headers.

## [0.11.0] — 2026-12-19

Every interface answers where the version details say it is, and a hub checks who a routed
message is from.

### Fixed

- **Commands Receiver unreachable.** It was advertised at `{base}/receiver/commands` and mounted at
  `{base}/commands`, so a partner following the version details got `404` for every command. It is
  now mounted where it is advertised. The Sender's result callback stays at
  `{base}/commands/{command}/{unique_id}`, where `CallbackUrls::command_result` points.
- On a router published as OCPI 2.2.1, a `CommandResult` posted to the callback for
  `START_SESSION` or `RESERVE_NOW` was translated as that command and refused with `2001`. Command
  bodies are translated on the Receiver interface only.
- `MockPeer` answered a pushed CDR with a `Location` missing the receiver prefix, which answered
  `404`.
- A receiver prefix written with slashes (`"/emsp/"`) was advertised correctly but not recognised
  by the 2.2.1 translation, and an empty one (`""`) split the router from its own checks. Both
  are normalised once, by `ServerConfig::receiver_prefix`.

### Changed

- **Breaking (wire):** the Commands Receiver moves under the receiver prefix. A partner that
  follows the version details needs nothing; delete any rewrite you put in front of the router to
  reach `{base}/commands/…`. With `one_router_per_role()` nothing moves.
- **Breaking:** `RequestContext` has a new public field, `endpoint`.
- `AuthState` is implemented for `OcpiState` and for any `Arc<T: AuthState>`, so `Auth` works with
  a hub's own `State<Arc<Hub>>`.
- Every route is mounted through the rule that builds its advertised URL, so a route outside its
  endpoint cannot be written. A test calls every advertised endpoint of every module under four
  router layouts.
- The `testkit` feature enables `convert`.

### Added

- `Forwardable::from_request`: a hub's incoming request, ready for `Forwarder`, in one call. It
  classifies module and interface with the router's own receiver-prefix rule and refuses what must
  not be relayed: an `OCPI-from` the authenticated platform did not register (`2001`), a missing
  `OCPI-from`, a configuration module, and token A (`401`).
- `OcpiReply::from_envelope`: answer with the envelope the receiving party returned.
- `RequestContext::endpoint`: the advertised URL of the interface a request arrived at. Build a
  `Location` or a paging base from it.
- `OcpiRouter::version_details()`: what the router will advertise, before it is built.
- `ServerConfig::receiver_prefix()`: the prefix as it appears in a path.
- `testkit::sample::v2_2_1`: every sample in the 2.2.1 shape, derived from the canonical one with
  nothing lost; `sample::start_session` and `sample::command_result`.
- `testkit::Generator`: a seeded, deterministic, dependency-free source of valid Locations,
  Sessions, CDRs, Tariffs and Tokens in 2.3.0 and 2.2.1 (`Generator::new(seed).next::<T>()`).
- `lint` reports `price_limit_tax_against_base`: a `min_price` or `max_price` whose `after_taxes`
  taxes a zero amount or runs against the sign of `before_taxes`. A binding limit is billed as
  published, so the breakdown repeats it.

## [0.10.0] — 2026-12-16

OCPI 2.3.0 edition 2: Payments is core, Invoice Reconciliation works end to end, and every wire
object is fuzzed.

### Fixed

- `reconcile` negated Credit CDRs, whose amounts are already negative, so a credit inflated the
  total. Amounts are now added as written.
- `reconcile` counted a CDR supplied twice twice, and was quadratic. It counts it once, reports it
  in `duplicate_cdrs`, and is linear; so is the record's duplicate check in `Validate`.
- `Validate` reports a Credit CDR with a positive `total_cost`.
- Tariffs receiver `DELETE` answered `405` to this crate's own client.
- Locations receiver: EVSE and Connector `PATCH`, and Connector `PUT`, answered `405`.
- A receiver `PUT` whose body named another owner or id than its path was accepted. It is now a
  `2001`; a difference in case alone is the same object.
- Dependencies: `serde_json` ≥ 1.0.157 (RUSTSEC-2026-0649, -0650, -0659) in the crate, `xtask` and
  the fuzz workspace; `serde` ≥ 1.0.230 (1.0.229 is yanked); the fuzz lock is updated (five
  `rustls` advisories) and checked by `cargo deny` in CI.

### Changed

- **Breaking:** the `payments` feature is removed; Payments and `Tariff.preauthorize_amount` are
  in `v2_3_0`.
- **Breaking:** `Reconciliation` is `#[non_exhaustive]`, gains `duplicate_cdrs`, and
  `is_conclusive` requires no duplicates.
- **Breaking:** a receiver `PUT` whose body disagrees with its path is a `2001`.
- OCPI 2.3.0 is pinned to tag `2.3.0-ed2`. Payments corrections the payments branch made after
  edition 2 was cut are recorded as errata fixed upstream.
- `MockPeer` serves Invoice Reconciliation; its Sender lists only records the peer issued.
- The conformance runner also pulls Hub Client Info, Invoice Reconciliation and both Payments
  collections.

### Added

- Invoice Reconciliation server traits and routes, and client `invoice_reconciliation()` /
  `invoice_reconciliation_receiver()`.
- `ocpi reconcile record.json --cdrs cdrs.ndjson --invoiced … --tolerance …`; exits non-zero when
  the check is incomplete or off. `ocpi pull invoice-reconciliation`; `validate` and `schema` for
  the record, Terminal and Financial Advice Confirmation.
- `Reconciliation` implements `Serialize` and `Display`; `difference_from_incl_taxes`.
- Client `LocationsReceiver::put_connector`; `InMemoryStore::page_where`;
  `testkit::sample::invoice_reconciliation_record`.
- `xtask fuzz-targets [--check]`: the `wire` fuzz target decodes all 114 wire objects (was 22) from
  a list generated from the source; CI fails when it is stale.
- Guide: [Reconciling an invoice](https://hupe1980.github.io/ocpi-kit/docs/concepts/invoice-reconciliation/).

### Migrating from 0.9.0

- Remove `payments` from your features.
- Re-run reconciliations that involved a Credit CDR.
- Match `Reconciliation` with `..`.
- A push now failing with `2001`: the object's `country_code`, `party_id` and id must match the URL.

## [0.9.0] — 2026-12-06

A refused identifier says which rule it broke and where, and parsed identifiers load from
configuration. From a downstream comparison of three crates at the roaming layer.

### Fixed

- An EVSE ID refusal quoted the eMAID's separator rule ("every section boundary or nowhere"),
  which does not hold for EVSE IDs: `DE*AB7E1` is valid.
- An EVSE ID with no outlet was refused for two different reasons: `NL*TNM*E*` as a separator
  error, `NL*TNM*E` as a length error.

### Changed

- **Breaking:** `InvalidIdFormat::Separators` is replaced by `Separator { position }` (a separator
  where none may stand, for both identifiers: `N*LTNM*E1` → position 1) and `SeparatorLayout`
  (an eMAID with separators at some boundaries only, or two kinds).

### Added

- `InvalidIdFormat::EmptyOutlet`: an EVSE ID whose outlet id has no letter or digit.
- `EvseIdParts` and `ContractIdParts` implement `Serialize` (the compact form) and `Deserialize`
  (through `parse`), so a whitelist file loads into a `HashSet<ContractIdParts>`. A malformed
  entry fails the load with its reason, never echoing the id.

## [0.8.0] — 2026-12-06

eMAIDs and EVSE IDs parse strictly, so one contract is one whitelist key. From downstream bug
reports.

### Fixed

- One contract had two keys: `DE8AACA2B3C4D5` and `DE8AACA2B3C4D5L` normalised differently. The
  check character is now computed when absent and always part of the key.
- A wrong check character was accepted. It is now verified (ISO 15118-1 / eMI3) and refused with
  the expected one: `DE-8AA-CA2B3C4D5-X` → `CheckCharacter { expected: 'L', found: 'X' }`.
- Separators were stripped wherever they stood, so `some-internal-id` parsed as an eMAID and
  `N*LTNM*E1` as an EVSE ID. An eMAID now takes them at every section boundary or none; an EVSE
  ID follows ISO 15118-2 (`*` optional after country and operator, and within the outlet id).
- `EvseIdParts` compared case-sensitively.
- The documentation's example eMAID, `DE-8AA-CA2B3C4D5-N`, had an invalid check character.
- The CLI docs named `--from` as `ocpi pull`'s time filter; it is `--since`.

### Changed

- **Breaking:** `ContractIdParts::parse`, `EvseIdParts::parse` and `ContractIdParts::normalise`
  return `Result<_, InvalidIdFormat>` instead of `Option`. Migrate with `.ok()`, or match the
  reason.
- **Breaking:** the fields of both types are private; read them with `country_code()`,
  `provider_id()`, `instance()`, `check_character()`, `spot_operator()`, `power_outlet_id()`.
  `party()` is infallible. `check_digit` is gone: the check character is always known.
- **Breaking:** a parsed eMAID compares and hashes by contract, not by spelling, and renders with
  its check character (`DE8AACA2B3C4D5L`). Re-key whitelists stored with 0.7 keys.
- Both types implement `FromStr` and `Display` (the compact form) and `Ord`.

### Added

- `InvalidIdFormat`, the reason an id is not eMI3/IDACS.
- An `ids` fuzz target.

## [0.7.0] — 2026-12-04

Asynchronous results get typed calls, and a coordinate is checked where it is built. Both from
downstream requests.

### Added

- **`CommandsClient::post_result`** and **`ChargingProfilesClient::{post_active_profile_result,
  post_profile_result, post_clear_profile_result}`**: a CPO posting the Charge Point's answer to the
  peer's `response_url`. Through the URL policy and egress guard, never retried; `Ok(())` on an
  OCPI success. `post_result` refuses an OCPI 2.1.1 peer, which has no `CommandResult`.
- `CommandResult::new`, `ChargingProfileResult::new`, `ClearProfileResult::new`.
- **`GeoLocation::from_decimal`** and `AdditionalGeoLocation::{new, from_decimal}`: decimals
  written in the specification's format, padded to five decimals and rounded to seven (six where
  seven would exceed the field's length).

### Changed

- **Breaking:** `GeoLocation::new` refuses a coordinate that does not match the specification's
  pattern (`"52.52"`), with an `InvalidString` naming it. Parsing is unchanged.
- New spec erratum: the coordinate patterns allow one character more than the fields' lengths.

## [0.6.0] — 2026-12-04

Every party keeps its role, and a server can say "not now". Both from downstream requests.

### Added

- **`PartyRole`** (`v2_3_0::credentials`): a party in one role, what the credentials handshake
  declares. `Credentials::party_roles`, `CredentialsRole::party_role`.
- **`holds(&party, role)`** on `client::Peer`, `server::AuthenticatedPeer` and
  `hub::ConnectedPlatform`, so a handler serving a module to one role — the Tokens Sender answers a
  CPO — asks `context.requester_holds(Role::Cpo)` instead of keeping its own copy.
  `AuthenticatedPeer::from_credentials` builds a token-store entry from a received `Credentials`.
- **`OcpiError::TooManyRequests { retry_after }`**: HTTP `429` with `Retry-After` (whole seconds,
  rounded up) and the OCPI envelope (`2000`). The client maps a `429` to it, reading `Retry-After`
  as seconds or an HTTP date (`transport::parse_retry_after`); it is transient and answered. A hub
  relays it unchanged.

### Security

- **A redirect to a deeply nested `blob:` URL could crash the client** (RUSTSEC-2026-0592 in `url`):
  the egress guard computed the target's origin, which recursed once per `blob:` prefix. Redirects
  to anything but `http`/`https` are now refused before an origin is computed, and `url` is
  required at 2.5.9 or later. `pin-project-lite` moved off a yanked release.

### Fixed

- A peer speaking for one party in two roles (`CPO NL/TNM` + `EMSP NL/TNM`) now has a
  `default_party`; requests to it went out without `OCPI-to-*` headers.
- A hub queried such a party twice in a GET All, and could broadcast to it twice.
- A `GET` retry after a `429` waits at least `Retry-After`, and is not retried when that exceeds
  `RetryPolicy::max_delay`; the hint used to be discarded.

### Changed — breaking

- `Peer::parties()` returns each party once, as an iterator; `Peer::roles()` has the roles.
  `PeerBuilder::party(p)` → `PeerBuilder::role(p, role)`.
- `PeerState::Registered { parties }` → `{ roles: Vec<PartyRole> }`.
- `AuthenticatedPeer { parties }` → `{ roles: Vec<PartyRole> }`; `parties()` lists them.
- `ConnectedPlatform` loses `parties` (its `peer` holds the roles) and `role_of` (use `holds`);
  `RoutingTable::client_info()` returns `(PartyRole, ConnectionStatus)`.
- `testkit::registered_peer` / `bootstrap_peer` take `Vec<PartyRole>`.
- A peer's `429` is `TooManyRequests`, no longer `Status { code: 429 }`.

## [0.5.0] — 2026-11-20

An SSRF hole in the client's redirect handling, numbers that stopped decoding when another crate
enabled `serde_json/arbitrary_precision`, and the payments branch re-pinned to its corrected text.

### Security

- **The URL policy now holds on every redirect hop and on every connection.** The client used
  to check a peer's URL once and then let `reqwest` follow up to ten redirects anywhere — one
  `302` to `http://169.254.169.254/` from any registered peer reached the cloud metadata service.
  Redirects are now followed by the client itself: `GET` only, within the requested origin (or an
  `http` → `https` upgrade of it), each target re-checked, at most five. A write is never
  redirected. A resolver in the connection path refuses every address the policy does not
  permit, so a host name with a private record, or one that rebinds between a check and the
  connection, is refused too. Every refusal is `OcpiError::UrlRefused` naming the target
  (without its query) and the rule.
- **"Private network" follows the IANA special-purpose registries.** `0.0.0.0/8`, `192.0.0.0/24`,
  `198.18.0.0/15`, multicast, reserved space, IPv6 documentation, discard-only and SRv6 ranges,
  local-use NAT64, 6to4 and Teredo were missing. `UrlPolicy::permits_address` exposes the rule.
- Dependencies updated past RUSTSEC-2026-0346/0347 (rustls), -0382 (rustls-webpki), -0383
  (webpki-root-certs) and -0386 (tokio).

### Fixed

- **Numbers decode under `serde_json/arbitrary_precision`.** With that feature enabled anywhere in
  a build — Cargo unifies features — every fractional OCPI number failed with *"invalid type:
  map, expected a JSON number"*, stopping CDR, tariff and session intake. `Number` now reads
  serde_json's exact form, and only when that mode is really on. Decoding normalises (`5.00` is
  `5`) in both modes; exponent literals are exact; a literal with more than 28 significant digits
  rounds instead of failing, and an out-of-range one is refused without panicking.
- `cargo test --features tariffs` compiles: the CDR-verifier tests no longer need `testkit`.

### Added

- **Feature `exact-json`:** the JSON boundary itself becomes exact — every number read from its
  literal and written as one, 28 significant digits, no float in either direction.
  `Number::exact_json_active()` reports the mode in effect, and `Imprecise` is reported only when
  rounding really happens.
- `ClientConfig::http_builder()` returns the guarded `reqwest::ClientBuilder` for a proxy, custom
  TLS or a shared pool; `client::GuardedResolver`, `client::MAX_REDIRECTS`.
- **`LintProfile::Ocpi3Ready`** and `lint_with`: `step_size_not_ocpi3_ready` reports every
  `step_size` above 1, quoting the specification's advice for OCPI 3.0 readiness. `ocpi lint
  --profile ocpi3` on the command line. `lint()` is unchanged.
- `Validate for Terminal` reports a `terminal_id` of `activate`, which the payments branch now
  reserves for the activation action.

### Changed

- **Payments re-pinned** to `2.3.0/release/payments` @ `5a961c25`. The two collections are now
  normatively `{payments_endpoint_url}/terminals` and `…/financial-advice-confirmations` — what
  the builders already produced; the tolerance for a peer advertising a sub-path stays. Two
  Financial Advice Confirmation examples now decode.
- **Breaking.** A client passed to `OcpiClient::from_http` that follows redirects itself now has
  every redirected response refused; build it from `ClientConfig::http_builder()`.
- `bon` and `thiserror` are enabled only by the features that use them, and the unused `rand`
  dependency of `testkit` is gone.

### Testing

- CI runs the suite with the exact JSON boundary (`--all-features`) and the float one
  (`--features full`).
- Both halves of the specification's Complex Tariff example are tests. The Saturday breakdown's
  € 12.28 is an arithmetic error in the specification; the test asserts the rule-derived
  € 12.375 / € 13.975.
- **Contributor tooling.** `xtask errata` holds every erratum to a recorded state (open, fixed
  upstream, adopted); `--upstream` checks each pinned branch's head and every `watch` branch in
  `spec-sources.toml`, and the weekly spec watch fails on a fix it does not record yet.
  `spec-sources.toml` values are refused before reaching `git` unless they are plain ref names.
- **Contributor tooling.** `spec-sync --fetch` and the censuses read the pinned specification
  checkout from `$OCPI_REFERENCE/src/` when that variable is set, else from a git-ignored
  directory of the checkout. The crate is unchanged.

## [0.4.0] — 2026-09-15

Four defects in the pricing engine's money path, one in the hub's error mapping, and one breaking
simplification of the client API. Every fix has a regression test naming what it used to publish.

### Fixed

- **Money.** A `min_price` lifting a session that metered nothing reported €5.00 *including* 21%
  VAT — a total asserting no tax was due. The rate now comes from the Tariff where its components
  agree on one, and `ClampedTaxNotDerivable` says so where they do not.
- **Money.** A `max_price.after_taxes` below the pre-tax total was discarded, publishing a total
  above the tariff's own maximum. The bound now governs both totals (`ContradictoryPriceLimit`).
- **Money.** A credit — a refund, or energy fed back — lost its tax: every `incl < excl` was read
  as a negative VAT percentage. Tax now follows the sign of its base, so −€2.50 net at 21% is
  −€3.03 gross.
- **Money.** Price limits were applied while the totals were still being assembled, so a later step
  could carry a total back across a bound already checked. They are now applied once, to the
  finished totals; the malformed-tax check moved to the price components, where it belongs.
- **Hub.** A downstream party answering with a non-OCPI HTTP status was reported as
  `4003 CONNECTION_PROBLEM` — "could not reach them" — when it had answered and judged the
  document. It is now a `3000` naming the status.

### Added

- `OcpiError::Status { code, body }` for a peer that answered outside the five statuses OCPI uses.
  This was `OcpiError::Transport`, documented as *"never reached the OCPI layer"* — two opposite
  facts in one variant, told apart by parsing an `HTTP 422:` prefix out of a string. They decide
  whether a queued document is still owed. `was_answered()` asks the question; `is_transient()` is
  now true only for a `5xx` or a `429`.
- `CostBreakdown::has_note(code)`, `Number::is_positive()`.
- `AuthMethod` documents that it is a decision input — it decides which party is invoiced — and
  that a consumer should branch on `is_known()` before matching. It stays lenient: closing it would
  cost the whole page one unrecognised value arrived on.

### Changed

- **Breaking.** The fourteen `Peer::locations(…)`, `Peer::tokens(…)` … accessors become one
  `OcpiClient::peer(&peer, from)` returning a `PeerSession`:

  ```diff
  - let location = peer.locations(client.transport(), me).location("LOC1").await?;
  + let location = client.peer(&peer, me).locations().location("LOC1").await?;
  ```

- **Breaking.** The submodules of `types` and `transport` are private. Every item was already
  re-exported, so each type now has one path (`types::Number`, not also `types::number::Number`)
  instead of two for semver to protect.

### Testing

- The pricing properties are rewritten around the degenerate outputs they must reject. `any_price()`
  may now be negative; the property asserting the totals were never negative is gone, because that
  is not true of this domain and asserting it hid the credit bug. Three replace it: tax follows the
  sign of its base, the totals never fall outside the tariff's limits, and charged tax is never
  silently dropped. The second found a further defect within a hundred cases. All pass at 100,000.

## [0.3.0] — 2026-09-04

An audit release. Every entry below is something the crate got wrong, or something it did not
check, found by re-reading the specification against the code rather than by a bug report.

### Fixed

- **Breaking, and money.** The pricing engine now reads `Tariff.tax_included`. A Tariff whose
  prices already contain the tax was priced as if they did not, and the VAT was then added on top
  a second time — an overcharge of exactly the tax rate on every session under a tax-inclusive
  tariff, which is the ordinary shape in Canada and the United States. `CostBreakdown` carries a
  `tax_basis`, `PricedSegment` carries the `tax` charged on it, and a tariff whose prices include
  tax but name no rate raises a `TaxIncludedWithoutRate` note rather than pretending the gross
  amount is a net one. The specification's own `tariff_19`/`tariff_20` examples are tests.
- **Money.** A quantity that is a repeating decimal is no longer rounded up into an extra
  `step_size` block. 35 minutes is 0.58333…33 h, and `0.58333…33 × 3600` is `2099.999…`, which a
  bare ceiling billed as 36 minutes.
- **Security.** Every identifier this crate puts in a URL path is percent-encoded
  (`Url::join_segment`). OCPI ids are `CiString(36)` with no character restriction and they arrive
  from peers, so a `token_uid` of `../credentials` addressed a different endpoint and one
  containing `?` started a query string. Query parameter values are encoded too
  (`Url::with_param`).
- **Panics.** `DateTime::local_parts` is fallible: shifting a timestamp near the end of the
  representable range by a Location's UTC offset overflowed and panicked, reachable from any CDR
  a peer sends. The pricing engine refuses values it cannot multiply
  (`PricingError::OutOfRange`) rather than panicking inside `rust_decimal`, and `Number` gained
  `checked_add`/`sub`/`mul`/`div`.
- **Panics.** The in-memory token store, the hub's routing table and the testkit stores no longer
  panic on a poisoned lock. One request panicking used to turn a server into one that answered
  every subsequent request with a panic.
- **Breaking.** A router that publishes a non-canonical version refuses at start-up to mount both
  interfaces of any module without a `receiver_path_prefix`. The version-bridging middleware sees
  a path rather than a route, so it could not tell the two apart and translated some bodies with
  the wrong object's rules.
- **Breaking.** Reserved time is priced only by a Tariff Element that carries a `reservation`
  restriction. An unrestricted fallback element used to price it at the charging rate, which
  contradicted the treatment of every *other* non-reservation element and could overcharge a
  driver for time the CPO never published a price for.
- Five fields that never reached the validator now do: `Evse.status` (all three versions), the
  2.1.1 `Session.total_cost`, `Cdr.booking_id`, `ChargingProfile.charging_rate_unit` and
  `TariffRestrictions.booking`. Each was a rule this crate promised and did not keep.
- A `Tariff` downgraded to OCPI 2.2.1 no longer reports a loss it did not suffer. A `PriceLimit`
  and a 2.2.1 `Price` say the same two things, so `min_price`/`max_price` cross with nothing to
  report; the old code recorded a loss whenever `after_taxes` was *absent*, which is the case with
  least to lose. A hub appends its loss report to the `status_message` a partner reads, and a loss
  report that fires on the ordinary case teaches its reader to ignore loss reports.
- `Discovered::best_common_version` prefers a version the typed client can actually use — one
  that bridges to the canonical model — over a merely modelled one, and `select_best` says so
  when only the latter is available. A peer offering nothing but OCPI 2.1.1 used to register
  cleanly and then fail every typed call.

### Added

- **The specification is pinned, and CI reads it.** `spec-sources.toml` names each of the five
  OCPI releases, its branch and its commit; `spec-sources.lock` records a SHA-256 for each of the
  479 files the censuses read. `cargo run -p xtask -- spec-sync` fetches exactly those commits,
  verifies the checkout file by file, re-records the lock, or reports how far upstream has moved
  past the pin. CI now runs the three censuses **for real** on every push — they used to be
  skipped whenever no spec checkout was present, which on a runner was always — and a weekly job
  fails when a pinned branch moves.
- **`cargo run -p xtask -- errata`** re-derives all 19 recorded specification defects from the
  pinned sources: each is a predicate over the text, and one that upstream *fixes* fails the build
  instead of leaving a false claim in the published documentation.
- **Fuzzing.** Six libFuzzer targets under `fuzz/` — `wire`, `envelope`, `patch`, `bridge`,
  `pricing`, `headers` — seeded from the specification's own 279 examples by
  `cargo run -p xtask -- fuzz-corpus`, which also pairs a CDR with a Tariff and a Location with a
  patch for the two targets that read two documents from one input. `pricing` asserts the
  breakdown's own tax invariant on every input that decodes. A nightly workflow runs each target.
- **One test per specification boundary.** `min_kwh` inclusive, `max_kwh` exclusive,
  `min_duration` inclusive, `max_duration` exclusive, `min_power`/`min_current` inclusive,
  `max_power`/`max_current` exclusive, and a price limit that leaves a total sitting exactly on it
  alone. `cargo mutants` found that nothing distinguished any of them from its opposite.
- **`cargo run -p xtask -- validate-coverage`** compares every wire object's fields with the ones
  its `Validate` impl actually checks — 728 fields across 114 objects, type-driven rather than a
  list of names. Its first run found five fields that never reached the validator, `Evse.status`
  among them: the most-watched field in OCPI, and a value a peer sends.
- **`cargo run -p xtask -- endpoints`** compares the URLs this crate builds with the endpoint
  structures the specification writes — the pattern must still be in the chapter character for
  character, and expanding it must give what the builder produces. Sixteen structures; no census
  compared URLs before, and a URL is where an integration breaks.
- **`tariffs::lint`** — the Tariff mistakes that are legal, decode cleanly, validate cleanly and
  still bill the wrong amount: an element made unreachable by an unrestricted one before it, a
  `step_size` that `PARKING_TIME` will always absorb, a restriction window that excludes
  everything, a VAT rate on a tariff that says no tax applies. Fifteen codes, each with an RFC
  6901 pointer. `ocpi lint tariff.json` runs it and exits non-zero, so publishing a tariff can be
  gated on it. It finds one in the specification's own `tariff_13` example.
- **`tariffs::verify_cdr`** — a CDR against what its own Charging Periods and its own Tariff
  produce: the two totals, the per-dimension costs, and the CDR against itself — `total_energy`
  and `total_parking_time` against what its periods add up to, `total_time` against its own two
  timestamps. That second group needs no tariff and admits no interpretation, and it is the check
  that finds a malformed CDR whose total happens to come out right. Where OCPI's own attribution
  is underivable — a `FLAT` fee beside parking or reserved time belongs to one of three fields
  that each claim it — the comparison is skipped rather than reported. `ocpi price` prints all of
  it.
- **`OcpiError::Timeout`**, so a hub answers `4002 Timeout on forwarded request` because
  `reqwest` said it was a timeout rather than because the error message contained the word.
- **A hub fans out concurrently.** A Broadcast Push or a GET All to fifty platforms no longer
  takes the sum of fifty timeouts; `Forwarder::with_concurrency` bounds it, default 16.
- **Two conformance checks**: that every advertised endpoint URL is one a partner may actually
  call (a version-details document generated behind a reverse proxy publishes `http://10.0.0.5:…`
  to the whole network), and that a `Link: rel="next"` stays on the same host.
- **A mechanical no-silent-drop test**: every leaf of every 2.3.0 fixture that a downgrade does
  not carry to 2.2.1 must be named in the loss report. A new field modelled without a matching
  `lossy.record` fails on its first run.
- The pricing property tests generate all three readings of `tax_included`, so the breakdown's
  invariants are proven under each.

### Changed

- **Breaking.** The enums a peer *fills in* are now decoded leniently and reported rather than
  refused: `Status`, `SessionStatus`, `AuthMethod`, `ConnectionStatus`, `TariffType`,
  `WhitelistType`, `PowerType`, `ConnectorFormat`, `EvsePosition`, `ParkingDirection` and
  `EnergySourceCategory` gain a `Custom(String)` variant, keep the wire value verbatim, and are
  reported by `Validate` — the same treatment the enums OCPI 2.3.0 *opened* already had. One EVSE
  reporting a status or a power type this version does not define no longer costs a CPO its whole
  Locations page. The enums a value of which drives a decision — the pricing engine's inputs,
  `DayOfWeek`, `InterfaceRole`, `Role` and the command, charging-profile, booking and payment
  outcome types — stay closed, and stay `Copy`.
- **Breaking, and structural.** OCPI 2.3.0 is published as a **core release plus two branches**,
  and in July 2026 upstream moved the Payments module — and `Tariff.preauthorize_amount` with it —
  out of core onto the `payments` branch, while moving Invoice Reconciliation *into* core. In
  place, on released branches, with no version bump. This crate's features now mirror that: there
  is a `payments` feature (like `bookings`), the `invoice-reconciliation` feature is **gone**
  because the module is core, and `Tariff.preauthorize_amount` is behind `payments`. The Payments
  examples move to their own fixture corpus, and the field census records the field as
  branch-only — it was declared the other way round until the pin caught up.
- **Breaking.** `PricedSegment` gains `tax` and `tax_basis`; `AppliedComponent` gains
  `reservation`; `CostBreakdown` gains `tax_basis`. The audit artefact says what was charged
  rather than leaving it to be recomputed from a percentage that no longer determines it.
- **Breaking.** `Url::join` is documented as taking an already-encoded path — it is what a hub
  forwards with — and `Url::join_segment` is the one to use for anything that came out of a JSON
  document.
- `OcpiJson` decodes a request body once instead of twice. The two passes existed to tell a
  syntax error from a data error, which `serde_json::Error::classify` answers directly.

## [0.2.0] — 2026-08-30

### Added

**Reading a CDR.** `Cdr::period_spans()` closes the charging-period boundaries a CDR leaves
implicit — a period carries only its `start_date_time`, and the last one ends at the CDR's
`end_date_time`. Each `PeriodSpan` answers `volume(dimension)` and `duration_seconds()`.
`Cdr::delivery_latency_seconds()` measures how late a CDR arrived, returning `None` for the
`1970-01-01` placeholder timestamps the specification permits so they cannot poison an average.
`SignedData::value_for()`, `start_value()` and `end_value()` look a signed reading up by nature,
case-insensitively.

**`ContractIdParts`** parses and normalises eMI3/IDACS eMAIDs, whose separators are optional and
all-or-nothing: `DE-8AA-CA2B3C4D5-N` and `DE8AACA2B3C4D5N` are one contract, and comparing the
strings says otherwise.

**`DateTime::local_parts(offset_seconds)`** returns `LocalParts { date, time, iso_weekday }` in the
crate's own types, for the time-of-day rules OCPI writes in a Location's local time.

**`cargo xtask field-shapes`** checks 1,385 field cardinalities and string lengths against the
specification's property tables across all five modelled releases. The two existing censuses read a
property table's name and value columns; nothing read `Card.` or the length.

### Changed

- **Breaking.** `tariffs::TimeZone::to_local` returns `LocalParts` instead of
  `time::OffsetDateTime`.
- **Breaking.** `DateTime::as_offset_date_time`, `DateTime::from_utc` and `LocalDate::from_date` are
  crate-private, and `LocalDate::to_date` is removed. `time` no longer appears anywhere in the
  public API, so the backend can be replaced without that being a breaking change.

### Fixed

- **Breaking.** `SignedData.url` is `Option<OcpiString<512>>`, not `Option<Url>`. The specification
  types this field `string(512)` — it is the only URL-shaped field in OCPI that is not the `URL`
  type, which is `string(255)`. Modelled as a `Url`, a conformant 300-character link was reported
  `TooLong` by `validate()`, and since `ClientConfig::validate_outgoing` is on by default, a client
  could not send the CDR carrying it. Found by `xtask field-shapes`.
- A rustdoc `doc(cfg)` attribute on a macro invocation, which generated no documentation and failed
  the docs CI job under `--cfg docsrs`.

## [0.1.0] — 2026-08-30

The first functional release. `0.0.1` reserved the crate name and contained nothing.

### Added

**Wire models** — OCPI 2.3.0 (59 objects, all modules), 2.2.1 (53) and 2.1.1 (33), plus the 2.3.0
`bookings` and `payments` release branches, behind one feature each. 2.3.0 is the canonical model
and the others are defined as deltas from it. Money is `Number`, a `rust_decimal` under the hood; there is no
`f64` in any wire type. `CiString` compares and hashes case-insensitively, as OCPI defines it. Unknown fields are
preserved in `Extensions` rather than dropped, and every object round-trips byte-exactly.

**Parse permissively, validate explicitly** — decoding never fails on a length or a cross-field
rule; `Validate` reports them with an RFC 6901 pointer to the offending field.

**`transport`** — envelope and status codes, `Authorization: Token` credentials handling,
pagination, the `OCPI-to-`/`OCPI-from-` routing headers, endpoint URL builders, and RFC 7396 merge
patch.

**`client`** — async client over `reqwest`, the registration handshake, paginated crawls as a
`Stream`, and a typed client per module. Callers get canonical 2.3.0 objects whatever version the
peer runs.

**`server`** — `axum` router driven by one trait per module and interface, publishing 2.2.1 and
2.3.0 from a single set of handlers.

**`hub`** — routing table, broadcast push, open routing requests, GET-All merge, and version
bridging between parties.

**`convert`** — typed `Upgrade`/`Downgrade` with loss accounting, plus the JSON-level bridge keyed
by endpoint that the client, server and hub use to talk to a peer on another version.

**`tariffs`** — auditable pricing engine over CDRs and Sessions. `PricingPolicy` carries the
rounding and precision choices the specification deliberately leaves open; `CostBreakdown` records
what was applied, and `PricingNote` carries a machine-readable code rather than a sentence. The
specification's own ten worked tariff examples are tests.

**Conformance runner** — drives a live peer through the specification's rules, read-only, so it can
be run against production.

**`testkit`** — validated sample objects, in-memory stores with spec-accurate pagination, and
`MockPeer`: a complete conformant OCPI party to point a partner's client at.

**`schema`** — `JsonSchema` for every wire type. **`cli`** — the `ocpi` tool: `validate`, `versions`,
`pull`, `price`, `convert`, `conformance`, `serve-mock`, `schema`.

**Spec traceability** — `cargo xtask` censuses the specification and fails on drift:
`spec-coverage` for field names, `enum-coverage` for enumeration values, `no-floats` for the money
rule, `dead-config` for configuration that is assigned but never read, and `sync-fixtures` to
extract the specification's own examples into the round-trip suite.

## [0.0.1] — 2026-08-30

Name reservation. No functionality.

[Unreleased]: https://github.com/hupe1980/ocpi-kit/compare/v0.13.0...HEAD
[0.13.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.12.2...v0.13.0
[0.12.2]: https://github.com/hupe1980/ocpi-kit/compare/v0.12.1...v0.12.2
[0.12.1]: https://github.com/hupe1980/ocpi-kit/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hupe1980/ocpi-kit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hupe1980/ocpi-kit/releases/tag/v0.1.0
