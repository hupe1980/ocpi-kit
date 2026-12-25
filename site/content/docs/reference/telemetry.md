+++
title = "Telemetry"
weight = 45
description = "The tracing spans of ocpi-kit's OCPI client, server and hub: their fields, how to follow one request across a hub from the logs, and what is never recorded."

[extra]
seo_title = "OCPI request tracing with X-Request-ID and X-Correlation-ID"
faq = [
  { q = "How do I follow an OCPI request through a hub?", a = "Search for its `X-Correlation-ID`, which every hop keeps. To tell the legs of a broadcast apart, use the `ocpi.relay` span: it carries the incoming `X-Request-ID`, and the outgoing request with its new one is its child span." },
  { q = "What is the difference between X-Request-ID and X-Correlation-ID?", a = "`X-Request-ID` is unique to one HTTP request, so a hub sends a new one with each request it forwards. `X-Correlation-ID` is unique to one exchange, so every hop keeps it." },
  { q = "How do I export ocpi-kit's spans to OpenTelemetry?", a = "Install `tracing-opentelemetry` in your application, like for any other Rust service. `ocpi-kit` emits `tracing` spans and does not choose an exporter." },
]
+++

The client, the server and the hub emit [`tracing`](https://docs.rs/tracing) spans at `INFO`, one per
request. Your application installs the subscriber; without one they cost a branch.

| Span | Opened by | Around |
|---|---|---|
| `ocpi.request`, `otel.kind = "client"` | the client | one attempt to send a request |
| `ocpi.request`, `otel.kind = "server"` | `OcpiRouter` | one request, `/versions` included |
| `ocpi.relay` | `Forwarder` | one party a request is relayed to, translation included |

## Fields

| Field | Value | Client | Server | Relay |
|---|---|---|---|---|
| `ocpi.request_id` | `X-Request-ID` | ✓ | ✓ | the incoming one |
| `ocpi.correlation_id` | `X-Correlation-ID` | ✓ | ✓ | ✓ |
| `ocpi.module` | `locations`, `cdrs`, … | ✓ | ✓ | ✓ |
| `ocpi.interface` | `SENDER` or `RECEIVER` | | ✓ | ✓ |
| `ocpi.version` | the version the caller speaks | | ✓ | ✓ |
| `ocpi.peer` | `AuthenticatedPeer::peer_id` | | ✓ | |
| `ocpi.from`, `ocpi.to` | the routing headers, as `NL/TNM` | ✓ | ✓ | requester and receiver |
| `ocpi.status_code` | the code in the envelope | ✓ | ✓ | ✓ |
| `http.request.method` | | ✓ | ✓ | ✓ |
| `http.response.status_code` | | ✓ | ✓ | |
| `url.full` | up to the module endpoint | ✓ | | |

A field that is not known is absent: an unknown token has no `ocpi.peer`, a request without routing
headers no `ocpi.from`. `ocpi.peer` is who the token belongs to; `ocpi.from` is who the headers claim.

A request that arrives without ids gets a pair once. The span, your handler's `RequestContext::ids` and
the answer carry the same two.

## One hub hop

An eMSP asks a CPO for a Location through your hub. Three spans, in two companies' logs:

```text
hub  ocpi.relay                  request_id=7c1e…  correlation_id=a90b…  from=DE/MSP  to=NL/CPO  status_code=1000
hub  └─ ocpi.request  (client)   request_id=52f8…  correlation_id=a90b…  url.full=https://cpo.example.com/ocpi/2.3.0/locations/…
cpo     ocpi.request  (server)   request_id=52f8…  correlation_id=a90b…  peer=your-hub
```

`7c1e…` is what the eMSP quotes in a support ticket and `52f8…` is what the CPO finds. The relay span
and its child connect the two. A broadcast opens one relay span per party.

## What is never recorded

* **Card uids.** A Tokens URL ends in one, so no span has a path below the module endpoint.
* **Credentials tokens.** `CredentialsToken` redacts itself, and no span has an `Authorization` header.
* **Unknown path segments.** A first segment that names no module is the caller's text, and is left out.
* **Bodies.** A translation that loses something is logged with the field's pointer and the reason.

Metrics, sampling, exporters and W3C `traceparent` propagation are your application's. The spans have what
a request counter or a latency histogram per module and partner needs.
