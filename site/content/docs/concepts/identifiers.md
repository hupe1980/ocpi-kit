+++
title = "eMAIDs and EVSE IDs"
weight = 15
description = "Parse eMI3/IDACS contract IDs (eMAID) and EVSE IDs in Rust: the ISO 15118 formats, the check character, whitelist keys, and refusals that name the rule and the position."

[extra]
seo_title = "Parse eMAID and EVSE ID in Rust"
faq = [
  { q = "What is the format of an EVSE ID?", a = "ISO 15118-2: a two-letter country, a three-character operator, the letter `E`, and an outlet id of 1 to 30 letters, digits and `*`. A `*` may follow the country and the operator, each on its own: `NL*TNM*E1234`, `NLTNME1234` and `DE*AB7E1` are all valid." },
  { q = "What is the format of an eMAID contract ID?", a = "Two letters, three alphanumerics for the provider, nine for the instance, and an optional check character (ISO 15118-1 / eMI3). Separators (`-`, or `*`) stand at every section boundary or nowhere: `DE-8AA-CA2B3C4D5-L` or `DE8AACA2B3C4D5L`." },
  { q = "How is the eMAID check character computed?", a = "With the ISO 15118-1 / eMI3 matrix algorithm over GF(2) and GF(3). `ContractIdParts::check_character()` returns it whether or not the id carried one; a written one that does not match is refused, naming the expected character." },
  { q = "Why was my EVSE ID refused?", a = "The error names the rule and, for a stray separator, its position: `N*LTNM*E1` is `Separator { position: 1 }` (a `*` splits the country code), and `NL*TNM*E*` is `EmptyOutlet` (the outlet has no letter or digit)." },
]
+++

OCPI carries a driver's contract as `contract_id` and a charging spot as `evse_id`, and
*recommends* the eMI3/IDACS formats for both. The wire fields stay strings, so a peer's id in
another scheme still decodes. `ContractIdParts` and `EvseIdParts` are the strict reading: parse
when you need to compare, key or attribute an id.

## EVSE IDs

`<country>[*]<operator>[*]E<outlet>`, ISO 15118-2. Each `*` is optional on its own, and a `*`
inside the outlet id carries no meaning. Case and separators do not count for equality:

```rust
use ocpi_kit::types::EvseIdParts;

let evse: EvseIdParts = "NL*TNM*E12*34".parse()?;
assert_eq!(evse, "nltnme1234".parse()?);
assert_eq!(evse.to_string(), "NLTNME1234");        // compact; `to_separated()` gives NL*TNM*E1234
assert_eq!(evse.party().to_string(), "NL/TNM");    // the operator the id names
```

The operator named in the id need not be the OCPI party that pushed the Location.

## eMAIDs

`<country><provider><instance>[<check>]`, ISO 15118-1 / eMI3. The parsed value is the
whitelist key: every legitimate spelling of one contract is one value with one hash, and it
always renders with its check character.

```rust
use ocpi_kit::types::ContractIdParts;

let id: ContractIdParts = "DE-8AA-CA2B3C4D5-L".parse()?;
assert_eq!(id, "de8aaca2b3c4d5".parse()?);         // no check character, lower case
assert_eq!(id.to_string(), "DE8AACA2B3C4D5L");
```

The check character catches typos; it proves nothing about who sent the id.

## Why an id is refused

Every refusal is an `InvalidIdFormat` that renders as one line:

| Reason | Example | Applies to |
|---|---|---|
| `Length { found }` | `DE8AA` | both |
| `Character { position }` | `NL*TNM*E1-2` → 9 | both |
| `Country` | `12*TNM*E1` | both |
| `Separator { position }` | `N*LTNM*E1` → 1, `NL*TNM**E1` → 7 | both |
| `SeparatorLayout` | `DE-8AACA2B3C4D5`, `some-internal-id` | eMAID |
| `TypeMarker` | `NL*TNM*X1` | EVSE ID |
| `EmptyOutlet` | `NL*TNM*E`, `NL*TNM*E*` | EVSE ID |
| `CheckCharacter { expected, found }` | `DE-8AA-CA2B3C4D5-X` | eMAID |

Since OCPI only recommends these formats, treat a refusal as "not comparable", not as "no match".

## Whitelists in configuration

Both types serialise as the compact form and deserialise through `parse`, so a whitelist file
loads straight into a set:

```rust
let whitelist: HashSet<ContractIdParts> =
    serde_json::from_str(r#"["DE-8AA-CA2B3C4D5-L", "de8aaca2b3c4d5"]"#)?;
assert_eq!(whitelist.len(), 1);
```

A malformed entry fails the load with its reason; the error never contains the id itself.
