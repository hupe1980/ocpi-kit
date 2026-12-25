+++
title = "Versions and conversion"
weight = 50
description = "How ocpi-kit serves and calls OCPI 2.3.0, 2.2.1 and 2.1.1 partners from one canonical Rust model, and reports what each translation lost or assumed."

[extra]
seo_title = "Convert between OCPI 2.1.1, 2.2.1 and 2.3.0 in Rust"
faq = [
  { q = "What is the difference between OCPI 2.2.1 and 2.3.0?", a = "The biggest one is money: 2.3.0 replaces `Price` `{excl_vat, incl_vat}` with `{before_taxes, taxes[]}` and makes `Tariff.tax_included` required. It also replaces the HUB role with `hub_party_id`, adds richer parking data and, in edition 2, Payments and Invoice Reconciliation." },
  { q = "What is the difference between OCPI 2.1.1 and 2.2.1?", a = "2.1.1 objects carry no `country_code` and `party_id`, its credentials name one party and no role, and it has no message routing, so no hubs. Costs are bare numbers excluding VAT, and Sessions and CDRs embed a whole Location instead of naming it." },
  { q = "Why is a PATCH refused between two OCPI versions?", a = "A merge patch crosses field by field. `2001` means the patch writes a field its own version does not have, or a malformed value: correct it. `3000`, or `4000` from a hub, means the field is right and cannot be translated alone: `PUT` the whole object." },
  { q = "Which Location does an OCPI 2.1.1 Session contain?", a = "The one the session took place at, with only the EVSE and connector used. `put_session_at(&owner, &session, &location)` builds that from your Location; `put_session` writes reported placeholders." },
]
+++

## Three wire models, one canonical one

OCPI 2.3.0 is this crate's canonical model. 2.2.1 and 2.1.1 are defined as **deltas** from it: they
re-export the types that are wire-identical and redefine only the ones that genuinely differ.

`v2_2_1` redefines exactly the objects whose shape changed — `Price`, `Role`, `Location`, `Evse`,
`Connector`, `Tariff`, `Cdr`, `Session`, `Token`, `Credentials` and a handful more — and nothing
else, so the whole difference between two OCPI versions is one module to read.

2.1.1 is a bigger delta and is modelled separately where it has to be: `Session` uses
`start_datetime`/`end_datetime`, a `Cdr` embeds a whole `Location` and carries `auth_id`,
`Credentials` is flat, and `CommandResponse` doubles as the async result with a `TIMEOUT` value.

## Everything above `transport` speaks 2.3.0

`client`, `server`, `hub` and `tariffs` use the `v2_3_0` model and nothing else. Your handlers take
`v2_3_0::locations::Location`; your pulls hand you `v2_3_0::tariffs::Tariff`.

That is only defensible if those layers can reach a peer that is *not* on 2.3.0 — and most are not.
So they translate at the edge, for a 2.2.1 partner and a 2.1.1 one alike:

```rust
// The peer registered as OCPI 2.2.1. Nothing below says so.
let mut tariffs = client.peer(&peer, me).tariffs().list(PageQuery::new())?;
while let Some(tariff) = tariffs.next().await? {
    assert_eq!(tariff.tax_included, TaxIncluded::No);   // a v2_3_0 Tariff
}
```

This is not optional: OCPI 2.3.0 made `Tariff.tax_included` **required** and a 2.2.1
Tariff does not have it, so a library that models both versions and translates neither cannot decode
a Tariff from most of the market. The handshake is bridged for the same reason — a 2.2.1 hub's
`Credentials` carries a `HUB` role the 2.3.0 `Role` enum does not have.

The plain `ModuleClient::get`/`put`/`post`/`list` are the escape hatch: they decode exactly the type
you name, and translate nothing.

## Converting between versions

The `convert` feature gives you `Upgrade` and `Downgrade`, with **loss accounting**:

```rust
use ocpi_kit::convert::Upgrade;

let converted = cdr_2_2_1.upgrade();          // Converted<v2_3_0::cdrs::Cdr>
let cdr = converted.value;
for loss in &converted.lossy {
    eprintln!("{}: {}", loss.pointer, loss.reason);
}
```

A conversion never silently drops anything. When a 2.3.0 field has no 2.2.1 equivalent, the
downgrade records a `Loss` with the JSON Pointer of what was dropped and why. Round-tripping an
object through the other version and back and comparing it is a test in this repository, run
against all of the specification's 2.2.1 examples.

### The interesting cases

* **`Price`.** 2.2.1 is `{excl_vat, incl_vat}`; 2.3.0 is `{before_taxes, taxes[]}` with per-line
  tax names and percentages. Upgrading synthesises a single tax line named `VAT`; downgrading
  collapses the lines and records the names it lost — which matters in Canada, where a receipt has
  to itemise GST and QST separately.
* **The HUB role.** 2.2.1 has `Role::Hub`; 2.3.0 replaced it with a `hub_party_id` on the
  credentials. Both directions are handled, and the mapping is documented on the impl.
* **`Tariff.tax_included`.** Upgrading picks `NO`, because a 2.2.1 `PriceComponent.price` is *"Price
  per unit (excl. VAT)"* by definition. Downgrading a Tariff that says `YES` is a **loss**, not a
  reinterpretation: the same numbers would mean a different amount of money.
* **Enum values added later.** A 2.3.0 `ConnectorType::Mcs` downgrades to a 2.2.1
  `ConnectorType::Custom("MCS")` — the same string on the wire, nothing lost — and upgrades straight
  back. See [Open enums](@/docs/concepts/enums.md).

## The JSON-level bridge

`Upgrade`/`Downgrade` work on typed objects. A hub, a client talking to an older peer and a server
answering one face the problem one step earlier: they hold **bytes** and know the endpoint those
bytes came from, not the Rust type they will become. `convert::wire::ObjectKind` closes that gap:

```rust
use ocpi_kit::convert::wire::{ObjectKind, Payload};

// Which object does `{locations}/{location_id}/{evse_uid}` carry? An EVSE.
let kind = ObjectKind::for_endpoint(
    &ModuleId::Locations, InterfaceRole::Sender, "LOC1/3256", Payload::Response,
);

// Translate it — one object or a whole page — keeping the loss report.
let converted = kind.unwrap().bridge(&VersionNumber::V2_2_1, &VersionNumber::V2_3_0, value)?;
```

Only the objects whose wire format actually changed are variants. `for_endpoint` returns `None` for
everything else, and the caller forwards those bytes untouched — so a hub pays for a translation
only where there is one.

### Merge patches

A merge patch is not an object, so it cannot be decoded, converted and re-encoded. It crosses field
by field instead, with `ObjectKind::patch(&from, &to, patch)`:

* a field both versions write the same way crosses unchanged — an EVSE status update above all;
* a field that translates on its own is translated: a Session's `total_cost`, and the fields 2.1.1
  names differently (`auth_id`, `start_datetime`, a connector's `voltage`);
* any other field the versions disagree about refuses the whole patch, and the message names it.

Who has to act decides the answer, at the server edge and at a hub alike:

| The patch | Answer | Way out |
|---|---|---|
| writes a field the sender's version does not have, such as `end_date_time` in 2.1.1 | `2001`, naming the right field where there is one | correct the patch |
| carries a malformed value | `2001` | correct the patch |
| is right, and the field cannot cross alone, such as a 2.1.1 Location's `type` | `3000`; from a hub `4000` | `PUT` the whole object |

A field neither version knows is a vendor extension and crosses unchanged.

## OCPI 2.1.1

2.1.1 leaves out things the later versions rely on, so its crossing needs to know the connection:
**who is the CPO and who is the eMSP**. With that, each gap has one answer.

| 2.1.1 has | Crossing to the canonical model |
|---|---|
| no `country_code`/`party_id` on objects | the owner is the connection's CPO (Locations, Sessions, CDRs, Tariffs) or eMSP (Tokens) |
| flat `Credentials`, one party, no roles | one role: the one this party does not hold |
| endpoints without a role | one endpoint per module, for the interface the partner's role implies |
| `auth_id` | `contract_id`; in a Session or CDR, a `cdr_token` whose uid is the `auth_id` |
| a CDR with `stop_date_time`, a whole `Location`, bare costs | `end_date_time`, a `cdr_location`, costs excluding VAT |
| no `CommandResult` | the asynchronous answer is a second `CommandResponse` |
| integer `reservation_id` | a string; one that is not an integer is refused on the way back |
| a token that is not Base64, no routing headers | sent and accepted as 2.1.1 writes them |

What the crossing has to **assume** is in the loss account, with a reason that starts with
`assumed`: a time zone of `UTC` for a Location that names none, a command timeout of 30 seconds, a
token uid taken from the `auth_id`, a connector for a Session that only has its id. What has no honest form in the other version is **refused**,
naming the field. A value 2.1.1 does not define — a newer connector standard — is kept and
reported.

```rust
use ocpi_kit::convert::legacy::Parties;
use ocpi_kit::convert::wire::ObjectKind;

// We are the eMSP; the partner on 2.1.1 is the CPO that owns this Location.
let parties = Parties::emsp(me).with_peer(their_party);
let converted = ObjectKind::Location
    .bridge_with(&VersionNumber::V2_1_1, &VersionNumber::V2_3_0, value, Some(&parties))?;
```

You rarely call that yourself. The [server](@/docs/layers/server.md) and the
[client](@/docs/layers/client.md) do, and hand the account to your handler as `context.lossy`.

### Sessions and CDRs embed a Location

From 2.2 a Session names its Location by id. In 2.1.1 it carries *"the location where this session
took place, including only the relevant EVSE and connector"*, and so does a CDR. Pass the Location
when you push, and a 2.1.1 partner receives the real one:

```rust
emsp.sessions_receiver().put_session_at(&me, &session, &location).await?;
emsp.cdrs().post_at(&cdr, &location).await?;
```

* Only the EVSE and connector used are sent, and never the token list of an unpublished Location.
* A CDR keeps everything it records. The Location adds the type, voltage and amperage it does not.
* A partner on 2.2.1 or 2.3.0 receives the same body as from `put_session` and `post`.
* A Location with another id is refused before anything is sent, whatever version the partner speaks.

Without the Location the object is still valid 2.1.1, with placeholders the account reports. A
Session gets an empty address, coordinates 0,0 and a Type 2 socket of 1 V and 1 A; a CDR gets
location type `UNKNOWN`, 1 V and 1 A. The same goes for Sessions and CDRs a 2.1.1 partner pulls from
your server. Calling the conversion yourself? `Parties::cpo(me).with_peer(their_party).at(&location)`.

## What this build can and cannot cross

`convert::wire::bridgeable(&from, &to)` is the single answer, and every layer asks it rather than
guessing. Version negotiation only ever selects a version it says yes to.

| Crossing | Supported |
|---|---|
| any version → itself | yes, as a no-op |
| 2.2.1 ↔ 2.3.0 | yes, both directions |
| 2.1.1 ↔ 2.2.1 or 2.3.0 | yes, with the `v2_1_1` feature and the connection's parties |
| anything involving 2.0/2.1/2.2/3.0 | **no** |

A hub does not carry 2.1.1: it forwards between parties whose roles one connection does not fix,
and 2.1.1 has no routing headers to forward by.

## Version numbers this build does not model

`VersionNumber` is an open enum. A peer advertising `3.0` parses as `VersionNumber::Custom("3.0")`
rather than failing, so version discovery against a future or unknown peer always completes and you
can decide what to do about it.

`VersionNumber::is_supported()` says whether *this build* has a wire model for a version — a
different question from `bridgeable`, which asks whether it can carry a document *between* two.
`cmp_by_release()` orders them by release rather than by string, so `2.1.1 < 2.2 < 2.2.1 < 2.3.0`
comes out right.

## Bridging in a hub

A hub does not call any of this by hand: `Forwarder` translates in both directions and reports what
it cost. `hub::bridge(&sender_version, &receiver_version)` exposes the same classification —
`Passthrough`, `Upgrade`, `Downgrade` or `Unsupported` — for a hub that wants to translate something
itself. See [Hub](@/docs/layers/hub.md).
