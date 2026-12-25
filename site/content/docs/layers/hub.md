+++
title = "Hub"
weight = 40
description = "Build an OCPI roaming hub in Rust: authenticated ingress, OCPI-from checks, direct relay, broadcast push, open routing, GET All and 2.2.1 ↔ 2.3.0 version bridging."

[extra]
seo_title = "Build an OCPI roaming hub in Rust"
+++

The `hub` feature is the part of an OCPI roaming hub that sits between CPOs and eMSPs. It checks
who a message is from, routes it, fans it out, and translates between OCPI versions.

## Ingress: from HTTP request to relay

A hub handler authenticates the caller, turns the request into a `Forwardable` and relays it:

```rust
async fn ingress(
    State(hub): State<Arc<Hub>>,           // Hub implements AuthState
    Auth(peer): Auth,
    parts: http::request::Parts,
    body: Bytes,
) -> Result<Response, OcpiErrorResponse> {
    let request = Forwardable::from_request(&parts, &body, &peer, VersionNumber::V2_3_0, &hub.config)?;
    let refuse = |e: OcpiError| OcpiErrorResponse::new(e).with_ids(request.ids.clone());
    let forwarder = Forwarder::new(hub.client.transport(), &hub.table, hub.party.clone());
    let (RoutingScenario::Direct, Some(to)) = (request.scenario(forwarder.hub()).map_err(refuse)?, &request.routing.to)
    else {
        return Err(refuse(OcpiError::NotRoutable("direct requests only".into()))); // or broadcast, open_route, get_all
    };
    let envelope = forwarder.relay(&request, to, request.routing.clone()).await.outcome.map_err(refuse)?;
    Ok(OcpiReply::from_envelope(envelope)
        .with_ids(request.ids.clone())
        .with_routing(request.routing.response_from(to.clone()))
        .into_response())
}

let app = Router::new()
    .nest("/ocpi/2.3.0", Router::new().route("/{*rest}", any(ingress)))
    .with_state(hub);
```

`Forwardable::from_request` reads the module, interface and path with the same receiver-prefix
rule the router mounts and advertises with: `{base}/receiver/locations/…` is the Locations Receiver
and `{base}/locations/…` the Sender. It refuses, before anything is sent onward:

| Request | Answer |
|---|---|
| `OCPI-from-*` names a party the token's platform did not register | `2001` |
| no `OCPI-from-*` headers | `2001` |
| `credentials`, `versions`, `hubclientinfo` (never routed) | `2001` |
| `CREDENTIALS_TOKEN_A` on a functional module | HTTP `401` |
| a `ServerConfig` without a receiver prefix | `2001` |

Downstream platforms trust the hub's routing headers, so a hub that relays an unchecked
`OCPI-from` vouches for a sender it never verified. A hub peering with another hub, which sends
for parties it does not hold, builds `Forwardable` by hand.

## The four routing scenarios

`Forwardable::scenario()` reads the scenario from the headers and the method:

| `OCPI-to-*` names | Method and interface | Scenario |
|---|---|---|
| another party | any | **Direct**: `relay` |
| the hub | `GET` on a **Sender** interface | **GetAllViaHub**: `get_all` merges every party's objects |
| the hub | a write on a **Receiver** interface | **BroadcastPush**: `broadcast` to the opposite roles |
| nobody | any | **OpenRoutingRequest**: `open_route` decides from the body |
| the hub | anything else | refused, `2001` |

The last row is ambiguous in the specification. A `GET` on a Receiver is not a broadcast (*"GET
SHALL NOT be used in combination with Broadcast Push"*) and a write on a Sender is neither, so
`scenario()` refuses and advises omitting `OCPI-to-` to make it an Open Routing Request.

## Rules the hub keeps

* **A new `X-Request-ID`, the same `X-Correlation-ID`** on every forwarded request, and a
  [span](@/docs/reference/telemetry.md#one-hub-hop) that connects the old id to the new one.
* **`last_updated` is never touched.** *"When OCPI Objects are sent via Hubs, the `last_updated`
  fields SHALL NOT be updated by the Hub."*
* **`GET` is never broadcast.**
* **Configuration modules are never routed.**
* **Vendor data survives.** Unknown fields and enum values are kept, so an extension the hub has
  never seen is forwarded intact.
* **The routing headers are the specification's five tables**, encoded in `RoutingScenario`. The
  tests assert on the headers the downstream servers *received*.

## Fan-out

Broadcast Push and GET All run **concurrently and bounded**: `Forwarder::with_concurrency`
(default 16). Results come back in the order the parties were given. A timeout is `4002`, a refused
connection `4003`, an unknown receiver `4001`.

`aggregate` turns a fan-out into the one status code the sender sees, with an `AggregatePolicy`:
first failure wins (default), any success, or always succeed. A broadcast that reached nobody is
`4003` under every policy.

## The pieces

| Type | Does |
|---|---|
| `RoutingTable` | connected platforms, their roles and OCPI versions |
| `Forwardable` | one request as the hub relays it |
| `Forwarder` | `relay`, `broadcast`, `open_route`, `get_all` |
| `OpenRouter`, `BodyOwnerRouter` | the destination of an Open Routing Request, from the object's owner |
| `aggregate`, `AggregatePolicy` | one status code for a fan-out |
| `bridge` | what a crossing between two versions needs |

## Version bridging

A 2.2.1 CPO and a 2.3.0 eMSP talk through the hub without either knowing. `Forwarder::relay`
translates the request into the receiver's version, the response back, and appends the losses to
`status_message`:

```rust
let relayed = forwarder.relay(&request, &to, routing).await;
let response = relayed.outcome?;
// response.status_message:
//   "version bridged with 1 loss(es): /help_phone: OCPI 2.2.1 has no Location.help_phone"
```

A `PATCH` crosses [field by field](@/docs/concepts/versions.md#merge-patches), so an EVSE status
update gets through; one that cannot is answered `2001` or `4000` and is not relayed.

Same version, no body, or an object whose wire format did not change: the bytes pass through
untouched. Only the remaining case decodes and re-encodes.

A crossing the hub cannot make (anything involving 2.1.1, or an unknown version) is **refused** with
`2001` by default. 2.1.1 objects name no owner and 2.1.1 has no routing headers, so a hub cannot
tell whose a relayed object is; a 2.1.1 partner is served directly by the
[server](@/docs/layers/server.md) and called by the [client](@/docs/layers/client.md). For a
deliberate pipe:

```rust
let forwarder = Forwarder::new(transport, &table, hub)
    .on_unbridgeable(Unbridgeable::RelayVerbatim)
    .report_losses(false);   // for a peer that parses status_message
```

See [Versions and conversion](@/docs/concepts/versions.md) for what each crossing costs.

## GET All: the onward leg

The specification's GET All table covers only requester ↔ hub. On the hub → platform leg this
crate uses the direct-request headers (receiving party, requesting party), so the answering party
sees who asked and can authorise accordingly.
