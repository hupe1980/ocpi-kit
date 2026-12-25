+++
title = "Reconciling an invoice"
weight = 65
description = "OCPI 2.3.0 Invoice Reconciliation in Rust: exchange records, add up their CDRs with credits and duplicates handled, and compare with an EN 16931 invoice."

[extra]
seo_title = "OCPI invoice reconciliation in Rust"
faq = [
  { q = "What is an OCPI Invoice Reconciliation Record?", a = "A 2.3.0 object in which the party issuing an invoice lists the CDRs that invoice covers, so the recipient can add them up and compare. The invoice itself is sent outside OCPI." },
  { q = "How are Credit CDRs counted when reconciling an invoice?", a = "As written. A Credit CDR already carries negative amounts in `total_cost`, so it reduces the total by itself. A credit with a positive `total_cost` is a defect `validate()` reports." },
  { q = "Why does my invoice differ from its CDRs by a few cents?", a = "An EN 16931 e-invoice rounds each line to the currency's minor unit; the CDR total is exact. `difference_from_incl_taxes` returns the exact difference, and `ocpi reconcile --tolerance` sets how much to accept." },
]
+++

An invoice between two roaming parties is a PDF or an e-invoice, sent outside OCPI. What OCPI 2.3.0
adds is the **Invoice Reconciliation Record**: the issuer says which CDRs one invoice covers, so the
recipient can add them up and compare. `ocpi-kit` does the exchange and the adding up; the invoice
itself is someone else's document.

## Who sends what

With *direct billing* the CPO invoices the eMSP; with *reverse billing* the eMSP invoices credit
amounts to the CPO. The module is the same either way: the party that issues the invoice pushes the
record, and may also serve it to be pulled.

```rust
use ocpi_kit::transport::PageQuery;

// The issuer pushes a record to the recipient's Receiver interface …
let records = client.peer(&partner, me.clone()).invoice_reconciliation_receiver();
records.post_record(&record).await?;          // a new record
records.put_record(&corrected).await?;        // the same record, corrected
records.delete_record(&me, "IR-2026-11").await?; // the record itself was an error

// … and the recipient can pull whatever it missed while it was down.
let missed = client
    .peer(&issuer, me)
    .invoice_reconciliation()
    .list(PageQuery::since(last_sync))?
    .collect_all()
    .await?;
```

On the server side the two interfaces are `InvoiceReconciliationSender` and
`InvoiceReconciliationReceiver`. A record is a client-owned object, so the router checks ownership
before your handler runs: from the path for `GET`, `PUT` and `DELETE`, and from the record itself
for `POST`, whose URL names no owner. A `PUT` whose body names a different party or id than its
path is refused with `2001`.

**Scope the listing.** A record says which CDRs one invoice to one party covers, and the Sender
lists records to whoever is authenticated. `RequestContext::peer` names who is asking; serve them
the records that are theirs. [`MockPeer`](@/docs/layers/testkit.md) lists only the records it
issued itself, and never one a partner pushed to it.

## Adding it up

```rust
use ocpi_kit::v2_3_0::invoice_reconciliation::reconcile;

let result = reconcile(&record, &cdrs);
if !result.is_conclusive() {
    // Missing CDRs, more than one currency, or a CDR supplied twice: the totals are not yet
    // comparable to anything.
    eprintln!("missing {:?}, duplicates {:?}", result.missing_cdrs, result.duplicate_cdrs);
}
let off_by = result.difference_from_incl_taxes(invoiced_total);
```

`reconcile` is linear in the number of ids and CDRs — a month of a busy network's CDRs is a
fraction of a second — and reports more than a sum:

| Field | Meaning |
|---|---|
| `total_excl_taxes`, `total_incl_taxes` | the CDRs the record names, each counted once |
| `missing_cdrs` | ids the record names that you did not supply, in the record's order. The check is incomplete, not failed |
| `unlisted_cdrs` | CDRs you supplied that the record does not name. Not an error: an invoice covers the CDRs it lists, not a time window |
| `duplicate_cdrs` | CDRs supplied more than once. A resent push makes these ordinary; counting one twice would overstate the total by exactly that CDR |
| `currencies` | every currency seen; more than one makes the totals incomparable to one invoice |

### Credit CDRs

A Credit CDR reverses an earlier one, and it already carries the negative amounts: *"Only the values
in the `total_cost` field SHALL contain the negative amounts of the original CDR."* `reconcile`
adds every amount as written, so a credit reduces the total by itself. A credit whose `total_cost`
is positive contradicts that sentence; `validate()` reports it on the CDR, at
`/total_cost/before_taxes`, rather than `reconcile` silently fixing the sign.

A credit's id is often the original id with something appended, and may be up to 39 characters,
while the record lists CDR ids as `CiString(36)` — a
[specification erratum](@/docs/reference/errata.md). Such an id decodes and reconciles, and
`validate()` reports its length at `/cdrs/{i}`: a finding about the specification as much as about
the record.

## Where rounding begins

`reconcile` adds exact decimals and never rounds. An invoice does: an EN 16931 e-invoice rounds each
line amount to the currency's minor unit and computes VAT per rate over the rounded lines, so an
invoice built correctly from the very same CDRs can differ from these totals by a few cents, and
neither side is wrong.

That is why `difference_from` and `difference_from_incl_taxes` return the exact difference rather
than a verdict. How many minor units to tolerate — one per line, or a fixed amount per invoice — is
your agreement with your partner, and the crate that builds the invoice owns that arithmetic.
`ocpi-kit` stops at the CDR totals.
