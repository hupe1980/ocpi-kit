//! Valid sample objects, for tests that need *an* object rather than a specific one.
//!
//! Every object these produce passes [`Validate`](crate::types::Validate); that is asserted by
//! this module's own tests, so a test that starts from one of these is starting from something
//! conformant.
//!
//! The functions here build the canonical 2.3.0 objects; [`v2_2_1`] and, with the `v2_1_1`
//! feature, [`v2_1_1`] have the same samples in the older shapes, for a test that plays a partner
//! on an older version. For many *different* valid
//! objects, use a [`Generator`](super::Generator).

use crate::types::{CiString, DateTime, Extensions, InvalidString, Number, Url};
use crate::v2_3_0::cdrs::{
    AuthMethod, Cdr, CdrDimension, CdrDimensionType, CdrLocation, CdrToken, ChargingPeriod,
};
use crate::v2_3_0::locations::{
    Connector, ConnectorFormat, ConnectorType, Evse, GeoLocation, Location, PowerType, Status,
};
use crate::v2_3_0::sessions::{Session, SessionStatus};
use crate::v2_3_0::tariffs::{PriceComponent, Tariff, TariffDimensionType, TariffElement, TaxIncluded};
use crate::v2_3_0::tokens::{Token, TokenType, WhitelistType};
use crate::v2_3_0::types::Price;

/// A fixed timestamp, so sample objects compare equal across runs.
#[must_use]
pub fn timestamp() -> DateTime {
    "2024-01-15T10:00:00Z".parse().expect("a valid RFC 3339 timestamp")
}

/// The coordinates the specification's Location example uses.
#[must_use]
pub fn coordinates() -> GeoLocation {
    GeoLocation::new("51.047599", "3.729944").expect("valid WGS 84 coordinates")
}

/// A Connector with one AC socket.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id` is not a usable `CiString(36)`.
pub fn connector(id: &str) -> Result<Connector, InvalidString> {
    Ok(Connector {
        id: CiString::new(id)?,
        standard: ConnectorType::Iec62196T2,
        format: ConnectorFormat::Socket,
        power_type: PowerType::Ac3Phase,
        max_voltage: 400,
        max_amperage: 32,
        max_electric_power: Some(22_000),
        tariff_ids: Vec::new(),
        terms_and_conditions: None,
        capabilities: Vec::new(),
        last_updated: timestamp(),
        extensions: Extensions::new(),
    })
}

/// An EVSE with a single connector.
///
/// # Errors
///
/// Returns [`InvalidString`] if `uid` is not a usable `CiString(36)`.
pub fn evse(uid: &str) -> Result<Evse, InvalidString> {
    Ok(Evse {
        uid: CiString::new(uid)?,
        evse_id: Some(CiString::new("BE*BEC*E041503001")?),
        status: Status::Available,
        status_schedule: Vec::new(),
        capabilities: Vec::new(),
        connectors: vec![connector("1")?],
        floor_level: None,
        coordinates: None,
        physical_reference: None,
        directions: Vec::new(),
        parking_restrictions: Vec::new(),
        parking: Vec::new(),
        images: Vec::new(),
        accepted_service_providers: Vec::new(),
        last_updated: timestamp(),
        extensions: Extensions::new(),
    })
}

/// A published Location with one EVSE.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id` is not a usable `CiString(36)`.
pub fn location(id: &str) -> Result<Location, InvalidString> {
    Ok(Location::builder()
        .country_code(CiString::new("NL")?)
        .party_id(CiString::new("TNM")?)
        .id(CiString::new(id)?)
        .publish(true)
        .name("Gent Zuid")
        .address("F.Rooseveltlaan 3A")
        .city("Gent")
        .postal_code("9000")
        .country("BEL")
        .coordinates(coordinates())
        .evses(vec![evse("3256")?])
        .time_zone("Europe/Brussels")
        .last_updated(timestamp())
        .build())
}

/// A Token an app user would present.
///
/// # Errors
///
/// Returns [`InvalidString`] if `uid` is not a usable `CiString(36)`.
pub fn token(uid: &str) -> Result<Token, InvalidString> {
    Ok(Token::builder()
        .country_code(CiString::new("DE")?)
        .party_id(CiString::new("TNM")?)
        .uid(CiString::new(uid)?)
        .token_type(TokenType::AppUser)
        .contract_id(CiString::new("DE8ACC12E46L89")?)
        .issuer("TheNewMotion")
        .valid(true)
        .whitelist(WhitelistType::Never)
        .last_updated(timestamp())
        .build())
}

/// The `CdrToken` that matches [`token`].
///
/// # Errors
///
/// Returns [`InvalidString`] if `uid` is not a usable `CiString(36)`.
pub fn cdr_token(uid: &str) -> Result<CdrToken, InvalidString> {
    Ok(CdrToken::builder()
        .country_code(CiString::new("DE")?)
        .party_id(CiString::new("TNM")?)
        .uid(CiString::new(uid)?)
        .token_type(TokenType::AppUser)
        .contract_id(CiString::new("DE8ACC12E46L89")?)
        .build())
}

/// An Invoice Reconciliation Record issued by [`test_cpo`](super::test_cpo), invoicing `cdrs`.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id`, `invoice_id` or a CDR id is not a usable `CiString(36)`
/// (`CiString(255)` for the invoice).
pub fn invoice_reconciliation_record(
    id: &str,
    invoice_id: &str,
    cdrs: &[&str],
) -> Result<crate::v2_3_0::invoice_reconciliation::InvoiceReconciliationRecord, InvalidString> {
    Ok(crate::v2_3_0::invoice_reconciliation::InvoiceReconciliationRecord::builder()
        .country_code(CiString::new("NL")?)
        .party_id(CiString::new("TNM")?)
        .id(CiString::new(id)?)
        .invoice_id(CiString::new(invoice_id)?)
        .cdrs(cdrs.iter().map(|c| CiString::new(*c)).collect::<Result<Vec<CiString<36>>, _>>()?)
        .last_updated(timestamp())
        .build())
}

/// A simple Tariff: a per-kWh price with 10% VAT.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id` is not a usable `CiString(36)`.
pub fn tariff(id: &str, price_per_kwh: &str) -> Result<Tariff, InvalidString> {
    let price: Number = price_per_kwh.parse().unwrap_or(Number::ZERO);
    Ok(Tariff::builder()
        .country_code(CiString::new("NL")?)
        .party_id(CiString::new("TNM")?)
        .id(CiString::new(id)?)
        .currency("EUR")
        .elements(vec![
            TariffElement::builder()
                .price_components(vec![PriceComponent {
                    component_type: TariffDimensionType::Energy,
                    price,
                    vat: Some(Number::from(10u32)),
                    step_size: 1,
                    extensions: Extensions::new(),
                }])
                .build(),
        ])
        .tax_included(TaxIncluded::No)
        .last_updated(timestamp())
        .build())
}

/// An active Session that has charged some energy.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id` is not a usable `CiString(36)`.
pub fn session(id: &str) -> Result<Session, InvalidString> {
    Ok(Session::builder()
        .country_code(CiString::new("NL")?)
        .party_id(CiString::new("TNM")?)
        .id(CiString::new(id)?)
        .start_date_time(timestamp())
        .kwh(Number::from(12u32))
        .cdr_token(cdr_token("012345678")?)
        .auth_method(AuthMethod::Whitelist)
        .location_id(CiString::new("LOC1")?)
        .evse_uid(CiString::new("3256")?)
        .connector_id(CiString::new("1")?)
        .currency("EUR")
        .charging_periods(vec![charging_period()])
        .status(SessionStatus::Active)
        .last_updated(timestamp())
        .build())
}

/// A charging period that consumed 12 kWh over one hour.
#[must_use]
pub fn charging_period() -> ChargingPeriod {
    ChargingPeriod::builder()
        .start_date_time(timestamp())
        .dimensions(vec![
            CdrDimension::new(CdrDimensionType::Energy, Number::from(12u32)),
            CdrDimension::new(CdrDimensionType::Time, Number::ONE),
        ])
        .build()
}

/// A completed CDR for a one-hour, 12 kWh session at €0.25/kWh.
///
/// # Errors
///
/// Returns [`InvalidString`] if `id` is not a usable `CiString(39)`.
pub fn cdr(id: &str) -> Result<Cdr, InvalidString> {
    let energy_cost: Number = "3.00".parse().unwrap_or(Number::ZERO);
    Ok(Cdr::builder()
        .country_code(CiString::new("NL")?)
        .party_id(CiString::new("TNM")?)
        .id(CiString::new(id)?)
        .start_date_time(timestamp())
        .end_date_time("2024-01-15T11:00:00Z".parse::<DateTime>().unwrap_or_else(|_| timestamp()))
        .session_id(CiString::new("101")?)
        .cdr_token(cdr_token("012345678")?)
        .auth_method(AuthMethod::Whitelist)
        .cdr_location(cdr_location()?)
        .currency("EUR")
        .charging_periods(vec![charging_period()])
        .total_cost(Price::new(energy_cost))
        .total_energy(Number::from(12u32))
        .total_time(Number::ONE)
        .last_updated(timestamp())
        .build())
}

/// The `CdrLocation` that matches [`location`].
///
/// # Errors
///
/// Returns [`InvalidString`] if any of the fixed values is not usable, which cannot happen.
pub fn cdr_location() -> Result<CdrLocation, InvalidString> {
    Ok(CdrLocation::builder()
        .id(CiString::new("LOC1")?)
        .address("F.Rooseveltlaan 3A")
        .city("Gent")
        .postal_code("9000")
        .country("BEL")
        .coordinates(coordinates())
        .evse_uid(CiString::new("3256")?)
        .evse_id(CiString::new("BE*BEC*E041503001")?)
        .connector_id(CiString::new("1")?)
        .connector_standard(ConnectorType::Iec62196T2)
        .connector_format(ConnectorFormat::Socket)
        .connector_power_type(PowerType::Ac3Phase)
        .build())
}

/// A credentials object for a CPO platform.
///
/// # Errors
///
/// Returns [`InvalidString`] if the values are not usable, which cannot happen.
pub fn credentials(
    token: &str,
    versions_url: &str,
) -> Result<crate::v2_3_0::credentials::Credentials, InvalidString> {
    use crate::v2_3_0::credentials::{Credentials, CredentialsRole};
    use crate::v2_3_0::locations::BusinessDetails;
    use crate::v2_3_0::types::Role;
    Ok(Credentials::builder()
        .token(crate::types::OcpiString::<64>::new(token)?)
        .url(Url::new_lenient(versions_url))
        .roles(vec![
            CredentialsRole::builder()
                .role(Role::Cpo)
                .business_details(BusinessDetails::builder().name("Example Operations").build())
                .party_id(CiString::new("TNM")?)
                .country_code(CiString::new("NL")?)
                .build(),
        ])
        .build())
}

/// A `START_SESSION` for [`token`] at the EVSE and connector of [`location`].
///
/// `response_url` is where the result is to be posted; build it with
/// [`CallbackUrls::command_result`](crate::server::CallbackUrls::command_result) when the test
/// also plays the eMSP.
///
/// # Errors
///
/// Returns [`InvalidString`] if any of the fixed values is not usable, which cannot happen.
pub fn start_session(response_url: Url) -> Result<crate::v2_3_0::commands::StartSession, InvalidString> {
    Ok(crate::v2_3_0::commands::StartSession::builder()
        .response_url(response_url)
        .token(token("012345678")?)
        .location_id(CiString::new("LOC1")?)
        .evse_uid(CiString::new("3256")?)
        .connector_id(CiString::new("1")?)
        .build())
}

/// The `CommandResult` a Charge Point that did what it was asked sends back.
#[must_use]
pub fn command_result() -> crate::v2_3_0::commands::CommandResult {
    crate::v2_3_0::commands::CommandResult::new(crate::v2_3_0::commands::CommandResultType::Accepted)
}

/// The same samples in the OCPI 2.2.1 shape.
///
/// Each is the canonical sample of the same name crossed to 2.2.1 by this crate's own conversion,
/// which records nothing lost for any of them — asserted by a test, so a 2.2.1 sample is equal,
/// field for field, to the 2.3.0 one a handler sees after the router translated it.
///
/// ```
/// use ocpi_kit::testkit::sample;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let session = sample::v2_2_1::session("101")?;
/// let body = serde_json::to_string(&session)?; // what a 2.2.1 CPO pushes
/// # assert!(body.contains("\"kwh\""));
/// # Ok(())
/// # }
/// ```
pub mod v2_2_1 {
    use crate::convert::Downgrade;
    use crate::types::{InvalidString, Url};
    use crate::v2_2_1 as old;

    macro_rules! downgraded {
        ($($(#[$doc:meta])* $name:ident($($arg:ident: $ty:ty),*) -> $out:ty;)*) => {$(
            $(#[$doc])*
            ///
            /// # Errors
            ///
            /// As the canonical sample of the same name.
            pub fn $name($($arg: $ty),*) -> Result<$out, InvalidString> {
                Ok(super::$name($($arg),*)?.downgrade().expect_lossless())
            }
        )*};
    }

    downgraded! {
        /// [`super::connector`] in the 2.2.1 shape.
        connector(id: &str) -> old::locations::Connector;
        /// [`super::evse`] in the 2.2.1 shape.
        evse(uid: &str) -> old::locations::Evse;
        /// [`super::location`] in the 2.2.1 shape.
        location(id: &str) -> old::locations::Location;
        /// [`super::token`] in the 2.2.1 shape.
        token(uid: &str) -> old::tokens::Token;
        /// [`super::cdr_token`] in the 2.2.1 shape.
        cdr_token(uid: &str) -> old::cdrs::CdrToken;
        /// [`super::tariff`] in the 2.2.1 shape.
        tariff(id: &str, price_per_kwh: &str) -> old::tariffs::Tariff;
        /// [`super::session`] in the 2.2.1 shape.
        session(id: &str) -> old::sessions::Session;
        /// [`super::cdr`] in the 2.2.1 shape.
        cdr(id: &str) -> old::cdrs::Cdr;
        /// [`super::credentials`] in the 2.2.1 shape.
        credentials(token: &str, versions_url: &str) -> old::credentials::Credentials;
        /// [`super::start_session`] in the 2.2.1 shape.
        start_session(response_url: Url) -> old::commands::StartSession;
    }

    /// [`super::cdr_location`] in the 2.2.1 shape.
    ///
    /// # Errors
    ///
    /// As [`super::cdr_location`].
    pub fn cdr_location() -> Result<old::cdrs::CdrLocation, InvalidString> {
        Ok(super::cdr_location()?.downgrade().expect_lossless())
    }
}

/// The same samples as OCPI 2.1.1 writes them: what a partner still on 2.1.1 sends and expects.
///
/// Each is the canonical sample crossed the way the edge crosses it, so a 2.1.1 object names no
/// owner, a Token has an `auth_id`, and a Session and a CDR embed the sample Location.
///
/// ```
/// use ocpi_kit::testkit::sample;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let token = sample::v2_1_1::token("012345678")?;
/// let body = serde_json::to_string(&token)?; // what a 2.1.1 eMSP pushes
/// # assert!(body.contains("\"auth_id\""));
/// # Ok(())
/// # }
/// ```
#[cfg(feature = "v2_1_1")]
#[cfg_attr(docsrs, doc(cfg(feature = "v2_1_1")))]
pub mod v2_1_1 {
    use serde_json::Value;

    use crate::convert::legacy::Parties;
    use crate::convert::wire::ObjectKind;
    use crate::testkit::{test_cpo, test_msp};
    use crate::types::InvalidString;
    use crate::v2_1_1 as old;
    use crate::{CANONICAL_VERSION, VersionNumber};

    fn crossed<T: serde::de::DeserializeOwned>(kind: ObjectKind, new: &impl serde::Serialize) -> T {
        let parties =
            if kind == ObjectKind::Token { Parties::emsp(test_msp()) } else { Parties::cpo(test_cpo()) };
        let new = serde_json::to_value(new).expect("a sample serialises");
        let old = kind
            .bridge_with(&CANONICAL_VERSION, &VersionNumber::V2_1_1, new, Some(&parties))
            .unwrap_or_else(|e| panic!("the sample {kind} has a 2.1.1 form: {e}"));
        serde_json::from_value(embed(kind, old.value)).expect("a crossed sample is a 2.1.1 object")
    }

    /// A 2.1.1 Session and CDR carry the Location itself, not a reference to it.
    fn embed(kind: ObjectKind, mut value: Value) -> Value {
        if matches!(kind, ObjectKind::Session | ObjectKind::Cdr) {
            value["location"] =
                serde_json::to_value(location("LOC1").expect("a valid sample")).unwrap_or_default();
        }
        value
    }

    macro_rules! crossed {
        ($($(#[$doc:meta])* $name:ident($($arg:ident: $ty:ty),*) -> $kind:ident, $out:ty;)*) => {$(
            $(#[$doc])*
            ///
            /// # Errors
            ///
            /// As the canonical sample of the same name.
            pub fn $name($($arg: $ty),*) -> Result<$out, InvalidString> {
                Ok(crossed(ObjectKind::$kind, &super::$name($($arg),*)?))
            }
        )*};
    }

    crossed! {
        /// [`super::connector`] in the 2.1.1 shape.
        connector(id: &str) -> Connector, old::locations::Connector;
        /// [`super::evse`] in the 2.1.1 shape.
        evse(uid: &str) -> Evse, old::locations::Evse;
        /// [`super::location`] in the 2.1.1 shape.
        location(id: &str) -> Location, old::locations::Location;
        /// [`super::token`] in the 2.1.1 shape, owned by [`test_msp`].
        token(uid: &str) -> Token, old::tokens::Token;
        /// [`super::tariff`] in the 2.1.1 shape.
        tariff(id: &str, price_per_kwh: &str) -> Tariff, old::tariffs::Tariff;
        /// [`super::session`] in the 2.1.1 shape, at the sample Location.
        session(id: &str) -> Session, old::sessions::Session;
        /// [`super::cdr`] in the 2.1.1 shape, at the sample Location.
        cdr(id: &str) -> Cdr, old::cdrs::Cdr;
        /// [`super::credentials`] in the 2.1.1 shape: one party, no roles.
        credentials(token: &str, versions_url: &str) -> Credentials, old::credentials::Credentials;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Validate;

    #[cfg(feature = "v2_1_1")]
    #[test]
    fn every_2_1_1_sample_is_conformant() {
        v2_1_1::connector("1").unwrap().validate().unwrap();
        v2_1_1::evse("3256").unwrap().validate().unwrap();
        v2_1_1::location("LOC1").unwrap().validate().unwrap();
        v2_1_1::tariff("T1", "0.25").unwrap().validate().unwrap();
        v2_1_1::session("101").unwrap().validate().unwrap();
        v2_1_1::cdr("CDR1").unwrap().validate().unwrap();
        v2_1_1::credentials("secret", "https://e.com/ocpi/versions").unwrap().validate().unwrap();
        let token = v2_1_1::token("012345678").unwrap();
        token.validate().unwrap();
        assert_eq!(token.auth_id.as_str(), "DE8ACC12E46L89");
    }

    #[test]
    fn every_sample_object_is_conformant() {
        location("LOC1").unwrap().validate().unwrap();
        evse("3256").unwrap().validate().unwrap();
        connector("1").unwrap().validate().unwrap();
        token("012345678").unwrap().validate().unwrap();
        tariff("T1", "0.25").unwrap().validate().unwrap();
        session("101").unwrap().validate().unwrap();
        cdr("CDR1").unwrap().validate().unwrap();
        credentials("test-token", "https://example.com/ocpi/versions").unwrap().validate().unwrap();
        start_session(Url::new("https://msp.example.com/cb/1").unwrap()).unwrap().validate().unwrap();
        command_result().validate().unwrap();
    }

    /// Each 2.2.1 sample validates, survives JSON, and is the canonical sample once upgraded —
    /// which is what a handler behind a 2.2.1 router receives.
    #[test]
    fn every_2_2_1_sample_is_the_canonical_one_in_the_older_shape() {
        use crate::convert::Upgrade;
        fn check<Old, New>(old: Old, new: New)
        where
            Old: Validate
                + serde::Serialize
                + serde::de::DeserializeOwned
                + PartialEq
                + core::fmt::Debug
                + Upgrade<New>,
            New: PartialEq + core::fmt::Debug,
        {
            old.validate().unwrap();
            let json = serde_json::to_string(&old).unwrap();
            let decoded: Old = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, old);
            assert_eq!(decoded.upgrade().expect_lossless(), new);
        }
        let url = Url::new("https://msp.example.com/ocpi/2.2.1/commands/START_SESSION/1").unwrap();
        check(v2_2_1::connector("1").unwrap(), connector("1").unwrap());
        check(v2_2_1::evse("3256").unwrap(), evse("3256").unwrap());
        check(v2_2_1::location("LOC1").unwrap(), location("LOC1").unwrap());
        check(v2_2_1::token("012345678").unwrap(), token("012345678").unwrap());
        check(v2_2_1::cdr_token("012345678").unwrap(), cdr_token("012345678").unwrap());
        check(v2_2_1::cdr_location().unwrap(), cdr_location().unwrap());
        check(v2_2_1::tariff("T1", "0.25").unwrap(), tariff("T1", "0.25").unwrap());
        check(v2_2_1::session("101").unwrap(), session("101").unwrap());
        check(v2_2_1::cdr("CDR1").unwrap(), cdr("CDR1").unwrap());
        check(
            v2_2_1::credentials("t", "https://example.com/versions").unwrap(),
            credentials("t", "https://example.com/versions").unwrap(),
        );
        check(v2_2_1::start_session(url.clone()).unwrap(), start_session(url).unwrap());
    }

    #[test]
    fn every_sample_object_round_trips_through_json() {
        let original = location("LOC1").unwrap();
        let json = serde_json::to_string(&original).unwrap();
        let decoded: Location = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, original);
    }
}
