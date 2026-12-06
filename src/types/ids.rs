//! The identifier types OCPI reuses across every module.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

use super::cistring::CiString;
use super::string::OcpiString;
use super::text::InvalidString;
use super::validate::{Validate, Validator};
use super::validate_fields;

/// ISO-3166 alpha-2 country code of the party that owns an object.
///
/// The spec types this as `CiString(2)`, *not* as "a valid ISO 3166 code", so this crate does not
/// reject an unassigned code. [`CountryCode::is_iso_shaped`] answers the stricter question.
///
/// Spec: 2.3.0 §credentials_credentials_role_class
pub type CountryCode = CiString<2>;

/// CPO, eMSP or other role ID of a party, following ISO-15118.
///
/// Spec: 2.3.0 §credentials_credentials_role_class
pub type PartyId = CiString<3>;

/// ISO-4217 currency code.
///
/// Spec: 2.3.0 §mod_cdrs_cdr_object — `currency`
pub type Currency = OcpiString<3>;

/// An EVSE ID in the eMI3/IDACS format, as used in `EVSE.evse_id`.
///
/// Spec: 2.3.0 §mod_locations_evse_object
pub type EvseId = CiString<48>;

/// A contract ID (eMA ID) identifying an EV driver's contract at an eMSP.
///
/// Spec: 2.3.0 §mod_tokens_token_object — `contract_id`
pub type ContractId = CiString<36>;

/// Additional checks for [`CountryCode`] values.
pub trait CountryCodeExt {
    /// Whether the value has the shape of an ISO-3166 alpha-2 code: two ASCII letters.
    ///
    /// This does not check the code against the ISO register, which changes over time and which
    /// the OCPI spec does not require a party to know.
    fn is_iso_shaped(&self) -> bool;
}

impl CountryCodeExt for CountryCode {
    fn is_iso_shaped(&self) -> bool {
        self.len() == 2 && self.as_str().bytes().all(|b| b.is_ascii_alphabetic())
    }
}

/// The `country_code` + `party_id` pair that identifies one OCPI party.
///
/// This is the pair that appears in the `OCPI-to-*` and `OCPI-from-*` routing headers, in the
/// URL of every client-owned object, and in the `roles` of a `Credentials` object. Because
/// [`CiString`] compares case-insensitively, `NL/TNM` and `nl/tnm` are the same party.
///
/// ```
/// use ocpi_kit::types::PartyRef;
///
/// let a: PartyRef = "NL/TNM".parse().unwrap();
/// let b = PartyRef::new("nl", "tnm").unwrap();
/// assert_eq!(a, b);
/// assert_eq!(a.to_string(), "NL/TNM");
/// ```
///
/// Spec: 2.3.0 §transport_and_format_message_routing
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PartyRef {
    /// ISO-3166 alpha-2 country code of the party.
    pub country_code: CountryCode,
    /// The party's ID.
    pub party_id: PartyId,
}

impl PartyRef {
    /// Creates a party reference.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidString`] if either part is not printable ASCII of the right length.
    pub fn new(country_code: impl Into<String>, party_id: impl Into<String>) -> Result<Self, InvalidString> {
        Ok(Self { country_code: CiString::new(country_code)?, party_id: CiString::new(party_id)? })
    }

    /// The five-character concatenation used by `Credentials.hub_party_id`.
    ///
    /// Spec: 2.3.0 §credentials_credentials_object — *"The two-letter country code and
    /// three-character party ID are concatenated together in this field as one five-character
    /// string."*
    #[must_use]
    pub fn to_hub_party_id(&self) -> CiString<5> {
        CiString::new_lenient(format!("{}{}", self.country_code, self.party_id))
    }

    /// Splits a five-character `hub_party_id` back into its country code and party ID.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidString`] if the value is not exactly five printable ASCII characters.
    pub fn from_hub_party_id(value: &CiString<5>) -> Result<Self, InvalidString> {
        let text = value.as_str();
        if text.len() != 5 {
            return Err(InvalidString::wrong_length(text.len(), 5, super::text::StringKind::Ci));
        }
        Self::new(&text[..2], &text[2..])
    }
}

impl fmt::Display for PartyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.country_code, self.party_id)
    }
}

impl FromStr for PartyRef {
    type Err = InvalidPartyRef;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (country, party) = s
            .split_once(['/', '*'])
            .ok_or_else(|| InvalidPartyRef(format!("{s:?} is not \"<country>/<party>\"")))?;
        Self::new(country, party).map_err(|e| InvalidPartyRef(e.to_string()))
    }
}

impl Validate for PartyRef {
    fn validate_in(&self, v: &mut Validator) {
        validate_fields!(self, v, country_code, party_id);
    }
}

/// Why a string is not a `country_code`/`party_id` pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidPartyRef(String);

impl fmt::Display for InvalidPartyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid party reference: {}", self.0)
    }
}
impl std::error::Error for InvalidPartyRef {}

/// Why a string is not an eMI3/IDACS identifier.
///
/// Returned by [`ContractIdParts::parse`] and [`EvseIdParts::parse`]. Treat any of these as "not
/// comparable": OCPI only *recommends* the format, so an id in another scheme is legal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidIdFormat {
    /// The id has the wrong number of characters for the format.
    Length {
        /// The number of characters found.
        found: usize,
    },
    /// A character outside `A–Z`, `a–z`, `0–9` and the separators.
    Character {
        /// Its zero-based position, in characters.
        position: usize,
    },
    /// The country code is not two letters.
    Country,
    /// A separator where none may stand: inside a section, or a second one at a boundary.
    Separator {
        /// Its zero-based position, in characters.
        position: usize,
    },
    /// An eMAID with a separator at some section boundaries but not all, or two kinds of separator.
    SeparatorLayout,
    /// An EVSE ID without the `E` type marker after the operator.
    TypeMarker,
    /// An EVSE ID whose outlet id, after the `E`, has no letter or digit.
    EmptyOutlet,
    /// The check character does not match the one computed from the id.
    CheckCharacter {
        /// The check character the id should end in.
        expected: char,
        /// The check character it ends in.
        found: char,
    },
}

impl fmt::Display for InvalidIdFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { found } => write!(f, "wrong length: {found} characters"),
            Self::Character { position } => write!(f, "character at position {position} is not A–Z or 0–9"),
            Self::Country => f.write_str("country code is not two letters"),
            Self::Separator { position } => write!(f, "unexpected separator at position {position}"),
            Self::SeparatorLayout => {
                f.write_str("an eMAID has the same separator at every section boundary, or none")
            }
            Self::TypeMarker => f.write_str("missing the `E` type marker after the operator"),
            Self::EmptyOutlet => f.write_str("the outlet id after the `E` has no letter or digit"),
            Self::CheckCharacter { expected, found } => {
                write!(f, "check character is {found:?}, expected {expected:?}")
            }
        }
    }
}

impl std::error::Error for InvalidIdFormat {}

/// The parts of an eMI3/IDACS **EVSE ID**: `<country><operator>E<outlet>`.
///
/// OCPI recommends this format for `evse_id`; it does not require it, so parsing is a query.
/// The grammar is ISO 15118-2's, `[A-Z]{2}\*?[A-Z0-9]{3}\*?E[A-Z0-9*]{1,30}`: a `*` may follow the
/// country and the operator, and may split the outlet id, where it carries no meaning. Anywhere
/// else it is refused. Equality ignores case and separators, so `NL*TNM*E1234` and `NLTNME1234`
/// are the same EVSE.
///
/// ```
/// use ocpi_kit::types::{EvseIdParts, InvalidIdFormat};
///
/// let evse: EvseIdParts = "NL*TNM*E1234".parse()?;
/// assert_eq!(evse.party().to_string(), "NL/TNM");
/// assert_eq!(evse, "nltnme1234".parse()?);
/// assert_eq!(evse.to_string(), "NLTNME1234");
///
/// // `*` splits the country code, and an outlet of separators names nothing.
/// assert_eq!(EvseIdParts::parse("N*LTNM*E1"), Err(InvalidIdFormat::Separator { position: 1 }));
/// assert_eq!(EvseIdParts::parse("NL*TNM*E*"), Err(InvalidIdFormat::EmptyOutlet));
/// # Ok::<(), InvalidIdFormat>(())
/// ```
///
/// With serde, it serialises as the compact form and deserialises through [`parse`](Self::parse):
/// use it in configuration and lookup tables. Wire models keep `evse_id` an [`EvseId`] string, so
/// one malformed id does not fail a peer's page.
///
/// Spec: 2.3.0 §mod_locations_evse_object — `evse_id`
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EvseIdParts {
    country_code: String,
    spot_operator: String,
    power_outlet_id: String,
}

impl EvseIdParts {
    /// Parses an eMI3/IDACS EVSE ID.
    ///
    /// # Errors
    ///
    /// [`InvalidIdFormat`] naming the first rule `id` breaks.
    pub fn parse(id: &str) -> Result<Self, InvalidIdFormat> {
        // [A-Za-z]{2} \*? [A-Za-z0-9]{3} \*? E [A-Za-z0-9*]{1,30}
        let b = ascii(id)?;
        let mut i = 0;
        let mut take = |n: usize| -> Result<(usize, &[u8]), InvalidIdFormat> {
            let start = i;
            let part = b.get(i..i + n).ok_or(InvalidIdFormat::Length { found: b.len() })?;
            i += n;
            if b.get(i) == Some(&b'*') {
                i += 1;
            }
            Ok((start, part))
        };
        let (_, country) = take(2)?;
        section(country, 0)?;
        if !country.iter().all(u8::is_ascii_alphabetic) {
            return Err(InvalidIdFormat::Country);
        }
        let (at, operator) = take(3)?;
        section(operator, at)?;
        match b.get(i) {
            None => return Err(InvalidIdFormat::Length { found: b.len() }),
            Some(b'*') => return Err(InvalidIdFormat::Separator { position: i }),
            Some(b'E' | b'e') => i += 1,
            Some(_) => return Err(InvalidIdFormat::TypeMarker),
        }
        let outlet = &b[i..];
        if let Some(p) = outlet.iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'*') {
            return Err(InvalidIdFormat::Character { position: i + p });
        }
        // Empty, or separators only: a `*` carries no meaning, so this names no outlet.
        if outlet.iter().all(|c| *c == b'*') {
            return Err(InvalidIdFormat::EmptyOutlet);
        }
        if outlet.len() > 30 {
            return Err(InvalidIdFormat::Length { found: b.len() });
        }
        Ok(Self {
            country_code: upper(country),
            spot_operator: upper(operator),
            power_outlet_id: outlet
                .iter()
                .filter(|c| **c != b'*')
                .map(|c| char::from(c.to_ascii_uppercase()))
                .collect(),
        })
    }

    /// The two-letter country code, upper case.
    #[must_use]
    pub fn country_code(&self) -> &str {
        &self.country_code
    }

    /// The three-character spot operator ID, upper case.
    #[must_use]
    pub fn spot_operator(&self) -> &str {
        &self.spot_operator
    }

    /// The power outlet ID after the `E` marker, upper case, without separators.
    #[must_use]
    pub fn power_outlet_id(&self) -> &str {
        &self.power_outlet_id
    }

    /// The operator the ID names.
    ///
    /// Not necessarily the OCPI party that pushed the object: *"A party implementing OCPI MAY push
    /// EVSE IDs with an eMI3/IDACS spot operator different from the OCPI party_id."*
    #[must_use]
    pub fn party(&self) -> PartyRef {
        PartyRef {
            country_code: CiString::new_lenient(self.country_code.clone()),
            party_id: CiString::new_lenient(self.spot_operator.clone()),
        }
    }

    /// The compact form, `NLTNME1234` — also what `Display` writes.
    #[must_use]
    pub fn to_compact(&self) -> String {
        format!("{}{}E{}", self.country_code, self.spot_operator, self.power_outlet_id)
    }

    /// The separated form, `NL*TNM*E1234`.
    #[must_use]
    pub fn to_separated(&self) -> String {
        format!("{}*{}*E{}", self.country_code, self.spot_operator, self.power_outlet_id)
    }
}

impl FromStr for EvseIdParts {
    type Err = InvalidIdFormat;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for EvseIdParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_compact())
    }
}

/// The parts of an eMI3/IDACS **Contract ID** (eMAID): `<country><provider><instance>[<check>]`.
///
/// Two letters, three alphanumerics, nine alphanumerics and an optional check character
/// (ISO 15118-1, eMI3). OCPI recommends this format for `contract_id`; it does not require it,
/// so parsing is a query and an id in another scheme is an error to treat as "not comparable".
///
/// **The parsed value is the whitelist key.** Equality and hashing ignore case, separators and
/// whether the check character was written: `DE8AACA2B3C4D5`, `de-8aa-ca2b3c4d5-l` and
/// `DE*8AA*CA2B3C4D5*L` are one contract. A check character that is written is verified, so a
/// transcription error does not match. It guards against typos only; it proves nothing about who
/// sent the id.
///
/// Separators are `-` (or `*`, which some platforms carry over from EVSE IDs), one kind per id —
/// *"if the hyphenated representation is chosen, the separators must be set at all three
/// places"*.
///
/// ```
/// use std::collections::HashSet;
/// use ocpi_kit::types::{ContractIdParts, InvalidIdFormat};
///
/// let id: ContractIdParts = "DE-8AA-CA2B3C4D5-L".parse()?;
/// assert_eq!(id.party().to_string(), "DE/8AA");
/// assert_eq!(id.to_string(), "DE8AACA2B3C4D5L");
///
/// let whitelist: HashSet<_> = [id].into();
/// assert!(whitelist.contains(&"de8aaca2b3c4d5".parse()?)); // no check character, lower case
///
/// assert_eq!(
///     ContractIdParts::parse("DE-8AA-CA2B3C4D5-X"),
///     Err(InvalidIdFormat::CheckCharacter { expected: 'L', found: 'X' }),
/// );
/// assert_eq!(ContractIdParts::parse("some-internal-id"), Err(InvalidIdFormat::SeparatorLayout));
/// # Ok::<(), InvalidIdFormat>(())
/// ```
///
/// A whitelist file deserialises straight into parsed ids (compact form when written back); a
/// malformed entry fails the load with its reason. Wire models keep `contract_id` a
/// [`ContractId`] string.
///
/// ```
/// # use std::collections::HashSet;
/// # use ocpi_kit::types::ContractIdParts;
/// let whitelist: HashSet<ContractIdParts> =
///     serde_json::from_str(r#"["DE-8AA-CA2B3C4D5-L", "de8aaca2b3c4d5"]"#)?;
/// assert_eq!(whitelist.len(), 1);
/// assert_eq!(serde_json::to_string(&whitelist)?, r#"["DE8AACA2B3C4D5L"]"#);
/// # Ok::<(), serde_json::Error>(())
/// ```
///
/// Spec: 2.3.0 §mod_tokens_token_object — `contract_id`
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContractIdParts {
    /// Upper case, no separators, no check character: always 14 ASCII alphanumerics.
    body: String,
}

impl ContractIdParts {
    /// Parses an eMI3/IDACS contract ID.
    ///
    /// # Errors
    ///
    /// [`InvalidIdFormat`] naming the first rule `id` breaks.
    pub fn parse(id: &str) -> Result<Self, InvalidIdFormat> {
        let b = ascii(id)?;
        let mut compact = [0u8; 15];
        let n = if let Some(&sep) = b.iter().find(|c| is_separator(**c)) {
            // CC s PPP s IIIIIIIII [s C]
            let boundaries: &[usize] = match b.len() {
                16 => &[2, 6],
                18 => &[2, 6, 16],
                _ => return Err(InvalidIdFormat::SeparatorLayout),
            };
            let mut n = 0;
            for (i, &c) in b.iter().enumerate() {
                if boundaries.contains(&i) {
                    if c != sep {
                        return Err(InvalidIdFormat::SeparatorLayout);
                    }
                } else if is_separator(c) {
                    return Err(InvalidIdFormat::Separator { position: i });
                } else {
                    compact[n] = c;
                    n += 1;
                }
            }
            n
        } else {
            if !(b.len() == 14 || b.len() == 15) {
                return Err(InvalidIdFormat::Length { found: b.len() });
            }
            compact[..b.len()].copy_from_slice(b);
            b.len()
        };
        if let Some(i) = compact[..n].iter().position(|c| !c.is_ascii_alphanumeric()) {
            // Report the position in the input, not in the compact form.
            let position =
                b.iter().enumerate().filter(|(_, c)| !is_separator(**c)).nth(i).map_or(i, |(p, _)| p);
            return Err(InvalidIdFormat::Character { position });
        }
        compact.make_ascii_uppercase();
        if !compact[..2].iter().all(u8::is_ascii_alphabetic) {
            return Err(InvalidIdFormat::Country);
        }
        let mut body = [0u8; 14];
        body.copy_from_slice(&compact[..14]);
        let expected = check_character(&body);
        if n == 15 && char::from(compact[14]) != expected {
            return Err(InvalidIdFormat::CheckCharacter { expected, found: char::from(b[b.len() - 1]) });
        }
        Ok(Self { body: body.iter().map(|c| char::from(*c)).collect() })
    }

    /// The canonical key of `id`: [`parse`](Self::parse), then [`to_compact`](Self::to_compact).
    ///
    /// # Errors
    ///
    /// As [`parse`](Self::parse).
    pub fn normalise(id: &str) -> Result<String, InvalidIdFormat> {
        Self::parse(id).map(|p| p.to_compact())
    }

    /// The two-letter country code, upper case.
    #[must_use]
    pub fn country_code(&self) -> &str {
        &self.body[..2]
    }

    /// The three-character provider ID, upper case.
    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.body[2..5]
    }

    /// The nine-character instance, upper case; by eMI3 convention it begins with `C`.
    #[must_use]
    pub fn instance(&self) -> &str {
        &self.body[5..]
    }

    /// The ISO 15118-1 / eMI3 check character, computed — whether or not the id carried it.
    #[must_use]
    pub fn check_character(&self) -> char {
        let mut body = [0u8; 14];
        body.copy_from_slice(self.body.as_bytes());
        check_character(&body)
    }

    /// The provider that issued the contract, according to the ID.
    ///
    /// Not necessarily the OCPI party that sent it: *"The `party_id` and `country_code` given here
    /// have no direct link with the eMI3/IDACS format EVSE IDs and Contract IDs."*
    #[must_use]
    pub fn party(&self) -> PartyRef {
        PartyRef {
            country_code: CiString::new_lenient(self.country_code()),
            party_id: CiString::new_lenient(self.provider_id()),
        }
    }

    /// The compact form with its check character, `DE8AACA2B3C4D5L` — also what `Display`
    /// writes, and the form to send between systems.
    #[must_use]
    pub fn to_compact(&self) -> String {
        format!("{}{}", self.body, self.check_character())
    }

    /// The hyphenated form a human reads, `DE-8AA-CA2B3C4D5-L`.
    #[must_use]
    pub fn to_separated(&self) -> String {
        format!(
            "{}-{}-{}-{}",
            self.country_code(),
            self.provider_id(),
            self.instance(),
            self.check_character()
        )
    }
}

impl FromStr for ContractIdParts {
    type Err = InvalidIdFormat;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for ContractIdParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_compact())
    }
}

/// Serialises as the compact form and deserialises through `parse`; the error names the reason,
/// never the id.
macro_rules! serde_via_parse {
    ($($ty:ty),*) => {$(
        impl Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Self::parse(&text).map_err(serde::de::Error::custom)
            }
        }
    )*};
}

serde_via_parse!(EvseIdParts, ContractIdParts);

fn is_separator(c: u8) -> bool {
    c == b'-' || c == b'*'
}

/// The id's bytes, or the position of its first non-ASCII character.
fn ascii(id: &str) -> Result<&[u8], InvalidIdFormat> {
    match id.chars().position(|c| !c.is_ascii()) {
        Some(position) => Err(InvalidIdFormat::Character { position }),
        None => Ok(id.as_bytes()),
    }
}

/// An EVSE section: alphanumerics only; a `*` in it is a misplaced separator.
fn section(bytes: &[u8], offset: usize) -> Result<(), InvalidIdFormat> {
    match bytes.iter().position(|c| !c.is_ascii_alphanumeric()) {
        Some(i) if bytes[i] == b'*' => Err(InvalidIdFormat::Separator { position: offset + i }),
        Some(i) => Err(InvalidIdFormat::Character { position: offset + i }),
        None => Ok(()),
    }
}

fn upper(bytes: &[u8]) -> String {
    bytes.iter().map(|c| char::from(c.to_ascii_uppercase())).collect()
}

/// The ISO 15118-1 / eMI3 check character of a 14-character upper-case body.
///
/// Each of `0–9A–Z` encodes a 2×2 matrix: one row over GF(2), one over GF(3). Position `i` is
/// multiplied by `P1^(i+1)` and `P2^(i+1)`; the GF(3) sum by `-P2^-15`; the result decodes back
/// to a character through the same table.
fn check_character(body: &[u8; 14]) -> char {
    const ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    // Code `x` encodes (x & 1, x >> 1 & 1) over GF(2) and (x >> 2 & 3, x >> 4) over GF(3).
    const CODE: [u8; 36] = [
        0, 16, 32, 4, 20, 36, 8, 24, 40, 2, 18, 34, 6, 22, 38, 10, 26, 42, 1, 17, 33, 5, 21, 37, 9, 25, 41,
        3, 19, 35, 7, 23, 39, 11, 27, 43,
    ];
    const P1: [[u32; 2]; 2] = [[0, 1], [1, 1]];
    const P2: [[u32; 2]; 2] = [[0, 1], [1, 2]];
    const NEG_P2_INV_15: [[u32; 2]; 2] = [[0, 2], [2, 1]];

    fn times(v: [u32; 2], m: [[u32; 2]; 2], modulus: u32) -> [u32; 2] {
        [(v[0] * m[0][0] + v[1] * m[1][0]) % modulus, (v[0] * m[0][1] + v[1] * m[1][1]) % modulus]
    }
    fn power(m: [[u32; 2]; 2], p: [[u32; 2]; 2], modulus: u32) -> [[u32; 2]; 2] {
        [times(m[0], p, modulus), times(m[1], p, modulus)]
    }

    let (mut p1, mut p2) = (P1, P2);
    let (mut t1, mut t2) = ([0u32; 2], [0u32; 2]);
    for &c in body {
        let index = ALPHABET.iter().position(|a| *a == c).unwrap_or(0);
        let x = u32::from(CODE[index]);
        let q = times([x & 1, (x >> 1) & 1], p1, 2);
        let r = times([(x >> 2) & 3, x >> 4], p2, 3);
        t1 = [(t1[0] + q[0]) % 2, (t1[1] + q[1]) % 2];
        t2 = [(t2[0] + r[0]) % 3, (t2[1] + r[1]) % 3];
        p1 = power(p1, P1, 2);
        p2 = power(p2, P2, 3);
    }
    let t2 = times(t2, NEG_P2_INV_15, 3);
    let code = t1[0] | t1[1] << 1 | t2[0] << 2 | t2[1] << 4;
    // All 36 combinations of two GF(2) and two GF(3) digits are in the table.
    CODE.iter().position(|x| u32::from(*x) == code).map_or('0', |i| char::from(ALPHABET[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_party_id_of_the_wrong_length_says_so() {
        let round_trip = PartyRef::new("NL", "TNM").unwrap();
        assert_eq!(round_trip.to_hub_party_id().as_str(), "NLTNM");
        assert_eq!(PartyRef::from_hub_party_id(&round_trip.to_hub_party_id()).unwrap(), round_trip);

        // A peer that sends a short value gets a message about the length it should have been,
        // not one claiming a two-character string is too long for five.
        let short = CiString::<5>::new_lenient("NL");
        let error = PartyRef::from_hub_party_id(&short).unwrap_err();
        assert!(error.to_string().contains("exactly 5 characters"), "{error}");
        assert!(!error.is_too_long());
    }

    #[test]
    fn party_refs_compare_case_insensitively() {
        assert_eq!(PartyRef::new("NL", "TNM").unwrap(), PartyRef::new("nl", "tnm").unwrap());
        assert_eq!("NL/TNM".parse::<PartyRef>().unwrap(), PartyRef::new("NL", "TNM").unwrap());
        assert!("NLTNM".parse::<PartyRef>().is_err());
    }

    #[test]
    fn hub_party_id_is_the_concatenation() {
        let p = PartyRef::new("NL", "TNM").unwrap();
        let hub = p.to_hub_party_id();
        assert_eq!(hub.as_str(), "NLTNM");
        assert_eq!(PartyRef::from_hub_party_id(&hub).unwrap(), p);
    }

    #[test]
    fn evse_ids_compare_case_insensitively_and_refuse_stray_separators() {
        let sep = EvseIdParts::parse("NL*TNM*E1234").unwrap();
        assert_eq!(sep.to_separated(), "NL*TNM*E1234");
        assert_eq!(sep.to_string(), "NLTNME1234");
        assert_eq!(EvseIdParts::parse("NLTNME1234").unwrap(), sep);
        assert_eq!(EvseIdParts::parse("nl*tnm*e1234").unwrap(), sep);
        assert_eq!(EvseIdParts::parse("NL*TNM*E12*34").unwrap(), sep);
        assert_eq!(sep.party(), PartyRef::new("NL", "TNM").unwrap());
        // Each boundary separator is optional on its own (ISO 15118-2); the outlet may hold more.
        for id in ["NL*TNME1234", "NLTNM*E1234", "NLTNME*12*34*"] {
            assert_eq!(EvseIdParts::parse(id).unwrap(), sep, "{id}");
        }
        assert_eq!(EvseIdParts::parse("NL*TNM*X1234"), Err(InvalidIdFormat::TypeMarker));
        assert_eq!(EvseIdParts::parse("12*TNM*E1"), Err(InvalidIdFormat::Country));
        assert!(matches!(
            EvseIdParts::parse(&format!("NLTNME{}", "1".repeat(31))),
            Err(InvalidIdFormat::Length { .. })
        ));
        assert_eq!(EvseIdParts::parse("NL*TNM*E1-2"), Err(InvalidIdFormat::Character { position: 9 }));
        assert!(EvseIdParts::parse("").is_err());
        assert!(EvseIdParts::parse("some-internal-id").is_err());
    }

    /// emob's three-crate probe (2026-12-06): the right ids were refused for the wrong reasons.
    #[test]
    fn evse_refusals_name_the_rule_and_position() {
        for (id, position) in
            [("N*LTNM*E1", 1), ("NLT*NM*E1", 3), ("***NLTNME1", 0), ("NL**TNM*E1", 3), ("NL*TNM**E1", 7)]
        {
            assert_eq!(EvseIdParts::parse(id), Err(InvalidIdFormat::Separator { position }), "{id}");
        }
        for id in ["NL*TNM*E", "NL*TNM*E*", "NL*TNM*E***", "DEAB7E***", "DE*AB7*E*"] {
            assert_eq!(EvseIdParts::parse(id), Err(InvalidIdFormat::EmptyOutlet), "{id}");
        }
        // Each boundary `*` is optional on its own, so no EVSE refusal states the eMAID's rule.
        for id in ["DE*AB7E1", "DEAB7*E1", "NLTNME1*", "deab7e1"] {
            assert!(EvseIdParts::parse(id).is_ok(), "{id}");
        }
        for id in ["N*LTNM*E1", "NL*TNM**E1", "NL*TNM*E*", "NL*TNM*X1", "NLTNM"] {
            let reason = EvseIdParts::parse(id).unwrap_err().to_string();
            assert!(!reason.contains("eMAID") && !reason.contains("boundary"), "{id}: {reason}");
        }
    }

    #[test]
    fn a_whitelist_round_trips_through_json() {
        let whitelist: std::collections::HashSet<ContractIdParts> =
            serde_json::from_str(r#"["DE-8AA-CA2B3C4D5-L", "de8aaca2b3c4d5"]"#).unwrap();
        assert_eq!(whitelist.len(), 1);
        assert!(whitelist.contains(&ContractIdParts::parse("DE8AACA2B3C4D5L").unwrap()));
        assert_eq!(serde_json::to_string(&whitelist).unwrap(), r#"["DE8AACA2B3C4D5L"]"#);

        let evse: Vec<EvseIdParts> = serde_json::from_str(r#"["NL*TNM*E12*34"]"#).unwrap();
        assert_eq!(serde_json::to_string(&evse).unwrap(), r#"["NLTNME1234"]"#);
        let error = serde_json::from_str::<Vec<EvseIdParts>>(r#"["NL*TNM*E*"]"#).unwrap_err();
        assert!(error.to_string().contains(&InvalidIdFormat::EmptyOutlet.to_string()), "{error}");
    }

    #[test]
    fn a_load_error_names_the_reason_not_the_id() {
        let error = serde_json::from_str::<Vec<ContractIdParts>>(r#"["DE-8AA-CA2B3C4D5-X"]"#).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("check character"), "{text}");
        assert!(!text.contains("CA2B3C4D5"), "{text}");
    }

    /// The vectors published with two independent implementations (go-mobilityid, mobilityid).
    #[test]
    fn check_characters_match_the_published_vectors() {
        for (body, check) in [
            ("NN123ABCDEFGHI", 'T'),
            ("FRXYZ123456789", '2'),
            ("ITA1B2C3E4F5G6", '4'),
            ("ESZU8WOX834H1D", 'R'),
            ("PT73902837ABCZ", 'Z'),
            ("DE83DUIEN83QGZ", 'D'),
            ("DE83DUIEN83ZGQ", 'M'),
            ("DE8AA001234567", '0'),
            ("NLTNM000122045", 'U'),
            ("NLTNMC00122045", 'K'),
            ("DE8AACA2B3C4D5", 'L'),
        ] {
            let parsed = ContractIdParts::parse(body).unwrap();
            assert_eq!(parsed.check_character(), check, "{body}");
            assert_eq!(ContractIdParts::parse(&format!("{body}{check}")).unwrap(), parsed);
        }
    }

    #[test]
    fn one_contract_is_one_key() {
        let spellings = [
            "DE8AACA2B3C4D5",
            "DE8AACA2B3C4D5L",
            "DE-8AA-CA2B3C4D5",
            "DE-8AA-CA2B3C4D5-L",
            "de8aaca2b3c4d5l",
            "DE*8AA*CA2B3C4D5*L",
        ];
        let set: std::collections::HashSet<ContractIdParts> =
            spellings.iter().map(|s| ContractIdParts::parse(s).unwrap()).collect();
        assert_eq!(set.len(), 1);
        for s in spellings {
            assert_eq!(ContractIdParts::normalise(s).unwrap(), "DE8AACA2B3C4D5L", "{s}");
        }
        let id = set.into_iter().next().unwrap();
        assert_eq!(id.to_separated(), "DE-8AA-CA2B3C4D5-L");
        assert_eq!((id.country_code(), id.provider_id(), id.instance()), ("DE", "8AA", "CA2B3C4D5"));
        assert_eq!(id.party(), PartyRef::new("DE", "8AA").unwrap());
    }

    #[test]
    fn a_wrong_check_character_is_refused_naming_the_right_one() {
        assert_eq!(
            ContractIdParts::parse("DE-8AA-CA2B3C4D5-X"),
            Err(InvalidIdFormat::CheckCharacter { expected: 'L', found: 'X' })
        );
        // One wrong body character with the old check character: a mismatch, not a length error.
        assert!(matches!(
            ContractIdParts::parse("DE8AACA2B3C4D6L"),
            Err(InvalidIdFormat::CheckCharacter { .. })
        ));
    }

    #[test]
    fn separators_belong_at_section_boundaries() {
        for id in [
            "some-internal-id",
            "D-E8AACA2B3C4D5",
            "DE-8AACA2B3C4D5",
            "DE8AA-CA2B3C4D5",
            "DE-8AA*CA2B3C4D5",
            "DE-8AA-CA2B3C4D5L",
            "loyalty-99310000",
            "loyalty-9931",
        ] {
            assert_eq!(ContractIdParts::parse(id), Err(InvalidIdFormat::SeparatorLayout), "{id}");
        }
        for (id, position) in [("DE-8AA-CA2B3C4D5--", 17), ("DE-8AA-CA2B-C4D5", 11)] {
            assert_eq!(ContractIdParts::parse(id), Err(InvalidIdFormat::Separator { position }), "{id}");
        }
        assert_eq!(ContractIdParts::parse("DE8AA"), Err(InvalidIdFormat::Length { found: 5 }));
        assert_eq!(ContractIdParts::parse("12-8AA-CA2B3C4D5"), Err(InvalidIdFormat::Country));
        assert_eq!(
            ContractIdParts::parse("DE-8AA-CA2B3C4_5"),
            Err(InvalidIdFormat::Character { position: 14 })
        );
    }

    #[test]
    fn multi_byte_input_is_refused_not_panicked() {
        let contract = "DE8AACA2B3C4D5L";
        let evse = "NL*TNM*E1234";
        for i in 0..=contract.len() {
            let id = format!("{}é{}", &contract[..i], &contract[i..]);
            assert_eq!(ContractIdParts::parse(&id), Err(InvalidIdFormat::Character { position: i }), "{id}");
        }
        for i in 0..=evse.len() {
            let id = format!("{}é{}", &evse[..i], &evse[i..]);
            assert_eq!(EvseIdParts::parse(&id), Err(InvalidIdFormat::Character { position: i }), "{id}");
        }
    }

    #[test]
    fn every_refusal_reads_as_one_line() {
        for e in [
            InvalidIdFormat::Length { found: 3 },
            InvalidIdFormat::Character { position: 4 },
            InvalidIdFormat::Country,
            InvalidIdFormat::Separator { position: 2 },
            InvalidIdFormat::SeparatorLayout,
            InvalidIdFormat::TypeMarker,
            InvalidIdFormat::EmptyOutlet,
            InvalidIdFormat::CheckCharacter { expected: 'L', found: 'X' },
        ] {
            let text = e.to_string();
            assert!(!text.is_empty() && !text.contains('\n'), "{text}");
        }
    }

    #[test]
    fn country_code_shape_check_is_advisory() {
        assert!(CountryCode::new("NL").unwrap().is_iso_shaped());
        assert!(!CountryCode::new("N1").unwrap().is_iso_shaped());
    }
}
