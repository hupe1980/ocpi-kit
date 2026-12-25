//! Many different valid objects from one seed.
//!
//! [`sample`](super::sample) gives *an* object; a [`Generator`] gives as many *different* ones as
//! a property test, a load test or a fuzz seeder asks for. Every object it draws passes
//! [`Validate`](crate::types::Validate), survives JSON, and — in its 2.2.1 form — crosses to the
//! canonical model and back without loss; that is asserted over thousands of seeds by this
//! module's tests.
//!
//! ```
//! use ocpi_kit::testkit::Generator;
//! use ocpi_kit::types::Validate;
//! use ocpi_kit::{v2_2_1, v2_3_0};
//!
//! let mut generator = Generator::new(7);
//! let session: v2_3_0::sessions::Session = generator.next();
//! let older: v2_2_1::cdrs::Cdr = generator.next();
//! session.validate().unwrap();
//! older.validate().unwrap();
//!
//! // The same seed draws the same objects, on every platform and in every release of this
//! // generator's algorithm.
//! assert_eq!(Generator::new(7).next::<v2_3_0::sessions::Session>(), session);
//! ```
//!
//! It is deterministic and dependency-free: the state is one `u64` advanced by SplitMix64. It
//! varies identifiers, parties, quantities, times, statuses and the number of EVSEs, connectors
//! and charging periods; it does not try every optional field. For a valid object broken in one
//! place, see [`Generator::hostile`].

use crate::convert::Downgrade;
use crate::types::{CiString, DateTime, Number};
use crate::v2_3_0::cdrs::{AuthMethod, Cdr, CdrDimension, CdrDimensionType, ChargingPeriod};
use crate::v2_3_0::locations::{GeoLocation, Location, PowerType, Status};
use crate::v2_3_0::sessions::{Session, SessionStatus};
use crate::v2_3_0::tariffs::{Tariff, TariffDimensionType};
use crate::v2_3_0::tokens::{Token, TokenType, WhitelistType};
use crate::v2_3_0::types::Price;

use super::sample;

/// A deterministic source of valid OCPI objects.
///
/// Draw with [`next`](Self::next), naming the type: every [`Generate`] type, in each version this
/// build models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generator {
    state: u64,
}

/// An object a [`Generator`] can draw.
///
/// Implemented for the Location, Session, CDR, Tariff and Token of OCPI 2.3.0, 2.2.1 and (with the
/// `v2_1_1` feature) 2.1.1. An older object is the 2.3.0 one drawn from the same state, crossed
/// to the older shape.
pub trait Generate: Sized {
    /// Draws one value, advancing `generator`.
    fn generate(generator: &mut Generator) -> Self;
}

/// `(country_code, party_id)` pairs every object is owned by.
const PARTIES: [(&str, &str); 5] =
    [("NL", "TNM"), ("DE", "ABC"), ("BE", "BEC"), ("FR", "EVB"), ("AT", "VER")];
/// 2020-01-01T00:00:00Z.
const EPOCH: i64 = 1_577_836_800;
/// Ten years of seconds: every drawn timestamp is in 2020–2029.
const SPAN: u64 = 315_360_000;
const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

impl Generator {
    /// A generator whose draws are fixed by `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Draws a `T`.
    #[must_use]
    #[allow(clippy::should_implement_trait)] // not an iterator: every call names its own type
    pub fn next<T: Generate>(&mut self) -> T {
        T::generate(self)
    }

    /// SplitMix64: one addition, three xor-shift-multiplies.
    fn u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `0..n`; the modulo bias is irrelevant for test data.
    fn below(&mut self, n: u64) -> u64 {
        self.u64() % n
    }

    /// A value in `low..=high`.
    fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.below(high - low + 1)
    }

    pub(super) fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        // Every list passed here is a non-empty constant.
        let at = usize::try_from(self.below(items.len() as u64)).unwrap_or(0);
        items[at].clone()
    }

    fn chance(&mut self) -> bool {
        self.below(2) == 0
    }

    /// An identifier of `[A-Z0-9]`, 1 to `max` characters.
    fn id(&mut self, max: u64) -> String {
        let len = self.between(1, max);
        (0..len).map(|_| char::from(self.pick(ALPHABET))).collect()
    }

    fn timestamp(&mut self) -> DateTime {
        let offset = i64::try_from(self.below(SPAN)).unwrap_or(0);
        DateTime::from_unix_timestamp(EPOCH + offset).unwrap_or_else(|_| sample::timestamp())
    }

    fn after(at: DateTime, seconds: u64) -> DateTime {
        let seconds = i64::try_from(seconds).unwrap_or(0);
        DateTime::from_unix_timestamp(at.unix_timestamp() + seconds).unwrap_or(at)
    }

    /// A decimal in `0..=max_units` with `scale` digits after the point, e.g. `37.250`.
    fn decimal(&mut self, max_units: u64, scale: u32) -> Number {
        let factor = 10u64.pow(scale);
        let raw = self.below(max_units * factor + 1);
        let text = format!("{}.{:0width$}", raw / factor, raw % factor, width = scale as usize);
        text.parse().unwrap_or(Number::ZERO)
    }

    /// `seconds` as hours with four decimals, truncated — exact, no float.
    fn hours(seconds: u64) -> Number {
        let ten_thousandths = seconds * 10_000 / 3600;
        format!("{}.{:04}", ten_thousandths / 10_000, ten_thousandths % 10_000)
            .parse()
            .unwrap_or(Number::ZERO)
    }

    fn party(&mut self) -> (CiString<2>, CiString<3>) {
        let (country, party) = self.pick(&PARTIES);
        (CiString::new_lenient(country), CiString::new_lenient(party))
    }

    /// A latitude/longitude pair with six decimals, inside the WGS 84 ranges.
    fn coordinates(&mut self) -> GeoLocation {
        let mut degrees = |max: u64| {
            let micro = self.below(max * 1_000_000);
            let sign = if self.chance() { "-" } else { "" };
            format!("{sign}{}.{:06}", micro / 1_000_000, micro % 1_000_000)
        };
        let (latitude, longitude) = (degrees(90), degrees(180));
        GeoLocation::new(latitude, longitude).unwrap_or_else(|_| sample::coordinates())
    }

    /// One to three charging periods inside `start..start + duration`, metering `energy` kWh in
    /// total over `duration` seconds.
    fn periods(&mut self, start: DateTime, duration: u64, energy: Number) -> Vec<ChargingPeriod> {
        let count = self.between(1, 3);
        let step = (duration / count).max(1);
        // All the energy in the first period keeps the sum exact without dividing a decimal.
        (0..count)
            .map(|i| {
                let energy = if i == 0 { energy } else { Number::ZERO };
                let hours = Self::hours(step);
                ChargingPeriod::builder()
                    .start_date_time(Self::after(start, i * step))
                    .dimensions(vec![
                        CdrDimension::new(CdrDimensionType::Energy, energy),
                        CdrDimension::new(CdrDimensionType::Time, hours),
                    ])
                    .build()
            })
            .collect()
    }
}

impl Generate for Location {
    fn generate(g: &mut Generator) -> Self {
        let id = g.id(36);
        let mut location = sample::location(&id).unwrap_or_else(|_| unreachable!("a 1–36 [A-Z0-9] id"));
        let (country_code, party_id) = g.party();
        let evses = g.between(1, 3);
        location.evses = (0..evses)
            .map(|i| {
                let uid = format!("{i}{}", g.id(20));
                let mut evse = sample::evse(&uid).unwrap_or_else(|_| unreachable!("a 2–21 character uid"));
                evse.evse_id = Some(CiString::new_lenient(format!("{country_code}*{party_id}*E{uid}")));
                evse.status = g.pick(&[
                    Status::Available,
                    Status::Blocked,
                    Status::Charging,
                    Status::OutOfOrder,
                    Status::Planned,
                    Status::Reserved,
                    Status::Unknown,
                ]);
                let connectors = g.between(1, 3);
                evse.connectors = (1..=connectors)
                    .map(|c| {
                        let mut connector =
                            sample::connector(&c.to_string()).unwrap_or_else(|_| unreachable!("1–3"));
                        connector.power_type =
                            g.pick(&[PowerType::Ac1Phase, PowerType::Ac3Phase, PowerType::Dc]);
                        connector.max_voltage = g.pick(&[230, 400, 500, 920]);
                        connector.max_amperage = g.pick(&[16, 32, 63, 125, 500]);
                        connector.max_electric_power =
                            Some(g.pick(&[3_700, 11_000, 22_000, 50_000, 150_000, 350_000]));
                        connector.last_updated = g.timestamp();
                        connector
                    })
                    .collect();
                evse.last_updated = g.timestamp();
                evse
            })
            .collect();
        location.country_code = country_code;
        location.party_id = party_id;
        location.publish = g.chance();
        location.coordinates = g.coordinates();
        location.last_updated = g.timestamp();
        location
    }
}

impl Generate for Token {
    fn generate(g: &mut Generator) -> Self {
        let uid = g.id(36);
        let mut token = sample::token(&uid).unwrap_or_else(|_| unreachable!("a 1–36 [A-Z0-9] uid"));
        let (country_code, party_id) = g.party();
        token.country_code = country_code;
        token.party_id = party_id;
        token.token_type =
            g.pick(&[TokenType::AdHocUser, TokenType::AppUser, TokenType::Other, TokenType::Rfid]);
        token.valid = g.chance();
        token.whitelist = g.pick(&[
            WhitelistType::Always,
            WhitelistType::Allowed,
            WhitelistType::AllowedOffline,
            WhitelistType::Never,
        ]);
        token.last_updated = g.timestamp();
        token
    }
}

impl Generate for Tariff {
    fn generate(g: &mut Generator) -> Self {
        let id = g.id(36);
        let price = g.decimal(1, 2);
        let mut tariff = sample::tariff(&id, "0").unwrap_or_else(|_| unreachable!("a 1–36 [A-Z0-9] id"));
        let (country_code, party_id) = g.party();
        tariff.country_code = country_code;
        tariff.party_id = party_id;
        tariff.currency = g.pick(&["EUR", "CHF", "GBP", "SEK"]).into();
        for element in &mut tariff.elements {
            for component in &mut element.price_components {
                component.component_type = g.pick(&[
                    TariffDimensionType::Energy,
                    TariffDimensionType::Flat,
                    TariffDimensionType::ParkingTime,
                    TariffDimensionType::Time,
                ]);
                component.price = price;
                component.vat = Some(Number::from(g.pick(&[0u32, 7, 10, 19, 21])));
                component.step_size = u32::try_from(g.pick(&[1u64, 60, 300, 900])).unwrap_or(1);
            }
        }
        tariff.last_updated = g.timestamp();
        tariff
    }
}

impl Generate for Session {
    fn generate(g: &mut Generator) -> Self {
        let id = g.id(36);
        let mut session = sample::session(&id).unwrap_or_else(|_| unreachable!("a 1–36 [A-Z0-9] id"));
        let (country_code, party_id) = g.party();
        let start = g.timestamp();
        let duration = g.between(60, 24 * 3600);
        let energy = g.decimal(200, 3);
        session.country_code = country_code;
        session.party_id = party_id;
        session.start_date_time = start;
        session.status = g.pick(&[
            SessionStatus::Active,
            SessionStatus::Completed,
            SessionStatus::Invalid,
            SessionStatus::Pending,
            SessionStatus::Reservation,
        ]);
        session.end_date_time =
            (session.status == SessionStatus::Completed).then(|| Generator::after(start, duration));
        session.kwh = energy;
        session.charging_periods = g.periods(start, duration, energy);
        session.auth_method = g.pick(&[AuthMethod::AuthRequest, AuthMethod::Command, AuthMethod::Whitelist]);
        session.last_updated = Generator::after(start, duration);
        session
    }
}

impl Generate for Cdr {
    fn generate(g: &mut Generator) -> Self {
        // A non-credit CDR id is at most 36 characters; the extra three are for credits.
        let id = g.id(36);
        let mut cdr = sample::cdr(&id).unwrap_or_else(|_| unreachable!("a 1–36 [A-Z0-9] id"));
        let (country_code, party_id) = g.party();
        let start = g.timestamp();
        let duration = g.between(60, 24 * 3600);
        let energy = g.decimal(200, 3);
        cdr.country_code = country_code;
        cdr.party_id = party_id;
        cdr.session_id = Some(CiString::new_lenient(g.id(36)));
        cdr.start_date_time = start;
        cdr.end_date_time = Generator::after(start, duration);
        cdr.charging_periods = g.periods(start, duration, energy);
        cdr.total_energy = energy;
        cdr.total_time = Generator::hours(duration);
        cdr.total_cost = Price::new(g.decimal(150, 2));
        cdr.auth_method = g.pick(&[AuthMethod::AuthRequest, AuthMethod::Command, AuthMethod::Whitelist]);
        cdr.last_updated = Generator::after(start, duration);
        cdr
    }
}

/// The 2.2.1 objects: the canonical draw, crossed to the older shape. Every drawn value is one
/// both versions carry, so the crossing loses nothing (asserted by the tests below).
macro_rules! downgraded {
    ($($new:ty => $old:ty),* $(,)?) => {$(
        impl Generate for $old {
            fn generate(g: &mut Generator) -> Self {
                g.next::<$new>().downgrade().expect_lossless()
            }
        }
    )*};
}

downgraded! {
    Location => crate::v2_2_1::locations::Location,
    Token => crate::v2_2_1::tokens::Token,
    Tariff => crate::v2_2_1::tariffs::Tariff,
    Session => crate::v2_2_1::sessions::Session,
    Cdr => crate::v2_2_1::cdrs::Cdr,
}

/// The 2.1.1 objects: the canonical draw, crossed to the 2.1.1 shape as the edge crosses it.
///
/// A 2.1.1 object names no owner, so the draw's party is lost on the way; a Session and a CDR
/// embed a drawn Location, as OCPI 2.1.1 has them.
#[cfg(feature = "v2_1_1")]
mod legacy {
    use serde_json::Value;

    use super::{Cdr, Generate, Generator, Location, Session, Tariff, Token};
    use crate::convert::legacy::Parties;
    use crate::convert::wire::ObjectKind;
    use crate::types::PartyRef;
    use crate::v2_1_1 as old;
    use crate::{CANONICAL_VERSION, VersionNumber};

    fn crossed<New: Generate + serde::Serialize>(g: &mut Generator, kind: ObjectKind) -> Value {
        let new = serde_json::to_value(g.next::<New>()).unwrap_or_default();
        let owner = new["country_code"].as_str().zip(new["party_id"].as_str());
        let owner = owner.and_then(|(country, party)| PartyRef::new(country, party).ok());
        let owner = owner.unwrap_or_else(crate::testkit::test_cpo);
        let parties = if kind == ObjectKind::Token { Parties::emsp(owner) } else { Parties::cpo(owner) };
        kind.bridge_with(&CANONICAL_VERSION, &VersionNumber::V2_1_1, new, Some(&parties))
            .unwrap_or_else(|e| panic!("a drawn {kind} has a 2.1.1 form: {e}"))
            .value
    }

    fn decoded<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap_or_else(|e| panic!("a crossed draw is a 2.1.1 object: {e}"))
    }

    macro_rules! legacy {
        ($($new:ty, $kind:ident => $old:ty),* $(,)?) => {$(
            impl Generate for $old {
                fn generate(g: &mut Generator) -> Self {
                    decoded(crossed::<$new>(g, ObjectKind::$kind))
                }
            }
        )*};
    }

    legacy! {
        Location, Location => old::locations::Location,
        Token, Token => old::tokens::Token,
        Tariff, Tariff => old::tariffs::Tariff,
    }

    impl Generate for old::sessions::Session {
        fn generate(g: &mut Generator) -> Self {
            let mut session = crossed::<Session>(g, ObjectKind::Session);
            session["location"] =
                serde_json::to_value(g.next::<old::locations::Location>()).unwrap_or_default();
            decoded(session)
        }
    }

    impl Generate for old::cdrs::Cdr {
        fn generate(g: &mut Generator) -> Self {
            let mut cdr = crossed::<Cdr>(g, ObjectKind::Cdr);
            cdr["location"] = serde_json::to_value(g.next::<old::locations::Location>()).unwrap_or_default();
            decoded(cdr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Upgrade;
    use crate::types::Validate;

    const SEEDS: u64 = 2_000;

    fn holds<New, Old>()
    where
        New: Generate
            + Validate
            + serde::Serialize
            + serde::de::DeserializeOwned
            + PartialEq
            + core::fmt::Debug,
        Old: Generate
            + Validate
            + serde::Serialize
            + serde::de::DeserializeOwned
            + PartialEq
            + core::fmt::Debug
            + Upgrade<New>,
    {
        for seed in (0..SEEDS).chain([u64::MAX, u64::MAX - 1]) {
            let new: New = Generator::new(seed).next();
            if let Err(e) = new.validate() {
                panic!("seed {seed}: {e}\n{new:#?}");
            }
            let json = serde_json::to_string(&new).unwrap();
            assert_eq!(serde_json::from_str::<New>(&json).unwrap(), new, "seed {seed}");

            let old: Old = Generator::new(seed).next();
            if let Err(e) = old.validate() {
                panic!("seed {seed} (2.2.1): {e}\n{old:#?}");
            }
            let json = serde_json::to_string(&old).unwrap();
            assert_eq!(serde_json::from_str::<Old>(&json).unwrap(), old, "seed {seed}");
            assert_eq!(old.upgrade().expect_lossless(), new, "seed {seed}: the 2.2.1 draw is the 2.3.0 one");
        }
    }

    #[test]
    fn every_location_is_valid_in_both_versions() {
        holds::<Location, crate::v2_2_1::locations::Location>();
    }

    #[test]
    fn every_token_is_valid_in_both_versions() {
        holds::<Token, crate::v2_2_1::tokens::Token>();
    }

    #[test]
    fn every_tariff_is_valid_in_both_versions() {
        holds::<Tariff, crate::v2_2_1::tariffs::Tariff>();
    }

    #[test]
    fn every_session_is_valid_in_both_versions() {
        holds::<Session, crate::v2_2_1::sessions::Session>();
    }

    #[test]
    fn every_cdr_is_valid_in_both_versions() {
        holds::<Cdr, crate::v2_2_1::cdrs::Cdr>();
    }

    #[cfg(feature = "v2_1_1")]
    #[test]
    fn every_2_1_1_draw_is_valid_and_crosses_back_to_the_canonical_model() {
        use crate::convert::legacy::Parties;
        use crate::convert::wire::ObjectKind;
        use crate::{CANONICAL_VERSION, VersionNumber, v2_1_1 as old};

        fn holds<T>(kind: ObjectKind)
        where
            T: Generate
                + Validate
                + serde::Serialize
                + serde::de::DeserializeOwned
                + PartialEq
                + core::fmt::Debug,
        {
            for seed in (0..SEEDS).chain([u64::MAX]) {
                let drawn: T = Generator::new(seed).next();
                if let Err(e) = drawn.validate() {
                    panic!("seed {seed}: {e}\n{drawn:#?}");
                }
                let json = serde_json::to_value(&drawn).unwrap();
                assert_eq!(serde_json::from_value::<T>(json.clone()).unwrap(), drawn, "seed {seed}");
                // As an eMSP reads what its CPO partner sent, and a CPO its eMSP partner's tokens.
                let (cpo, msp) = (crate::testkit::test_cpo(), crate::testkit::test_msp());
                let parties = if kind == ObjectKind::Token {
                    Parties::cpo(cpo).with_peer(msp)
                } else {
                    Parties::emsp(msp).with_peer(cpo)
                };
                kind.bridge_with(&VersionNumber::V2_1_1, &CANONICAL_VERSION, json, Some(&parties))
                    .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
            }
        }
        holds::<old::locations::Location>(ObjectKind::Location);
        holds::<old::tokens::Token>(ObjectKind::Token);
        holds::<old::tariffs::Tariff>(ObjectKind::Tariff);
        holds::<old::sessions::Session>(ObjectKind::Session);
        holds::<old::cdrs::Cdr>(ObjectKind::Cdr);
    }

    #[test]
    fn a_seed_fixes_the_sequence() {
        let draw = |seed| {
            let mut g = Generator::new(seed);
            (0..10).map(|_| g.next::<Session>()).collect::<Vec<_>>()
        };
        assert_eq!(draw(7), draw(7));
        assert_ne!(draw(7), draw(8));
    }

    /// Pinned values: a change to the algorithm changes what every seeded test downstream sees,
    /// so it has to be a deliberate, visible one.
    #[test]
    fn the_algorithm_is_pinned() {
        let mut g = Generator::new(0);
        assert_eq!(g.u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(g.u64(), 0x6E78_9E6A_A1B9_65F4);
    }

    #[test]
    fn draws_differ_across_seeds() {
        let ids: std::collections::HashSet<String> =
            (0..100).map(|seed| Generator::new(seed).next::<Location>().id.as_str().to_owned()).collect();
        assert!(ids.len() > 90, "only {} distinct ids in 100 seeds", ids.len());
        let evse_counts: std::collections::HashSet<usize> =
            (0..100).map(|seed| Generator::new(seed).next::<Location>().evses.len()).collect();
        assert_eq!(evse_counts.len(), 3);
    }
}
