//! One change to a valid document, and what the strict decoder says about the result.
//!
//! A hostile-partner test wants a document broken in exactly one place and the answer a
//! conforming party gives to it. [`Generator::mutate`] picks one value of any JSON document and
//! changes it in a way that fits its JSON kind; [`Generator::hostile`] does that to a freshly
//! drawn object of any version and adds the [`Verdict`] of this crate's own decoder and
//! [`Validate`].
//!
//! ```
//! use ocpi_kit::testkit::{Generator, Verdict};
//! use ocpi_kit::v2_2_1;
//!
//! let mut generator = Generator::new(7);
//! for _ in 0..100 {
//!     let hostile = generator.hostile::<v2_2_1::tokens::Token>();
//!     match hostile.verdict {
//!         // Still a Token (an unknown member, a longer name): your endpoint must accept it.
//!         Verdict::Valid => {}
//!         // Decodes, but breaks a rule of the specification: answer 2001.
//!         Verdict::Invalid(violations) => assert!(!violations.is_empty()),
//!         // Not a Token at all: answer 2001, or HTTP 400.
//!         Verdict::Undecodable(_) => {}
//!     }
//! }
//! ```

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{Generate, Generator};
use crate::types::{Validate, Violations};

/// How deep [`MutationKind::Nested`] wraps a value: past what a careless recursive decoder
/// survives, and below `serde_json`'s own limit of 128.
pub const NESTING: usize = 64;

const UNKNOWN_MEMBER: &str = "unknown_member";

/// One change to one location of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation {
    /// RFC 6901 pointer to what changed; `""` is the whole document. For
    /// [`MutationKind::Removed`] and [`MutationKind::UnknownMember`] it names the member that
    /// went or came.
    pub pointer: String,
    /// What was done there.
    pub kind: MutationKind,
}

/// The kinds of change [`Generator::mutate`] makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum MutationKind {
    /// An object member was removed.
    Removed,
    /// The value was replaced by one of another JSON type.
    Retyped,
    /// The value was replaced by `null`.
    Nulled,
    /// A string got one more character.
    Lengthened,
    /// A string was made eight times longer, plus one.
    Stretched,
    /// A string, array or object was emptied.
    Emptied,
    /// The ASCII letters of a string changed case, which an enumeration value does not survive.
    CaseFlipped,
    /// A number was replaced by one outside every range the specification gives.
    Extreme,
    /// A number changed sign.
    Negated,
    /// An array was made more than twice as long.
    Grown,
    /// An object got a member the specification does not define.
    UnknownMember,
    /// The value was wrapped in [`NESTING`] arrays.
    Nested,
}

/// What this crate's strict reading of a document is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It decodes and breaks no rule: a conforming party accepts it.
    Valid,
    /// It decodes, and breaks these rules of the specification.
    Invalid(Violations),
    /// It is not the object at all; the decoder's message.
    Undecodable(String),
}

impl Verdict {
    /// The verdict on `document` read as a `T`.
    #[must_use]
    pub fn of<T: DeserializeOwned + Validate>(document: &Value) -> Self {
        match T::deserialize(document) {
            Err(error) => Self::Undecodable(error.to_string()),
            Ok(object) => match object.validate() {
                Ok(()) => Self::Valid,
                Err(violations) => Self::Invalid(violations),
            },
        }
    }

    /// Whether a conforming party accepts the document.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }
}

/// A valid object changed in one place, with the answer it must get.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hostile {
    /// The mutated document.
    pub document: Value,
    /// Where and how it was changed.
    pub mutation: Mutation,
    /// The strict verdict on it.
    pub verdict: Verdict,
}

impl Generator {
    /// Changes one value of `document`, chosen uniformly among all of them, in a way that fits
    /// its JSON kind.
    ///
    /// ```
    /// use ocpi_kit::testkit::Generator;
    ///
    /// let mut document = serde_json::json!({"uid": "012345678", "valid": true});
    /// let mutation = Generator::new(1).mutate(&mut document);
    /// assert_ne!(document, serde_json::json!({"uid": "012345678", "valid": true}));
    /// println!("{} was {:?}", mutation.pointer, mutation.kind);
    /// ```
    pub fn mutate(&mut self, document: &mut Value) -> Mutation {
        let mut pointers = Vec::new();
        collect(document, String::new(), &mut pointers);
        let pointer = self.pick(&pointers);
        let kind = self.mutate_at(document, &pointer);
        let pointer = match kind {
            MutationKind::UnknownMember => format!("{pointer}/{UNKNOWN_MEMBER}"),
            _ => pointer,
        };
        Mutation { pointer, kind }
    }

    /// Draws a valid `T`, of any version, and changes it once.
    #[must_use]
    pub fn hostile<T: Generate + Serialize + DeserializeOwned + Validate>(&mut self) -> Hostile {
        let mut document = serde_json::to_value(self.next::<T>()).unwrap_or_default();
        let mutation = self.mutate(&mut document);
        let verdict = Verdict::of::<T>(&document);
        Hostile { document, mutation, verdict }
    }

    fn mutate_at(&mut self, root: &mut Value, pointer: &str) -> MutationKind {
        use MutationKind as K;
        let parent = pointer.rsplit_once('/');
        let in_object = parent.and_then(|(parent, _)| root.pointer(parent)).is_some_and(Value::is_object);
        let Some(target) = root.pointer_mut(pointer) else { return K::Retyped };

        let mut kinds: Vec<K> = match target {
            Value::String(_) => vec![K::Lengthened, K::Lengthened, K::Stretched, K::Emptied, K::CaseFlipped],
            Value::Number(_) => vec![K::Extreme, K::Negated],
            Value::Array(_) => vec![K::Emptied, K::Grown],
            Value::Object(_) => vec![K::UnknownMember, K::Emptied],
            Value::Bool(_) | Value::Null => Vec::new(),
        };
        kinds.extend([K::Retyped, K::Nulled, K::Nested]);
        if in_object {
            kinds.extend([K::Removed, K::Removed]);
        }
        let kind = self.pick(&kinds);

        if kind == K::Removed {
            if let Some((parent, key)) = parent {
                let key = key.replace("~1", "/").replace("~0", "~");
                if let Some(Value::Object(members)) = root.pointer_mut(parent) {
                    members.remove(&key);
                }
            }
            return kind;
        }
        let before = target.clone();
        self.apply(target, kind);
        if *target == before {
            // Case-flipping "123" or emptying "" changes nothing; a mutation always mutates.
            self.apply(target, K::Retyped);
            return K::Retyped;
        }
        kind
    }

    fn apply(&mut self, target: &mut Value, kind: MutationKind) {
        use MutationKind as K;
        match (kind, &mut *target) {
            (K::Lengthened, Value::String(s)) => s.push('x'),
            (K::Stretched, Value::String(s)) => {
                let unit = if s.is_empty() { "x".to_owned() } else { s.clone() };
                *s = unit.repeat(8);
                s.push('x');
            }
            (K::Emptied, Value::String(s)) => s.clear(),
            (K::CaseFlipped, Value::String(s)) => {
                *s =
                    s.chars()
                        .map(|c| {
                            if c.is_ascii_lowercase() {
                                c.to_ascii_uppercase()
                            } else {
                                c.to_ascii_lowercase()
                            }
                        })
                        .collect();
            }
            (K::Extreme, Value::Number(_)) => {
                *target = self.pick(&[
                    Value::from(i64::MAX),
                    Value::from(i64::MIN),
                    Value::from(2_147_483_648_i64),
                    Value::from(1e300),
                    // Beyond the 96 bits of a decimal and inside the 128 of an integer: where a
                    // conversion that looks infallible is not. A float unless numbers are exact.
                    serde_json::from_str("1000000000000000000000000000000").unwrap_or(Value::from(1e30)),
                    serde_json::from_str("-1000000000000000000000000000000").unwrap_or(Value::from(-1e30)),
                    // The most a decoded `Number` can be, which a sum or a product must survive.
                    Value::from(100_000_000_000_000_i64),
                    Value::from(-100_000_000_000_000_i64),
                ]);
            }
            (K::Negated, Value::Number(n)) => {
                *target = match n.as_i64() {
                    Some(0) => Value::from(-1),
                    Some(i) => Value::from(i.saturating_neg()),
                    None => Value::from(-n.as_f64().filter(|f| *f != 0.0).unwrap_or(1.0)),
                };
            }
            (K::Emptied, Value::Array(items)) => items.clear(),
            (K::Grown, Value::Array(items)) => {
                let fill = items.last().cloned().unwrap_or(Value::Null);
                items.resize((items.len() * 2 + 1).max(9), fill);
            }
            (K::Emptied, Value::Object(members)) => members.clear(),
            (K::UnknownMember, Value::Object(members)) => {
                members.insert(UNKNOWN_MEMBER.to_owned(), Value::from(1));
            }
            (K::Nulled, _) => *target = Value::Null,
            (K::Nested, _) => {
                let mut value = target.take();
                for _ in 0..NESTING {
                    value = Value::Array(vec![value]);
                }
                *target = value;
            }
            // Retyped, and any kind that does not fit the value it landed on.
            (_, _) => {
                *target = match target {
                    Value::String(_) => Value::from(1),
                    Value::Number(_) => Value::from("1"),
                    Value::Bool(_) => Value::from("true"),
                    Value::Array(_) => Value::Object(serde_json::Map::new()),
                    Value::Object(_) => Value::Array(Vec::new()),
                    Value::Null => Value::from(0),
                };
            }
        }
    }
}

fn collect(value: &Value, pointer: String, out: &mut Vec<String>) {
    match value {
        Value::Object(members) => {
            for (key, child) in members {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                collect(child, format!("{pointer}/{escaped}"), out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                collect(child, format!("{pointer}/{index}"), out);
            }
        }
        _ => {}
    }
    out.push(pointer);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::v2_3_0::tokens::Token;

    #[test]
    fn a_mutation_always_changes_the_document_and_names_where() {
        for seed in 0..2_000 {
            let mut g = Generator::new(seed);
            let before = serde_json::to_value(g.next::<Token>()).unwrap();
            let mut after = before.clone();
            let mutation = g.mutate(&mut after);
            assert_ne!(after, before, "seed {seed}: {mutation:?}");
            match mutation.kind {
                MutationKind::Removed => assert!(after.pointer(&mutation.pointer).is_none(), "seed {seed}"),
                _ => assert!(after.pointer(&mutation.pointer).is_some(), "seed {seed}: {mutation:?}"),
            }
        }
    }

    #[test]
    fn every_kind_is_drawn_and_every_verdict_is_reached() {
        let mut kinds = BTreeSet::new();
        let (mut valid, mut invalid, mut undecodable) = (0, 0, 0);
        for seed in 0..2_000 {
            let hostile = Generator::new(seed).hostile::<crate::v2_3_0::locations::Location>();
            kinds.insert(hostile.mutation.kind);
            match hostile.verdict {
                Verdict::Valid => valid += 1,
                Verdict::Invalid(_) => invalid += 1,
                Verdict::Undecodable(_) => undecodable += 1,
            }
        }
        assert_eq!(kinds.len(), 12, "{kinds:?}");
        assert!(valid > 0 && invalid > 0 && undecodable > 0, "{valid} {invalid} {undecodable}");
    }

    #[test]
    fn a_seed_fixes_the_mutation() {
        let draw = |seed| Generator::new(seed).hostile::<Token>();
        assert_eq!(draw(3), draw(3));
    }

    #[test]
    fn a_removed_required_member_is_undecodable_and_an_unknown_one_is_valid() {
        let token = serde_json::to_value(Generator::new(1).next::<Token>()).unwrap();
        let mut without = token.clone();
        without.as_object_mut().unwrap().remove("uid");
        assert!(matches!(Verdict::of::<Token>(&without), Verdict::Undecodable(_)));
        let mut with = token;
        with[UNKNOWN_MEMBER] = Value::from(1);
        assert_eq!(Verdict::of::<Token>(&with), Verdict::Valid);
    }

    /// The edge reads whatever a partner sends: a broken document is refused or translated, in
    /// every version, and never takes the process down.
    #[test]
    fn a_hostile_document_of_any_version_crosses_or_is_refused_without_a_panic() {
        use crate::convert::legacy::Parties;
        use crate::convert::wire::ObjectKind;
        use crate::{CANONICAL_VERSION, VersionNumber, v2_2_1};

        let parties = Parties::emsp(crate::testkit::test_msp()).with_peer(crate::testkit::test_cpo());
        let cross = |kind: ObjectKind, from: &VersionNumber, hostile: Hostile| {
            let _ = kind.bridge_with(from, &CANONICAL_VERSION, hostile.document.clone(), Some(&parties));
            let _ = kind.bridge_with(&CANONICAL_VERSION, from, hostile.document.clone(), Some(&parties));
            let _ = kind.patch(from, &CANONICAL_VERSION, hostile.document);
        };
        for seed in 0..2_000 {
            let mut g = Generator::new(seed);
            let old = &VersionNumber::V2_2_1;
            cross(ObjectKind::Location, old, g.hostile::<v2_2_1::locations::Location>());
            cross(ObjectKind::Session, old, g.hostile::<v2_2_1::sessions::Session>());
            cross(ObjectKind::Cdr, old, g.hostile::<v2_2_1::cdrs::Cdr>());
            cross(ObjectKind::Tariff, old, g.hostile::<v2_2_1::tariffs::Tariff>());
            cross(ObjectKind::Token, old, g.hostile::<v2_2_1::tokens::Token>());
            #[cfg(feature = "v2_1_1")]
            {
                use crate::v2_1_1;
                let old = &VersionNumber::V2_1_1;
                cross(ObjectKind::Location, old, g.hostile::<v2_1_1::locations::Location>());
                cross(ObjectKind::Session, old, g.hostile::<v2_1_1::sessions::Session>());
                cross(ObjectKind::Cdr, old, g.hostile::<v2_1_1::cdrs::Cdr>());
                cross(ObjectKind::Tariff, old, g.hostile::<v2_1_1::tariffs::Tariff>());
                cross(ObjectKind::Token, old, g.hostile::<v2_1_1::tokens::Token>());
            }
        }
    }
}
