+++
title = "ocpi-kit — OCPI for Rust"
description = "A Rust library for OCPI (Open Charge Point Interface) 2.3.0 edition 2, 2.2.1 and 2.1.1: exact wire models, async client, axum server, roaming hub, invoice reconciliation and an auditable tariff engine."
template = "index.html"

[extra]
faq = [
  { q = "Is there an OCPI library for Rust?", a = "Yes. `ocpi-kit` models OCPI 2.3.0 edition 2 (Payments and Invoice Reconciliation included, plus the Bookings branch), 2.2.1 and 2.1.1, and adds the transport envelope, an async client, an `axum` server, roaming-hub routing and a tariff engine behind cargo features. Install it with `cargo add ocpi-kit`." },
  { q = "Which OCPI versions does ocpi-kit support?", a = "It models 2.3.0, 2.2.1 and 2.1.1. The client, server and hub are written against 2.3.0 and translate to a 2.2.1 peer at the wire, reporting anything that could not cross. OCPI 3.0 is unreleased and not modelled; `ocpi lint --profile ocpi3` reports every tariff `step_size` OCPI 3.0 drops." },
  { q = "Why does ocpi-kit not use floats for prices?", a = "A binary float cannot represent `0.10` exactly, and OCPI prices are money. Every OCPI `number` is an exact decimal, and CI fails on any float in the wire models or the pricing engine." },
  { q = "How do I match an eMAID contract ID in a whitelist?", a = "Parse it: `\"DE-8AA-CA2B3C4D5-L\".parse::<ContractIdParts>()`. Every spelling of one contract (separators, case, with or without the check character) is one equal value, a wrong check character is refused, and a whitelist file deserialises straight into a `HashSet<ContractIdParts>`." },
  { q = "How do I validate an EVSE ID?", a = "Parse it: `\"NL*TNM*E1234\".parse::<EvseIdParts>()` follows ISO 15118-2. A refusal names the rule and the position, e.g. `Separator { position: 1 }` for `N*LTNM*E1`, `EmptyOutlet` for `NL*TNM*E*`." },
  { q = "Does ocpi-kit support OCPI Payments and Invoice Reconciliation?", a = "Yes, both, with no extra feature: they are part of OCPI 2.3.0 edition 2. Each has a typed client, server traits and conformance checks. `ocpi reconcile` adds up the CDRs an Invoice Reconciliation Record names, credits included, and compares them with the invoice." },
  { q = "How do I build an OCPI roaming hub in Rust?", a = "Enable the `hub` feature. `Forwardable::from_request` turns an authenticated request into what `Forwarder` relays and refuses an `OCPI-from` the platform did not register, configuration modules and token A. `Forwarder` relays, broadcasts, open-routes and merges GET All, and translates between OCPI 2.2.1 and 2.3.0 in flight." },
  { q = "How do I test an OCPI integration without a partner?", a = "Enable `testkit`. `MockPeer` is a complete, conformant OCPI party (`ocpi serve-mock` runs it), `testkit::sample` has valid objects in 2.3.0 and 2.2.1, and `Generator::new(seed)` produces as many different valid Locations, Sessions, CDRs, Tariffs and Tokens as a test needs, deterministically." },
  { q = "How do I calculate what a charging session cost?", a = "The `tariffs` feature prices a CDR or Session against its Tariff and returns a `CostBreakdown`: which quantity was billed per dimension, what `step_size` did, and which element priced it, in exact decimals." },
]
+++
