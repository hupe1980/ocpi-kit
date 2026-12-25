+++
title = "Server"
weight = 30
description = "The ocpi-kit OCPI server: one axum router for every OCPI version you serve, one trait per module and interface, discovery generated from what is mounted."

[extra]
seo_title = "OCPI server in Rust with axum"
+++

An OCPI server: one trait per module and interface, mounted onto an `axum::Router`.

```rust
let app = OcpiRouter::new(root_url, tokens)   // e.g. https://cpo.example.com/ocpi
    .credentials(credentials_handler)
    .locations_sender(locations)
    .cdrs_receiver(cdrs)
    .build();

axum::serve(listener, app).await?;
```

You implement the traits; the router does the protocol. It answers `{root}/versions`,
`{root}/2.3.0` (the version details) and every mounted interface below that.

There is a trait — usually two, one per interface — for every module the crate models a protocol
for: Credentials, Locations, Sessions, CDRs, Tariffs, Tokens, Commands, Charging Profiles,
Payments, Hub Client Info and Invoice Reconciliation. `/versions` and the version-details
endpoint are generated, not implemented.

## What the router takes care of

* **The status code rules.** Only the HTTP-layer errors get an HTTP error status; everything that
  reached the OCPI layer is a `200 OK` with a four-digit code in the body. A handler returns
  `OcpiError` and the mapping happens once, correctly. A rate limit is `OcpiError::TooManyRequests`:
  `429`, `Retry-After` rounded up to whole seconds, and the usual envelope with `2000`.
* **Authentication and the `CREDENTIALS_TOKEN_A` scope.** A bootstrap token used on any module
  other than `credentials` and `versions` gets a 401, as the specification requires.
* **Ownership of client-owned objects.** A platform writing under a `country_code`/`party_id` that
  is not one of its own roles gets a 404 — *"this way blocking client access to objects that do not
  belong to them"* — and your handler is never called.
* **Who holds which role.** `context.peer` carries the roles from the handshake, so a module served
  to one role asks `context.requester_holds(Role::Cpo)` — the `OCPI-from-*` party, checked against
  the registration. Build the token-store entry with
  `AuthenticatedPeer::from_credentials`. Roles come from the registration, never from a header.
* **`X-Request-ID` and `X-Correlation-ID`.** Echoed on every response, generated once when the peer
  forgot them. Each request is a [span](@/docs/reference/telemetry.md) with its ids, platform, parties and
  outcome.
* **Refusals a partner can act on.** A body that does not decode is `2001` and names the field as a JSON
  Pointer (`/evses/0/uid`), the same one whichever version the partner speaks. An unknown path or a wrong
  method is a `404` or `405` with an OCPI envelope.
* **Version details.** `/versions` and the version-details endpoint are generated from exactly what
  was mounted, so discovery cannot disagree with reality.
* **The PATCH rule.** A patch without `last_updated` never reaches a handler.
* **Every version you serve, and only the one a partner registered.** See below.
* **The callback URLs the specification leaves open.** See further below.

## Serving older versions from the same handlers

Every trait in `server` speaks [`v2_3_0`](@/docs/concepts/versions.md). Name the versions your
partners are on and the router serves each under its own path, upgrading request bodies and
downgrading response `data` at the edge:

```rust
let cpo = PartyRole::new(PartyRef::new("NL", "TNM")?, Role::Cpo);

let app = OcpiRouter::new(root_url, tokens)
    .versions([VersionNumber::V2_3_0, VersionNumber::V2_2_1])
    .serve_2_1_1_as(cpo)                  // needs the `v2_1_1` feature
    .credentials(credentials_handler)
    .locations_sender(locations)          // mounted once, served in all three
    .tokens_receiver(tokens_handler)
    .build();
```

```text
{root}/versions          2.3.0, 2.2.1 and 2.1.1, each with its URL
{root}/2.2.1             the 2.2.1 version details
{root}/2.2.1/locations   2.2.1 objects from your 2.3.0 handler
```

* **A partner calls the version it registered.** A functional request to another version's
  endpoints is answered `2001`, naming both versions, before any handler runs. Versions, version
  details and credentials stay reachable, so a partner changes version with a credentials `PUT`.
  The registered version is `AuthenticatedPeer::version`, which your token store returns.
* **2.1.1 needs to know who you are.** Its objects name no owner and its endpoints no role, so
  `serve_2_1_1_as` takes the party and role (CPO or eMSP) this router speaks as. A 2.1.1 partner is
  shown one endpoint per module, for the interface that role implies, and may send its token
  without Base64.
* **Your handler learns what the translation cost.** `context.lossy` lists what the request lost
  on the way in and every value that had to be assumed; it is empty for a 2.3.0 partner. Every
  account, request or response, is logged too: a warning for 2.2.1, `debug` for 2.1.1.
* **A merge patch crosses field by field**, or is refused naming the field and who has to act; see
  [Merge patches](@/docs/concepts/versions.md#merge-patches).

The canonical version pays for none of this: its requests are not buffered or rewritten. `build()`
panics on a version this build cannot write, and on 2.1.1 without `serve_2_1_1_as`.

## Asynchronous results, and the URL that has to carry the distinction

Commands and Charging Profiles answer twice: the method returns the Receiver's own immediate
verdict, and — if that was `ACCEPTED` — the Charge Point's eventual answer arrives later as a POST
to a `response_url` the Sender chose. The specification is explicit that the shape of that URL is
yours:

> *No structure defined. This is open to the eMSP to define, the URL is provided to the Receiver by
> the Sender.*

For Commands that is merely open. For Charging Profiles it is **load-bearing**, because the three
result bodies are not distinguishable from one another: `ChargingProfileResult` and
`ClearProfileResult` are both `{"result": …}` and nothing else. An endpoint that sniffed the body
could not tell a rejected `PUT` from a rejected `DELETE`.

So `charging_profiles_sender` mounts one path per result kind, and `CallbackUrls` builds the
matching URLs:

```rust
let callbacks = CallbackUrls::for_version(&root_url, &VersionNumber::V2_3_0);

// Reaches ChargingProfilesSender::clear_profile_result with unique_id = "req-3".
let response_url = callbacks.clear_profile_result("req-3");

// Reaches CommandsSender::command_result — the shape the spec's own example uses,
// `.../commands/RESERVE_NOW/1234`.
let response_url = callbacks.command_result("RESERVE_NOW", &request_id);
```

Nothing forces you to use these; a Sender that publishes its own URLs and routes them itself is
perfectly conformant. What the pair buys you is that the mount and the URL cannot drift apart —
and a result posted into a 404 is a bug you find minutes later, from a Charge Point, in
production.

On the CPO side, post the result with the typed client calls. The `response_url` is the peer's,
so it goes through the client's URL policy and egress guard; a private address is refused before
anything is connected to, and a result post is never retried:

```rust
let emsp = client.peer(&peer, my_party);
emsp.commands().post_result(&response_url, &CommandResult::new(CommandResultType::Accepted)).await?;
emsp.charging_profiles().post_clear_profile_result(&response_url, &ClearProfileResult::new(ChargingProfileResultType::Accepted)).await?;
```

Generate the unique id unguessably. See [Security](@/docs/reference/security.md).

## What it deliberately leaves to you

Persistence, and the two credentials 405 rules — only your implementation knows whether a peer is
already registered. `PeerState` has the predicates.

## Sender and Receiver on one router

The Locations **Sender** interface addresses objects by id:

```text
GET /locations/{location_id}/{evse_uid}/{connector_id}
```

and the **Receiver** interface addresses client-owned objects by party:

```text
PUT /locations/{country_code}/{party_id}/{location_id}
```

Both are three path segments. A platform that is both CPO and eMSP and mounts both interfaces of
the same module on one router has an ambiguous route, and no amount of ordering fixes it. Locations
is the clearest case; Charging Profiles (`{session_id}` on both sides) and Payments
(`terminals/{terminal_id}` on both sides) have the same problem.

`ServerConfig::receiver_path_prefix` picks between the two ways out:

* `Some("receiver")` — the default. One router, one `/versions`, and the Receiver interfaces
  published one segment deeper. The generated version details say so, which is the whole point of
  generating them.
* `None` — the conventional split: one `OcpiRouter` per role, each nested under its own base URL.
  Set it with `ServerConfig::default().one_router_per_role()`; `with_receiver_path_prefix`,
  `with_max_page_limit` and `with_quirks` are there too.

Mounting both interfaces of one of those modules on a prefix-less router is a configuration error,
and it panics at start-up with an explanation — in either mount order — rather than producing a
router that misroutes in production.

### Mounted where advertised, by construction

A route and the URL the version details give for it come from one rule: an interface lives at
`{base}/{module}`, or at `{base}/{prefix}/{module}` when it is a Receiver and a prefix is set.
Every route is written relative to that, so none can sit somewhere a partner was not told about.
The Commands Receiver, for instance, is `POST {base}/receiver/commands/{command}` by default, while
the result callback your eMSP hands out stays at `{base}/commands/{command}/{unique_id}` — the
Sender interface, which is where `CallbackUrls::command_result` points.

To see what partners will see, ask the router before you build it:

```rust
let router = peer.mount(OcpiRouter::new(root, tokens));
let details = router.version_details(&VersionNumber::V2_3_0).expect("served");
for endpoint in &details.endpoints {
    println!("{} {} {}", endpoint.identifier, endpoint.role, endpoint.url);
}
let app = router.build();
```

A prefix is normalised once: `"receiver"`, `"/receiver/"` and `"receiver/"` publish the same URLs,
and `""` publishes none. `ServerConfig::receiver_prefix()` gives it as it appears in a path.

### URLs a handler hands back

A handler sometimes answers with a URL: the `Location` of a CDR it was pushed, the base of a
paging `Link`. Build it from `RequestContext::endpoint`, the advertised URL of the interface the
request arrived at, rather than from configuration:

```rust
async fn post_cdr(&self, cdr: Cdr, context: RequestContext) -> Handled<Url> {
    let location = context.endpoint.join_segment(cdr.id.as_str());
    self.store.insert(cdr);
    Ok(location)
}
```

It is right under any prefix, any base URL and any version the router is published as.

## Extractors

The request-side vocabulary is available as axum extractors if you want to write handlers by hand:
`Auth` (the authenticated peer), `Ids` (request and correlation), `Routing` (the `OCPI-to-*`
headers), `Page` (the pagination query), `Owner` (the `country_code`/`party_id` path pair),
`OcpiJson` (a validated body) and `OcpiPatch` (a merge patch with its `last_updated` rule already
enforced).
`Auth` works with your own state too: implement `AuthState` (a token store and the `Quirks`) and
use `State<Arc<YourState>>`, as the [hub ingress](@/docs/layers/hub.md) does.

Note that `OcpiPatch` is for `PATCH` specifically. Payments' `POST .../terminals/activate` carries
a partial object too — *"the terminal_id is optional in the activation request"* — but nothing is
being merged into anything there, so the rule that a patch must carry `last_updated` does not
apply, and the router decodes it separately. The handler receives a `Patch<Terminal>` because that
is this crate's type for "an object with fields left out"; read it with `as_value`, do not call
`apply`.

## Testing your server

The [testkit](@/docs/layers/testkit.md) gives you validated sample objects, in-memory stores with
spec-accurate pagination, and `MockPeer` to point your client at.

Drive your server with the `ocpi-kit` client over a real socket: a unit test on one side cannot
notice that a route and the URL built for it disagree.
