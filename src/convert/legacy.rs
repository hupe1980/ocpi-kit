//! Carrying objects between OCPI 2.1.1 and OCPI 2.2.1.
//!
//! OCPI 2.1.1 leaves to the connection what later versions write into every object: who owns it.
//! A 2.1.1 `Location` has no `country_code` and `party_id`, and 2.1.1 `Credentials` name one party
//! and no role. So this crossing takes the connection's [`Parties`] as input, and without them it
//! is refused.
//!
//! The two versions are otherwise the same JSON with a list of differences, so the crossing is
//! written as that list, on [`serde_json::Value`]. [`ObjectKind::bridge`] decodes the document as
//! the typed 2.1.1 object before and after, and composes this step with the 2.2.1 ↔ 2.3.0 one.
//!
//! # What the account contains
//!
//! Going up, 2.1.1 lacks values the later model requires. Each one is **assumed** and reported as
//! a [`Loss`](super::Loss) whose reason starts with `assumed`:
//!
//! | Field | Assumed | Why |
//! |---|---|---|
//! | `Location.time_zone` | `UTC` | optional in 2.1.1, required from 2.2 |
//! | `cdr_token.uid`, `cdr_token.type` | `auth_id`, `OTHER` | a 2.1.1 Session and CDR name the contract, not the token |
//! | `cdr_location.evse_id` | the EVSE `uid` | optional on a 2.1.1 EVSE |
//! | `CommandResponse.timeout` | [`ASSUMED_COMMAND_TIMEOUT`] seconds | 2.1.1 has no timeout |
//! | `AuthorizationInfo.token` | a placeholder owned by the eMSP | 2.1.1 does not return the token |
//!
//! Going down, what 2.1.1 cannot hold is dropped and reported, and two objects are rebuilt: a CDR's
//! `cdr_location` and a Session's three ids each become a whole `Location` with the one EVSE and
//! connector used. Give the crossing that Location with [`Parties::at`] and the partner receives
//! the real one. Without it, what 2.1.1 requires and the object does not record is **assumed**, and
//! reported in the same words:
//!
//! | Object | Assumed without its Location |
//! |---|---|
//! | Session | an empty address, coordinates 0,0, EVSE status `UNKNOWN`, a connector of `IEC_62196_T2`, `SOCKET`, `AC_3_PHASE`, 1 V, 1 A |
//! | CDR | location type and EVSE status `UNKNOWN`, 1 V, 1 A |
//!
//! An `auth_method` or Session `status` 2.1.1
//! does not have is written as the nearest one it has. A `reservation_id` that is not an integer
//! has no 2.1.1 form and is refused.
//!
//! Spec: 2.1.1 §mod_locations, §mod_sessions, §mod_cdrs, §mod_tariffs, §mod_tokens, §mod_commands,
//! §credentials

#![cfg_attr(not(feature = "v2_1_1"), allow(dead_code))]

use serde_json::{Map, Value, json};

use crate::VersionNumber;
use crate::types::PartyRef;
use crate::v2_3_0::credentials::PartyRole;
use crate::v2_3_0::locations::Location;
use crate::v2_3_0::types::Role;

use super::wire::{BridgeError, ObjectKind};
use super::{Converted, Lossy};

/// The `timeout` written into a command response that came from a 2.1.1 CPO, in seconds.
///
/// OCPI 2.1.1 has no timeout: the eMSP waits for the asynchronous answer as long as it likes.
pub const ASSUMED_COMMAND_TIMEOUT: u32 = 30;

/// The `time_zone` written into a 2.1.1 `Location` that has none.
pub const ASSUMED_TIME_ZONE: &str = "UTC";

/// The `voltage` and `amperage` written for a connector whose rating is not known.
///
/// OCPI 2.1.1 requires both. A partner that validates refuses zero, and no real connector has a
/// rating of one, so nobody takes it for a measurement.
pub const ASSUMED_RATING: u32 = 1;

type Object = Map<String, Value>;
type Crossed = Result<Converted<Value>, BridgeError>;

/// Who is who on an OCPI 2.1.1 connection.
///
/// OCPI 2.1.1 knows two roles. The CPO owns Locations, Sessions, CDRs and Tariffs; the eMSP owns
/// Tokens. Neither is written into an object, so a crossing needs to be told.
///
/// ```
/// use ocpi_kit::convert::legacy::Parties;
/// use ocpi_kit::types::PartyRef;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // This party is the CPO NL-TNM; the 2.1.1 peer registered as DE-EMS.
/// let parties = Parties::cpo(PartyRef::new("NL", "TNM")?).with_peer(PartyRef::new("DE", "EMS")?);
/// assert_eq!(parties.emsp_party(), Some(&PartyRef::new("DE", "EMS")?));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parties {
    us: PartyRef,
    we_are_cpo: bool,
    peer: Option<PartyRef>,
    /// The Location in its canonical form; see [`Parties::at`].
    location: Option<Value>,
}

impl Parties {
    /// A connection on which this party is the CPO.
    #[must_use]
    pub const fn cpo(us: PartyRef) -> Self {
        Self { us, we_are_cpo: true, peer: None, location: None }
    }

    /// A connection on which this party is the eMSP.
    #[must_use]
    pub const fn emsp(us: PartyRef) -> Self {
        Self { us, we_are_cpo: false, peer: None, location: None }
    }

    /// A connection on which this party holds `role`, or `None` for a role 2.1.1 does not know.
    #[must_use]
    pub fn acting_as(role: &PartyRole) -> Option<Self> {
        match role.role {
            Role::Cpo => Some(Self::cpo(role.party.clone())),
            Role::Emsp => Some(Self::emsp(role.party.clone())),
            _ => None,
        }
    }

    /// Names the party at the other end, as its credentials gave it.
    ///
    /// Not needed for the credentials exchange itself, which is where it becomes known.
    #[must_use]
    pub fn with_peer(mut self, peer: PartyRef) -> Self {
        self.peer = Some(peer);
        self
    }

    /// Gives the crossing the Location a Session or CDR names.
    ///
    /// > *The location where this session took place, including only the relevant EVSE and
    /// > connector*
    ///
    /// OCPI 2.1.1 embeds the Location where later versions write its id. With it, a Session
    /// carries the real one, cut down to the EVSE and connector used, and a CDR the location type
    /// and the connector's rating, which a CDR does not record. An object that names another
    /// Location crosses as if none had been given.
    ///
    /// The client does this in
    /// [`put_session_at`](crate::client::SessionsReceiver::put_session_at) and
    /// [`post_at`](crate::client::CdrsClient::post_at).
    ///
    /// Spec: 2.1.1 §mod_sessions_session_object
    #[must_use]
    pub fn at(mut self, location: &Location) -> Self {
        self.location = serde_json::to_value(location).ok();
        self
    }

    /// This party and the role it holds on the connection.
    #[must_use]
    pub fn us(&self) -> PartyRole {
        PartyRole::new(self.us.clone(), if self.we_are_cpo { Role::Cpo } else { Role::Emsp })
    }

    /// The party at the other end, when it is known.
    #[must_use]
    pub const fn peer(&self) -> Option<&PartyRef> {
        self.peer.as_ref()
    }

    /// The CPO of the connection, when it is known.
    #[must_use]
    pub const fn cpo_party(&self) -> Option<&PartyRef> {
        if self.we_are_cpo { Some(&self.us) } else { self.peer.as_ref() }
    }

    /// The eMSP of the connection, when it is known.
    #[must_use]
    pub const fn emsp_party(&self) -> Option<&PartyRef> {
        if self.we_are_cpo { self.peer.as_ref() } else { Some(&self.us) }
    }

    const fn peer_role(&self) -> &'static str {
        if self.we_are_cpo { "EMSP" } else { "CPO" }
    }

    const fn our_role(&self) -> &'static str {
        if self.we_are_cpo { "CPO" } else { "EMSP" }
    }
}

/// One crossing in progress: the parties, the kind for error messages, and the account.
struct Crossing<'a> {
    kind: ObjectKind,
    parties: &'a Parties,
    lossy: Lossy,
}

impl Crossing<'_> {
    fn cpo(&self) -> Result<PartyRef, BridgeError> {
        self.parties.cpo_party().cloned().ok_or(BridgeError::PartiesRequired { kind: self.kind })
    }

    fn emsp(&self) -> Result<PartyRef, BridgeError> {
        self.parties.emsp_party().cloned().ok_or(BridgeError::PartiesRequired { kind: self.kind })
    }

    fn refuse(&self, pointer: &str, reason: impl Into<String>) -> BridgeError {
        BridgeError::Refused { kind: self.kind, pointer: pointer.to_owned(), reason: reason.into() }
    }

    fn lost(&mut self, pointer: impl Into<String>, reason: impl Into<String>) {
        self.lossy.record(pointer, reason);
    }

    /// Removes `field` and reports it when it was there.
    fn drop_field(&mut self, object: &mut Object, at: &str, field: &str) {
        if object.remove(field).is_some_and(|v| !v.is_null()) {
            self.lost(format!("{at}/{field}"), "not present in OCPI 2.1.1");
        }
    }

    /// Removes the owner fields, reporting an owner 2.1.1 could not imply.
    fn drop_owner(&mut self, object: &mut Object, at: &str, implied: Option<&PartyRef>) {
        let country = object.remove("country_code");
        let party = object.remove("party_id");
        let (Some(country), Some(party), Some(implied)) =
            (text(country.as_ref()), text(party.as_ref()), implied)
        else {
            return;
        };
        if !country.eq_ignore_ascii_case(implied.country_code.as_str())
            || !party.eq_ignore_ascii_case(implied.party_id.as_str())
        {
            self.lost(
                format!("{at}/party_id"),
                format!(
                    "the owner {country}-{party} is not the connection's party {implied}; OCPI 2.1.1 \
                     objects carry no owner"
                ),
            );
        }
    }
}

fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// The members of a JSON object literal.
fn fields(literal: Value) -> Object {
    match literal {
        Value::Object(object) => object,
        _ => Object::new(),
    }
}

fn set_owner(object: &mut Object, owner: &PartyRef) {
    object.insert("country_code".to_owned(), json!(owner.country_code.as_str()));
    object.insert("party_id".to_owned(), json!(owner.party_id.as_str()));
}

fn rename(object: &mut Object, from: &str, to: &str) {
    if let Some(value) = object.remove(from) {
        object.insert(to.to_owned(), value);
    }
}

fn objects<'a>(object: &'a mut Object, field: &str) -> impl Iterator<Item = (usize, &'a mut Object)> {
    object
        .get_mut(field)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, v)| v.as_object_mut().map(|o| (i, o)))
}

/// Translates a 2.1.1 document of `kind` into its 2.2.1 shape.
pub(crate) fn up(kind: ObjectKind, value: Value, parties: &Parties) -> Crossed {
    let Value::Object(mut object) = value else { return Ok(Converted::lossless(value)) };
    let mut crossing = Crossing { kind, parties, lossy: Lossy::none() };
    let c = &mut crossing;
    match kind {
        ObjectKind::Location => location_up(c, &mut object, "")?,
        ObjectKind::Evse => evse_up(&mut object),
        ObjectKind::Connector => connector_up(&mut object),
        ObjectKind::Session => session_up(c, &mut object)?,
        ObjectKind::Cdr => cdr_up(c, &mut object)?,
        ObjectKind::Tariff => tariff_up(c, &mut object)?,
        ObjectKind::Token => token_up(c, &mut object)?,
        ObjectKind::AuthorizationInfo => authorization_up(c, &mut object)?,
        ObjectKind::Credentials => credentials_up(c, &mut object),
        ObjectKind::StartSession => command_token_up(c, &mut object)?,
        ObjectKind::ReserveNow => {
            command_token_up(c, &mut object)?;
            if let Some(id) = object.get("reservation_id").and_then(Value::as_i64) {
                object.insert("reservation_id".to_owned(), json!(id.to_string()));
            }
        }
        ObjectKind::CommandResponse => command_response_up(c, &mut object),
        ObjectKind::CommandResult => command_result_up(&mut object),
        // Hub Client Info does not exist in OCPI 2.1.1.
        ObjectKind::ClientInfo => {
            return Err(BridgeError::Unsupported { from: VersionNumber::V2_1_1, to: VersionNumber::V2_2_1 });
        }
    }
    Ok(Converted::new(Value::Object(object), crossing.lossy))
}

/// Translates a 2.2.1 document of `kind` into its 2.1.1 shape.
pub(crate) fn down(kind: ObjectKind, value: Value, parties: &Parties) -> Crossed {
    let Value::Object(mut object) = value else { return Ok(Converted::lossless(value)) };
    let mut crossing = Crossing { kind, parties, lossy: Lossy::none() };
    let c = &mut crossing;
    match kind {
        ObjectKind::Location => location_down(c, &mut object, ""),
        ObjectKind::Evse => evse_down(c, &mut object, ""),
        ObjectKind::Connector => connector_down(c, &mut object, ""),
        ObjectKind::Session => session_down(c, &mut object)?,
        ObjectKind::Cdr => cdr_down(c, &mut object)?,
        ObjectKind::Tariff => tariff_down(c, &mut object, ""),
        ObjectKind::Token => token_down(c, &mut object, ""),
        ObjectKind::AuthorizationInfo => {
            c.drop_field(&mut object, "", "token");
            c.drop_field(&mut object, "", "authorization_reference");
        }
        ObjectKind::Credentials => credentials_down(c, &mut object)?,
        ObjectKind::StartSession => {
            command_token_down(c, &mut object);
            c.drop_field(&mut object, "", "connector_id");
        }
        ObjectKind::ReserveNow => {
            command_token_down(c, &mut object);
            let id = text(object.get("reservation_id")).and_then(|s| s.parse::<i64>().ok());
            let Some(id) = id else {
                return Err(c.refuse(
                    "/reservation_id",
                    "OCPI 2.1.1 takes an integer reservation id, and this one is not an integer",
                ));
            };
            object.insert("reservation_id".to_owned(), json!(id));
        }
        ObjectKind::CommandResponse => {
            // Always present from 2.2 on, and never in 2.1.1: dropping it is not news.
            object.remove("timeout");
            c.drop_field(&mut object, "", "message");
        }
        ObjectKind::CommandResult => command_result_down(c, &mut object),
        ObjectKind::ClientInfo => {
            return Err(BridgeError::Unsupported { from: VersionNumber::V2_2_1, to: VersionNumber::V2_1_1 });
        }
    }
    Ok(Converted::new(Value::Object(object), crossing.lossy))
}

// -------------------------------------------------------------------------------------------
// Locations
// -------------------------------------------------------------------------------------------

/// The `LocationType` values of 2.1.1 that are `ParkingType` values from 2.2 on.
const SHARED_PARKING_TYPES: [&str; 4] = ["ON_STREET", "PARKING_GARAGE", "UNDERGROUND_GARAGE", "PARKING_LOT"];

fn parking_type_up(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    let Some(value) = object.remove("type") else { return };
    match value.as_str() {
        Some(known) if SHARED_PARKING_TYPES.contains(&known) => {
            object.insert("parking_type".to_owned(), value);
        }
        // `UNKNOWN` says nothing, which is what an absent `parking_type` says.
        Some("UNKNOWN") | None => {}
        Some(other) => c.lost(format!("{at}/type"), format!("the location type {other} has no parking_type")),
    }
}

fn parking_type_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    let value = match object.remove("parking_type") {
        Some(value) if value.as_str().is_some_and(|v| SHARED_PARKING_TYPES.contains(&v)) => value,
        Some(Value::String(other)) => {
            c.lost(format!("{at}/parking_type"), format!("{other} is written as the location type OTHER"));
            json!("OTHER")
        }
        _ => json!("UNKNOWN"),
    };
    object.insert("type".to_owned(), value);
}

fn hours_up(object: &mut Object) {
    let Some(hours) = object.get_mut("opening_times").and_then(Value::as_object_mut) else { return };
    // In 2.1.1 the two are a choice; from 2.2 on `twentyfourseven` is required.
    if !hours.get("twentyfourseven").is_some_and(Value::is_boolean) {
        let regular = hours.get("regular_hours").and_then(Value::as_array).is_some_and(|h| !h.is_empty());
        hours.insert("twentyfourseven".to_owned(), json!(!regular));
    }
}

fn energy_mix(object: &mut Object, from: &str, to: &str) {
    if let Some(mix) = object.get_mut("energy_mix").and_then(Value::as_object_mut) {
        for (_, impact) in objects(mix, "environ_impact") {
            rename(impact, from, to);
        }
    }
}

fn location_up(c: &mut Crossing<'_>, object: &mut Object, at: &str) -> Result<(), BridgeError> {
    set_owner(object, &c.cpo()?);
    // Every 2.1.1 Location is shown to drivers; `publish` came with the means to withhold one.
    object.insert("publish".to_owned(), json!(true));
    parking_type_up(c, object, at);
    if text(object.get("time_zone")).is_none() {
        object.insert("time_zone".to_owned(), json!(ASSUMED_TIME_ZONE));
        c.lost(
            format!("{at}/time_zone"),
            format!("assumed {ASSUMED_TIME_ZONE}: the 2.1.1 Location gives no time zone"),
        );
    }
    hours_up(object);
    energy_mix(object, "source", "category");
    for (_, evse) in objects(object, "evses") {
        evse_up(evse);
    }
    Ok(())
}

fn location_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    c.drop_owner(object, at, c.parties.cpo_party());
    if object.remove("publish") == Some(json!(false)) {
        c.lost(
            format!("{at}/publish"),
            "publish was false; OCPI 2.1.1 has no way to withhold a Location from drivers",
        );
    }
    if object.remove("publish_allowed_to").is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
        c.lost(format!("{at}/publish_allowed_to"), "not present in OCPI 2.1.1");
    }
    c.drop_field(object, at, "state");
    parking_type_down(c, object, at);
    if text(object.get("postal_code")).is_none() {
        object.insert("postal_code".to_owned(), json!(""));
        c.lost(format!("{at}/postal_code"), "assumed empty: OCPI 2.1.1 requires a postal code");
    }
    energy_mix(object, "category", "source");
    for (i, evse) in objects(object, "evses") {
        evse_down(c, evse, &format!("{at}/evses/{i}"));
    }
}

fn evse_up(object: &mut Object) {
    for (_, connector) in objects(object, "connectors") {
        connector_up(connector);
    }
}

fn evse_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    for (i, connector) in objects(object, "connectors") {
        connector_down(c, connector, &format!("{at}/connectors/{i}"));
    }
}

fn connector_up(object: &mut Object) {
    rename(object, "voltage", "max_voltage");
    rename(object, "amperage", "max_amperage");
    if let Some(tariff) = object.remove("tariff_id").filter(|v| !v.is_null()) {
        object.insert("tariff_ids".to_owned(), json!([tariff]));
    }
}

fn connector_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    rename(object, "max_voltage", "voltage");
    rename(object, "max_amperage", "amperage");
    c.drop_field(object, at, "max_electric_power");
    if let Some(Value::Array(mut tariffs)) = object.remove("tariff_ids") {
        if tariffs.len() > 1 {
            c.lost(
                format!("{at}/tariff_ids"),
                format!("{} tariffs; OCPI 2.1.1 names one, the first was kept", tariffs.len()),
            );
        }
        if !tariffs.is_empty() {
            object.insert("tariff_id".to_owned(), tariffs.swap_remove(0));
        }
    }
}

// -------------------------------------------------------------------------------------------
// Tokens
// -------------------------------------------------------------------------------------------

fn token_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    set_owner(object, &c.emsp()?);
    rename(object, "auth_id", "contract_id");
    Ok(())
}

fn token_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    c.drop_owner(object, at, c.parties.emsp_party());
    rename(object, "contract_id", "auth_id");
    if let Some(kind) =
        text(object.get("type")).filter(|t| !matches!(*t, "RFID" | "OTHER")).map(str::to_owned)
    {
        object.insert("type".to_owned(), json!("OTHER"));
        c.lost(format!("{at}/type"), format!("the token type {kind} is written as OTHER"));
    }
    for field in ["group_id", "default_profile_type", "energy_contract"] {
        c.drop_field(object, at, field);
    }
}

fn command_token_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    match object.get_mut("token").and_then(Value::as_object_mut) {
        Some(token) => token_up(c, token),
        None => Ok(()),
    }
}

fn command_token_down(c: &mut Crossing<'_>, object: &mut Object) {
    if let Some(token) = object.get_mut("token").and_then(Value::as_object_mut) {
        token_down(c, token, "/token");
    }
    c.drop_field(object, "", "authorization_reference");
}

fn authorization_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    if object.get("token").is_some_and(Value::is_object) {
        return Ok(());
    }
    let emsp = c.emsp()?;
    let allowed = text(object.get("allowed")) == Some("ALLOWED");
    object.insert(
        "token".to_owned(),
        json!({
            "country_code": emsp.country_code.as_str(),
            "party_id": emsp.party_id.as_str(),
            "uid": UNKNOWN_TOKEN,
            "type": "RFID",
            "contract_id": UNKNOWN_TOKEN,
            "issuer": emsp.to_string(),
            "valid": allowed,
            "whitelist": "NEVER",
            "last_updated": "1970-01-01T00:00:00Z",
        }),
    );
    c.lost(
        "/token",
        "assumed a placeholder token: an OCPI 2.1.1 authorisation does not return the token it decided on",
    );
    Ok(())
}

/// The `uid` of the placeholder token in an authorisation that came from a 2.1.1 eMSP.
///
/// The typed client replaces it with the uid it asked about.
pub const UNKNOWN_TOKEN: &str = "UNKNOWN";

// -------------------------------------------------------------------------------------------
// Sessions and CDRs
// -------------------------------------------------------------------------------------------

/// `auth_id` → `cdr_token`. 2.1.1 names the contract and nothing else.
fn cdr_token_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    let emsp = c.emsp()?;
    let Some(auth_id) = object.remove("auth_id") else { return Ok(()) };
    object.insert(
        "cdr_token".to_owned(),
        json!({
            "country_code": emsp.country_code.as_str(),
            "party_id": emsp.party_id.as_str(),
            "uid": auth_id,
            "type": "OTHER",
            "contract_id": auth_id,
        }),
    );
    c.lost(
        "/auth_id",
        "assumed cdr_token.uid = auth_id and type OTHER: OCPI 2.1.1 names the contract, not the token",
    );
    Ok(())
}

fn cdr_token_down(c: &mut Crossing<'_>, object: &mut Object) {
    let Some(Value::Object(mut token)) = object.remove("cdr_token") else { return };
    c.drop_owner(&mut token, "/cdr_token", c.parties.emsp_party());
    let contract = token.remove("contract_id").unwrap_or(Value::Null);
    if token.get("uid").is_some_and(|uid| *uid != contract) {
        c.lost("/cdr_token/uid", "OCPI 2.1.1 names the contract (auth_id), not the token");
    }
    object.insert("auth_id".to_owned(), contract);
}

/// The EVSE and connector a 2.1.1 Session or CDR took place at: the only ones its `location`
/// contains.
fn used_evse<'a>(c: &Crossing<'_>, location: &'a Object) -> Result<(&'a Object, &'a Object), BridgeError> {
    let first = |object: &'a Object, field: &str| {
        object.get(field).and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_object)
    };
    let evse = first(location, "evses");
    let connector = evse.and_then(|e| first(e, "connectors"));
    evse.zip(connector).ok_or_else(|| {
        c.refuse(
            "/location/evses",
            "the location names no EVSE and connector; OCPI 2.1.1 requires the ones that were used",
        )
    })
}

fn session_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    set_owner(object, &c.cpo()?);
    rename(object, "start_datetime", "start_date_time");
    rename(object, "end_datetime", "end_date_time");
    cdr_token_up(c, object)?;
    if let Some(Value::Object(location)) = object.remove("location") {
        let (evse, connector) = used_evse(c, &location)?;
        let ids = [
            ("location_id", location.get("id")),
            ("evse_uid", evse.get("uid")),
            ("connector_id", connector.get("id")),
        ];
        for (field, id) in ids {
            object.insert(field.to_owned(), id.cloned().unwrap_or(Value::Null));
        }
        c.lost(
            "/location",
            "carried as location_id, evse_uid and connector_id; the embedded Location is not kept",
        );
    }
    if let Some(cost) = object.remove("total_cost").filter(|v| !v.is_null()) {
        object.insert("total_cost".to_owned(), json!({ "excl_vat": cost }));
    }
    Ok(())
}

fn excl_vat(c: &mut Crossing<'_>, object: &mut Object, field: &str) {
    let Some(Value::Object(mut price)) = object.remove(field) else { return };
    if price.get("incl_vat").is_some_and(|v| !v.is_null()) {
        c.lost(format!("/{field}/incl_vat"), "an OCPI 2.1.1 cost is one number excluding VAT");
    }
    object.insert(field.to_owned(), price.remove("excl_vat").unwrap_or(Value::Null));
}

/// OCPI 2.1.1 knows `AUTH_REQUEST` and `WHITELIST`; a session started by command was authorised
/// by the eMSP's request.
fn auth_method_down(c: &mut Crossing<'_>, object: &mut Object) {
    if text(object.get("auth_method")).is_some_and(|m| !matches!(m, "AUTH_REQUEST" | "WHITELIST")) {
        object.insert("auth_method".to_owned(), json!("AUTH_REQUEST"));
        c.lost("/auth_method", "written as AUTH_REQUEST: OCPI 2.1.1 has no other value for it");
    }
}

/// The Location given with [`Parties::at`] in its 2.1.1 shape, with only the EVSE and connector used.
///
/// `None` when no Location was given, or another one than the object names. `evses` or `connectors`
/// is empty when the Location no longer has the one used: a CDR is sent days after the fact.
fn place(
    c: &mut Crossing<'_>,
    location: &Value,
    evse: &Value,
    connector: &Value,
) -> Result<Option<Object>, BridgeError> {
    // OCPI 2.3.0 identifiers are case-insensitive.
    fn is(object: &Value, key: &str, id: &Value) -> bool {
        text(object.get(key)).zip(id.as_str()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
    }
    fn only(object: &Value, field: &str, key: &str, id: &Value) -> Value {
        let all = object.get(field).and_then(Value::as_array);
        all.into_iter().flatten().find(|one| is(one, key, id)).map_or_else(|| json!([]), |one| json!([one]))
    }

    let Some(given) = c.parties.location.as_ref().filter(|given| is(given, "id", location)) else {
        return Ok(None);
    };
    let mut evses = only(given, "evses", "uid", evse);
    if let Some(used) = evses.get_mut(0) {
        used["connectors"] = only(used, "connectors", "id", connector);
    }
    let mut used: Object = given
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(field, _)| *field != "evses")
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect();
    used.insert("evses".to_owned(), evses);
    let Converted { value, lossy } = ObjectKind::Location.downgrade(Value::Object(used))?;
    c.lossy.absorb("/location", lossy);
    let Value::Object(mut used) = value else { return Ok(None) };
    location_down(c, &mut used, "/location");
    Ok(Some(used))
}

/// The first object of an array field, taken out of it.
fn take_first(object: &mut Object, field: &str) -> Option<Object> {
    match object.remove(field) {
        Some(Value::Array(all)) => all.into_iter().find_map(|one| match one {
            Value::Object(one) => Some(one),
            _ => None,
        }),
        _ => None,
    }
}

fn session_down(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    c.drop_owner(object, "", c.parties.cpo_party());
    auth_method_down(c, object);
    if text(object.get("status")) == Some("RESERVATION") {
        object.insert("status".to_owned(), json!("PENDING"));
        c.lost("/status", "RESERVATION written as PENDING: OCPI 2.1.1 has no reservation sessions");
    }
    rename(object, "start_date_time", "start_datetime");
    rename(object, "end_date_time", "end_datetime");
    cdr_token_down(c, object);
    c.drop_field(object, "", "authorization_reference");
    excl_vat(c, object, "total_cost");
    let updated = object.get("last_updated").cloned().unwrap_or(Value::Null);
    let [location_id, evse_uid, connector_id] =
        ["location_id", "evse_uid", "connector_id"].map(|f| object.remove(f).unwrap_or(Value::Null));

    let mut location = if let Some(given) = place(c, &location_id, &evse_uid, &connector_id)? {
        given
    } else {
        c.lost(
            "/location_id",
            "assumed an empty address and coordinates 0,0: a Session names its Location only",
        );
        fields(json!({
            "type": "UNKNOWN", "address": "", "city": "", "postal_code": "", "country": "",
            "coordinates": { "latitude": "0.000000", "longitude": "0.000000" }, "last_updated": updated,
        }))
    };
    let mut evse = take_first(&mut location, "evses").unwrap_or_else(|| {
        c.lost("/evse_uid", "assumed status UNKNOWN: a Session names its EVSE only");
        fields(json!({ "status": "UNKNOWN", "last_updated": updated }))
    });
    let mut connector = take_first(&mut evse, "connectors").unwrap_or_else(|| {
        // OCPI 2.1.1 has no "unknown" for these and closes the enums, so a legal value is written.
        c.lost(
            "/connector_id",
            "assumed IEC_62196_T2, SOCKET, AC_3_PHASE, 1 V and 1 A: a Session names its connector only",
        );
        fields(json!({
            "standard": "IEC_62196_T2", "format": "SOCKET", "power_type": "AC_3_PHASE",
            "voltage": ASSUMED_RATING, "amperage": ASSUMED_RATING, "last_updated": updated,
        }))
    });
    connector.insert("id".to_owned(), connector_id);
    evse.insert("uid".to_owned(), evse_uid);
    evse.insert("connectors".to_owned(), json!([connector]));
    location.insert("id".to_owned(), location_id);
    location.insert("evses".to_owned(), json!([evse]));
    object.insert("location".to_owned(), Value::Object(location));
    Ok(())
}

fn cdr_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    set_owner(object, &c.cpo()?);
    rename(object, "stop_date_time", "end_date_time");
    cdr_token_up(c, object)?;
    if let Some(Value::Object(mut location)) = object.remove("location") {
        let (evse, connector) = used_evse(c, &location)?;
        let evse_id = if let Some(id) = evse.get("evse_id").filter(|v| v.is_string()) {
            id.clone()
        } else {
            c.lost("/location/evses/0/evse_id", "assumed the EVSE uid: the 2.1.1 EVSE has no evse_id");
            evse.get("uid").cloned().unwrap_or(Value::Null)
        };
        let used = [
            ("evse_uid", evse.get("uid").cloned()),
            ("evse_id", Some(evse_id)),
            ("connector_id", connector.get("id").cloned()),
            ("connector_standard", connector.get("standard").cloned()),
            ("connector_format", connector.get("format").cloned()),
            ("connector_power_type", connector.get("power_type").cloned()),
        ];
        let mut cdr_location = Object::new();
        for field in ["id", "name", "address", "city", "postal_code", "country", "coordinates"] {
            if let Some(value) = location.remove(field) {
                cdr_location.insert(field.to_owned(), value);
            }
        }
        for (field, value) in used {
            cdr_location.insert(field.to_owned(), value.unwrap_or(Value::Null));
        }
        object.insert("cdr_location".to_owned(), Value::Object(cdr_location));
        c.lost("/location", "carried as cdr_location; the rest of the embedded Location is not kept");
    }
    for (_, tariff) in objects(object, "tariffs") {
        tariff_up(c, tariff)?;
    }
    if let Some(cost) = object.remove("total_cost") {
        object.insert("total_cost".to_owned(), json!({ "excl_vat": cost }));
    }
    Ok(())
}

fn cdr_down(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    c.drop_owner(object, "", c.parties.cpo_party());
    auth_method_down(c, object);
    rename(object, "end_date_time", "stop_date_time");
    cdr_token_down(c, object);
    excl_vat(c, object, "total_cost");
    for field in [
        "session_id",
        "authorization_reference",
        "signed_data",
        "total_fixed_cost",
        "total_energy_cost",
        "total_time_cost",
        "total_parking_cost",
        "total_reservation_cost",
        "invoice_reference_id",
        "credit",
        "credit_reference_id",
        "home_charging_compensation",
    ] {
        c.drop_field(object, "", field);
    }
    for (i, period) in objects(object, "charging_periods") {
        c.drop_field(period, &format!("/charging_periods/{i}"), "tariff_id");
    }
    for (i, tariff) in objects(object, "tariffs") {
        tariff_down(c, tariff, &format!("/tariffs/{i}"));
    }
    let updated = object.get("last_updated").cloned().unwrap_or(Value::Null);
    if let Some(Value::Object(mut at)) = object.remove("cdr_location") {
        c.drop_field(&mut at, "/cdr_location", "state");
        let mut take = |field: &str| at.remove(field).unwrap_or(Value::Null);
        let [evse_uid, connector_id] = ["evse_uid", "connector_id"].map(&mut take);
        let mut connector = fields(json!({
            "id": connector_id,
            "standard": take("connector_standard"),
            "format": take("connector_format"),
            "power_type": take("connector_power_type"),
            "last_updated": updated,
        }));
        // The CDR is the record: the Location only adds what a CDR has no field for.
        let location_id = at.get("id").cloned().unwrap_or(Value::Null);
        let mut given = place(c, &location_id, &evse_uid, &connector_id)?;
        let kind = given.as_mut().and_then(|location| location.remove("type"));
        let rated = given
            .as_mut()
            .and_then(|location| take_first(location, "evses"))
            .and_then(|mut evse| take_first(&mut evse, "connectors"));
        let mut assumed = vec!["EVSE status UNKNOWN"];
        if kind.is_none() {
            assumed.push("type UNKNOWN");
        }
        if rated.is_none() {
            assumed.push("1 V and 1 A");
        }
        for field in ["voltage", "amperage"] {
            let value = rated.as_ref().and_then(|rated| rated.get(field)).cloned();
            connector.insert(field.to_owned(), value.unwrap_or_else(|| json!(ASSUMED_RATING)));
        }
        let mut evse = json!({
            "uid": evse_uid, "status": "UNKNOWN", "connectors": [connector], "last_updated": updated,
        });
        if let Some(evse_id) = at.remove("evse_id") {
            evse["evse_id"] = evse_id;
        }
        at.insert("type".to_owned(), kind.unwrap_or_else(|| json!("UNKNOWN")));
        if text(at.get("postal_code")).is_none() {
            at.insert("postal_code".to_owned(), json!(""));
            assumed.push("an empty postal code");
        }
        at.insert("evses".to_owned(), json!([evse]));
        at.insert("last_updated".to_owned(), updated);
        object.insert("location".to_owned(), Value::Object(at));
        c.lost(
            "/cdr_location",
            format!("written as a Location; assumed {}, which the CDR does not record", assumed.join(", ")),
        );
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------
// Tariffs
// -------------------------------------------------------------------------------------------

fn tariff_up(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    set_owner(object, &c.cpo()?);
    energy_mix(object, "source", "category");
    Ok(())
}

fn tariff_down(c: &mut Crossing<'_>, object: &mut Object, at: &str) {
    c.drop_owner(object, at, c.parties.cpo_party());
    for field in ["type", "min_price", "max_price", "start_date_time", "end_date_time"] {
        c.drop_field(object, at, field);
    }
    energy_mix(object, "category", "source");
    for (i, element) in objects(object, "elements") {
        let at = format!("{at}/elements/{i}");
        for (j, component) in objects(element, "price_components") {
            c.drop_field(component, &format!("{at}/price_components/{j}"), "vat");
        }
        if let Some(restrictions) = element.get_mut("restrictions").and_then(Value::as_object_mut) {
            for field in ["min_current", "max_current", "reservation"] {
                c.drop_field(restrictions, &format!("{at}/restrictions"), field);
            }
        }
    }
}

// -------------------------------------------------------------------------------------------
// Credentials
// -------------------------------------------------------------------------------------------

/// The peer's flat credentials become one role: the one this party does not hold.
fn credentials_up(c: &mut Crossing<'_>, object: &mut Object) {
    let mut role = Object::new();
    role.insert("role".to_owned(), json!(c.parties.peer_role()));
    for field in ["business_details", "party_id", "country_code"] {
        if let Some(value) = object.remove(field) {
            role.insert(field.to_owned(), value);
        }
    }
    object.insert("roles".to_owned(), json!([role]));
}

/// This party's credentials become flat: the role it holds on this connection.
fn credentials_down(c: &mut Crossing<'_>, object: &mut Object) -> Result<(), BridgeError> {
    let Some(Value::Array(roles)) = object.remove("roles") else { return Ok(()) };
    let ours = c.parties.our_role();
    let us = &c.parties.us;
    let is_us = |role: &Value| {
        text(role.get("role")) == Some(ours)
            && text(role.get("party_id")).is_some_and(|p| p.eq_ignore_ascii_case(us.party_id.as_str()))
            && text(role.get("country_code"))
                .is_some_and(|p| p.eq_ignore_ascii_case(us.country_code.as_str()))
    };
    let Some(at) = roles.iter().position(is_us) else {
        return Err(c.refuse(
            "/roles",
            format!("no {ours} role for {us}, which is who this party is on the OCPI 2.1.1 connection"),
        ));
    };
    for (i, role) in roles.iter().enumerate().filter(|(i, _)| *i != at) {
        c.lost(
            format!("/roles/{i}"),
            format!(
                "OCPI 2.1.1 credentials name one party; the {} role is not sent",
                text(role.get("role")).unwrap_or("other")
            ),
        );
    }
    if let Some(Value::Object(mut role)) = roles.into_iter().nth(at) {
        for field in ["business_details", "party_id", "country_code"] {
            if let Some(value) = role.remove(field) {
                object.insert(field.to_owned(), value);
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------
// Commands
// -------------------------------------------------------------------------------------------

fn command_response_up(c: &mut Crossing<'_>, object: &mut Object) {
    // 2.1.1 has one enum for the direct answer and the asynchronous one, so a direct answer can
    // say TIMEOUT, which a later CommandResponse cannot.
    if text(object.get("result")) == Some("TIMEOUT") {
        object.insert("result".to_owned(), json!("REJECTED"));
        c.lost("/result", "TIMEOUT is written as REJECTED");
    }
    object.insert("timeout".to_owned(), json!(ASSUMED_COMMAND_TIMEOUT));
    c.lost(
        "/timeout",
        format!("assumed {ASSUMED_COMMAND_TIMEOUT} seconds: an OCPI 2.1.1 command response has no timeout"),
    );
}

/// A 2.1.1 asynchronous answer is a `CommandResponse`; later versions call it a `CommandResult`.
fn command_result_up(object: &mut Object) {
    if text(object.get("result")) == Some("UNKNOWN_SESSION") {
        object.insert("result".to_owned(), json!("REJECTED"));
        object.insert("message".to_owned(), json!([{ "language": "en", "text": "UNKNOWN_SESSION" }]));
    }
}

fn command_result_down(c: &mut Crossing<'_>, object: &mut Object) {
    c.drop_field(object, "", "message");
    let Some(result) = text(object.get("result")).map(str::to_owned) else { return };
    if !matches!(result.as_str(), "ACCEPTED" | "REJECTED" | "NOT_SUPPORTED" | "TIMEOUT") {
        object.insert("result".to_owned(), json!("REJECTED"));
        c.lost("/result", format!("{result} is written as REJECTED"));
    }
}

// -------------------------------------------------------------------------------------------
// Merge patches
// -------------------------------------------------------------------------------------------

/// What a merge patch may do with one field when it crosses between 2.1.1 and 2.2.1.
pub(crate) enum PatchField {
    /// The field means the same in both versions.
    Same,
    /// The field is written under another name.
    Renamed(&'static str),
    /// The field's value is translated; see [`patch_value`].
    Translated,
    /// The field cannot be translated on its own.
    Refused,
    /// The version the patch is written in has no such field, and the other one gives the name a
    /// meaning.
    Unknown,
}

/// How `field` of a `kind` patch crosses; `up` is 2.1.1 → 2.2.1.
#[allow(clippy::match_same_arms)] // one arm per object reads as the table it is
pub(crate) fn patch_field(kind: ObjectKind, field: &str, up: bool) -> PatchField {
    use PatchField::{Refused, Renamed, Same, Translated, Unknown};
    match (kind, field) {
        (ObjectKind::Session, "start_datetime") if up => Renamed("start_date_time"),
        (ObjectKind::Session, "end_datetime") if up => Renamed("end_date_time"),
        (ObjectKind::Session, "start_date_time") if !up => Renamed("start_datetime"),
        (ObjectKind::Session, "end_date_time") if !up => Renamed("end_datetime"),
        (ObjectKind::Session, "total_cost") => Translated,
        (ObjectKind::Session, "auth_id" | "location") => refused_in(up),
        (ObjectKind::Session, "start_datetime" | "end_datetime" | "start_date_time" | "end_date_time") => {
            Unknown
        }
        (
            ObjectKind::Session,
            "cdr_token"
            | "location_id"
            | "evse_uid"
            | "connector_id"
            | "authorization_reference"
            | "country_code"
            | "party_id",
        ) => refused_in(!up),
        (ObjectKind::Connector, "voltage") if up => Renamed("max_voltage"),
        (ObjectKind::Connector, "amperage") if up => Renamed("max_amperage"),
        (ObjectKind::Connector, "max_voltage") if !up => Renamed("voltage"),
        (ObjectKind::Connector, "max_amperage") if !up => Renamed("amperage"),
        (ObjectKind::Connector, "tariff_id") if up => Translated,
        (ObjectKind::Connector, "voltage" | "amperage" | "max_voltage" | "max_amperage" | "tariff_id") => {
            Unknown
        }
        (ObjectKind::Connector, "tariff_ids" | "max_electric_power") => refused_in(!up),
        (ObjectKind::Token, "auth_id") if up => Renamed("contract_id"),
        (ObjectKind::Token, "contract_id") if !up => Renamed("auth_id"),
        (ObjectKind::Token, "auth_id" | "contract_id") => Unknown,
        (
            ObjectKind::Token,
            "country_code" | "party_id" | "group_id" | "default_profile_type" | "energy_contract",
        ) => refused_in(!up),
        (ObjectKind::Token, "type") if !up => Refused,
        (ObjectKind::Location, "type") => refused_in(up),
        (
            ObjectKind::Location,
            "parking_type" | "publish" | "publish_allowed_to" | "state" | "country_code" | "party_id",
        ) => refused_in(!up),
        (ObjectKind::Location, "evses" | "opening_times" | "energy_mix" | "time_zone" | "postal_code") => {
            Refused
        }
        (ObjectKind::Evse, "connectors") => Refused,
        (
            ObjectKind::Location
            | ObjectKind::Evse
            | ObjectKind::Connector
            | ObjectKind::Session
            | ObjectKind::Token,
            _,
        ) => Same,
        // Nothing else has a PATCH in OCPI.
        _ => Refused,
    }
}

/// A field that cannot cross alone, in a patch whose version has it (`known`) or does not.
const fn refused_in(known: bool) -> PatchField {
    if known { PatchField::Refused } else { PatchField::Unknown }
}

/// Translates the value of a [`PatchField::Translated`] field.
pub(crate) fn patch_value(
    kind: ObjectKind,
    field: &str,
    value: Value,
    up: bool,
    lossy: &mut Lossy,
) -> (String, Value) {
    match (kind, field, up) {
        (ObjectKind::Session, "total_cost", true) if !value.is_null() => {
            (field.to_owned(), json!({ "excl_vat": value }))
        }
        (ObjectKind::Session, "total_cost", false) => {
            let Value::Object(mut price) = value else { return (field.to_owned(), value) };
            if price.get("incl_vat").is_some_and(|v| !v.is_null()) {
                lossy.record("/total_cost/incl_vat", "an OCPI 2.1.1 cost is one number excluding VAT");
            }
            (field.to_owned(), price.remove("excl_vat").unwrap_or(Value::Null))
        }
        (ObjectKind::Connector, "tariff_id", true) => {
            ("tariff_ids".to_owned(), if value.is_null() { json!([]) } else { json!([value]) })
        }
        _ => (field.to_owned(), value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party(country: &str, id: &str) -> PartyRef {
        PartyRef::new(country, id).unwrap()
    }

    fn as_cpo() -> Parties {
        Parties::cpo(party("NL", "TNM")).with_peer(party("DE", "EMS"))
    }

    fn pointers(lossy: &Lossy) -> Vec<&str> {
        lossy.iter().map(|l| l.pointer.as_str()).collect()
    }

    #[test]
    fn the_parties_say_who_owns_what() {
        let ours = as_cpo();
        assert_eq!(ours.cpo_party(), Some(&party("NL", "TNM")));
        assert_eq!(ours.emsp_party(), Some(&party("DE", "EMS")));
        let theirs = Parties::emsp(party("DE", "EMS"));
        assert_eq!(theirs.cpo_party(), None, "the peer is known only after the handshake");
        assert_eq!(theirs.us().role, Role::Emsp);
        assert!(Parties::acting_as(&PartyRole::new(party("NL", "TNM"), Role::Nsp)).is_none());
    }

    #[test]
    fn a_token_gains_its_owner_from_the_connection_and_never_from_the_document() {
        let token = json!({
            "uid": "012345678", "type": "RFID", "auth_id": "DE8ACC12E46L89", "issuer": "TheNewMotion",
            "valid": true, "whitelist": "ALWAYS", "last_updated": "2015-06-29T22:39:09Z",
            "country_code": "XX", "party_id": "EVL",
        });
        let up = up(ObjectKind::Token, token, &as_cpo()).unwrap();
        assert_eq!(up.value["country_code"], "DE");
        assert_eq!(up.value["party_id"], "EMS");
        assert_eq!(up.value["contract_id"], "DE8ACC12E46L89");
        assert!(up.value.get("auth_id").is_none());
        assert!(up.lossy.is_empty());
    }

    #[test]
    fn an_object_without_a_known_owner_is_refused() {
        let unknown_peer = Parties::cpo(party("NL", "TNM"));
        let error = up(ObjectKind::Token, json!({"uid": "1"}), &unknown_peer).unwrap_err();
        assert!(matches!(error, BridgeError::PartiesRequired { .. }), "{error}");
    }

    #[test]
    fn a_location_without_a_time_zone_reports_the_one_it_was_given() {
        let location = json!({
            "id": "LOC1", "type": "ON_STREET", "address": "A", "city": "B", "postal_code": "9000", "country": "BEL",
            "coordinates": {"latitude": "51.047599", "longitude": "3.729944"},
            "evses": [{"uid": "1", "status": "AVAILABLE", "last_updated": "2015-06-29T22:39:09Z", "connectors": [
                {"id": "1", "standard": "IEC_62196_T2", "format": "CABLE", "power_type": "AC_3_PHASE",
                 "voltage": 220, "amperage": 16, "tariff_id": "11", "last_updated": "2015-06-29T22:39:09Z"}]}],
            "opening_times": {"regular_hours": [{"weekday": 1, "period_begin": "08:00", "period_end": "20:00"}]},
            "last_updated": "2015-06-29T22:39:09Z",
        });
        let up = up(ObjectKind::Location, location, &as_cpo()).unwrap();
        assert_eq!(pointers(&up.lossy), ["/time_zone"]);
        assert!(up.lossy.as_slice()[0].reason.starts_with("assumed UTC"));
        assert_eq!(up.value["party_id"], "TNM");
        assert_eq!(up.value["parking_type"], "ON_STREET");
        assert_eq!(up.value["opening_times"]["twentyfourseven"], false);
        let connector = &up.value["evses"][0]["connectors"][0];
        assert_eq!(connector["max_voltage"], 220);
        assert_eq!(connector["tariff_ids"], json!(["11"]));

        let down = down(ObjectKind::Location, up.value, &as_cpo()).unwrap();
        assert!(down.lossy.is_empty(), "{}", down.lossy);
        assert_eq!(down.value["type"], "ON_STREET");
        assert_eq!(down.value["evses"][0]["connectors"][0]["tariff_id"], "11");
        assert!(down.value.get("country_code").is_none());
    }

    #[test]
    fn a_withheld_location_and_a_foreign_owner_are_reported_on_the_way_down() {
        let location = json!({"country_code": "BE", "party_id": "BEC", "id": "LOC1", "publish": false,
                              "parking_type": "ON_DRIVEWAY"});
        let down = down(ObjectKind::Location, location, &as_cpo()).unwrap();
        assert_eq!(pointers(&down.lossy), ["/party_id", "/publish", "/parking_type", "/postal_code"]);
        assert_eq!(down.value["type"], "OTHER");
    }

    #[test]
    fn a_cdr_crosses_with_its_location_token_and_cost() {
        let cdr = json!({
            "id": "12345", "start_date_time": "2015-06-29T21:39:09Z", "stop_date_time": "2015-06-29T23:37:32Z",
            "auth_id": "DE8ACC12E46L89", "auth_method": "WHITELIST",
            "location": {"id": "LOC1", "type": "ON_STREET", "address": "A", "city": "B", "postal_code": "9000",
                "country": "BEL", "coordinates": {"latitude": "3.729944", "longitude": "51.047599"},
                "evses": [{"uid": "3256", "evse_id": "BE-BEC-E041503003", "status": "AVAILABLE",
                    "connectors": [{"id": "1", "standard": "IEC_62196_T2", "format": "SOCKET",
                        "power_type": "AC_1_PHASE", "voltage": 230, "amperage": 64,
                        "last_updated": "2015-06-29T21:39:01Z"}],
                    "last_updated": "2015-06-29T21:39:01Z"}],
                "last_updated": "2015-06-29T21:39:01Z"},
            "currency": "EUR", "charging_periods": [], "total_cost": 4.00, "total_energy": 15.342,
            "total_time": 1.973, "last_updated": "2015-06-29T22:01:13Z",
        });
        let up = up(ObjectKind::Cdr, cdr, &as_cpo()).unwrap();
        assert_eq!(pointers(&up.lossy), ["/auth_id", "/location"]);
        assert_eq!(up.value["end_date_time"], "2015-06-29T23:37:32Z");
        assert_eq!(up.value["cdr_token"]["party_id"], "EMS");
        assert_eq!(up.value["cdr_token"]["contract_id"], "DE8ACC12E46L89");
        assert_eq!(up.value["cdr_location"]["evse_id"], "BE-BEC-E041503003");
        assert_eq!(up.value["cdr_location"]["connector_power_type"], "AC_1_PHASE");
        assert_eq!(up.value["total_cost"]["excl_vat"], 4.00);

        let mut later = up.value;
        later["total_cost"]["incl_vat"] = json!(4.84);
        later["session_id"] = json!("S1");
        let down = down(ObjectKind::Cdr, later, &as_cpo()).unwrap();
        assert_eq!(pointers(&down.lossy), ["/total_cost/incl_vat", "/session_id", "/cdr_location"]);
        assert_eq!(down.value["stop_date_time"], "2015-06-29T23:37:32Z");
        assert_eq!(down.value["auth_id"], "DE8ACC12E46L89");
        assert_eq!(down.value["total_cost"], 4.00);
        assert_eq!(down.value["location"]["evses"][0]["connectors"][0]["standard"], "IEC_62196_T2");
    }

    /// The sample Session, as the 2.2.1 document `down` takes.
    fn session() -> Value {
        json!({
            "country_code": "NL", "party_id": "TNM", "id": "S1", "start_date_time": "2024-01-15T10:00:00Z",
            "kwh": 12, "cdr_token": {"country_code": "DE", "party_id": "EMS", "uid": "C1", "type": "RFID",
                "contract_id": "C1"},
            "auth_method": "WHITELIST", "location_id": "LOC1", "evse_uid": "E2", "connector_id": "2",
            "currency": "EUR", "status": "ACTIVE", "last_updated": "2024-01-15T10:00:00Z",
        })
    }

    /// A Location that is not published, with two EVSEs of two connectors each.
    fn location() -> Location {
        let connector = |id: &str, volts: u32| {
            json!({"id": id, "standard": "IEC_62196_T2_COMBO", "format": "CABLE", "power_type": "DC",
                "max_voltage": volts, "max_amperage": 300, "last_updated": "2024-01-01T00:00:00Z"})
        };
        let evse = |uid: &str| {
            json!({"uid": uid, "status": "CHARGING", "last_updated": "2024-01-01T00:00:00Z",
                "connectors": [connector("1", 400), connector("2", 920)]})
        };
        serde_json::from_value(json!({
            "country_code": "NL", "party_id": "TNM", "id": "LOC1", "publish": false,
            "publish_allowed_to": [{"uid": "SECRET-CARD", "type": "RFID"}],
            "address": "Stationsplein 1", "city": "Utrecht", "postal_code": "3511ED", "country": "NLD",
            "coordinates": {"latitude": "52.089444", "longitude": "5.110278"}, "parking_type": "ON_STREET",
            "evses": [evse("E1"), evse("E2")], "time_zone": "Europe/Amsterdam",
            "last_updated": "2024-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn assumed(lossy: &Lossy) -> Vec<&str> {
        lossy.iter().filter(|l| l.reason.contains("assumed")).map(|l| l.pointer.as_str()).collect()
    }

    #[test]
    fn a_session_without_its_location_says_what_it_assumed() {
        let down = down(ObjectKind::Session, session(), &as_cpo()).unwrap();
        let at = &down.value["location"];
        assert_eq!((&at["id"], &at["evses"][0]["uid"]), (&json!("LOC1"), &json!("E2")));
        assert_eq!(at["evses"][0]["connectors"].as_array().unwrap().len(), 1);
        assert_eq!(at["evses"][0]["connectors"][0]["id"], "2");
        assert_eq!(assumed(&down.lossy), ["/location_id", "/evse_uid", "/connector_id"]);
    }

    #[test]
    fn a_session_carries_the_given_location_cut_down_to_what_was_used() {
        let down = down(ObjectKind::Session, session(), &as_cpo().at(&location())).unwrap();
        let at = &down.value["location"];
        assert_eq!((&at["address"], &at["type"]), (&json!("Stationsplein 1"), &json!("ON_STREET")));
        assert_eq!(at["evses"].as_array().unwrap().len(), 1);
        assert_eq!((&at["evses"][0]["uid"], &at["evses"][0]["status"]), (&json!("E2"), &json!("CHARGING")));
        let connectors = at["evses"][0]["connectors"].as_array().unwrap();
        assert_eq!(connectors.len(), 1);
        assert_eq!((&connectors[0]["id"], &connectors[0]["voltage"]), (&json!("2"), &json!(920)));
        assert!(assumed(&down.lossy).is_empty(), "{:?}", down.lossy);
        // The token list of an unpublished Location stays here, and so does the other EVSE.
        let text = format!("{} {:?}", down.value, down.lossy);
        assert!(!text.contains("SECRET-CARD") && !text.contains("E1"), "{text}");
    }

    #[test]
    fn another_location_than_the_one_named_is_not_used() {
        let mut other = location();
        other.id = "LOC2".parse().unwrap();
        for (kind, document) in [(ObjectKind::Session, session()), (ObjectKind::Cdr, cdr())] {
            let without = down(kind, document.clone(), &as_cpo()).unwrap();
            let with = down(kind, document, &as_cpo().at(&other)).unwrap();
            assert_eq!((with.value, with.lossy), (without.value, without.lossy));
        }
    }

    #[test]
    fn a_connector_or_evse_the_location_no_longer_has_is_assumed() {
        let mut moved = location();
        moved.evses[1].connectors.pop();
        let gone = down(ObjectKind::Session, session(), &as_cpo().at(&moved)).unwrap();
        assert_eq!(assumed(&gone.lossy), ["/connector_id"]);
        assert_eq!(gone.value["location"]["evses"][0]["connectors"][0]["id"], "2");

        moved.evses.pop();
        let gone = down(ObjectKind::Session, session(), &as_cpo().at(&moved)).unwrap();
        assert_eq!(assumed(&gone.lossy), ["/evse_uid", "/connector_id"]);
        assert_eq!(gone.value["location"]["address"], "Stationsplein 1");
        assert_eq!(gone.value["location"]["evses"][0]["uid"], "E2");
    }

    fn cdr() -> Value {
        json!({
            "country_code": "NL", "party_id": "TNM", "id": "C1", "start_date_time": "2024-01-15T10:00:00Z",
            "end_date_time": "2024-01-15T11:00:00Z", "cdr_token": session()["cdr_token"],
            "auth_method": "WHITELIST", "cdr_location": {"id": "LOC1", "address": "As billed", "city": "Utrecht",
                "country": "NLD", "coordinates": {"latitude": "52.0", "longitude": "5.0"}, "evse_uid": "E2",
                "evse_id": "NL*TNM*E2", "connector_id": "2", "connector_standard": "CHADEMO",
                "connector_format": "CABLE", "connector_power_type": "DC"},
            "currency": "EUR", "charging_periods": [], "total_cost": {"excl_vat": 4}, "total_energy": 12,
            "total_time": 1, "last_updated": "2024-01-15T11:00:00Z",
        })
    }

    #[test]
    fn a_cdr_takes_from_the_location_only_what_it_does_not_record() {
        let with = down(ObjectKind::Cdr, cdr(), &as_cpo().at(&location())).unwrap();
        let at = &with.value["location"];
        assert_eq!((&at["type"], &at["address"]), (&json!("ON_STREET"), &json!("As billed")));
        let connector = &at["evses"][0]["connectors"][0];
        assert_eq!((&connector["voltage"], &connector["amperage"]), (&json!(920), &json!(300)));
        assert_eq!(connector["standard"], "CHADEMO", "the CDR is the record");

        let reason = |lossy: &Lossy| {
            lossy.iter().find(|l| l.pointer == "/cdr_location").map(|l| l.reason.clone()).unwrap()
        };
        assert!(!reason(&with.lossy).contains("1 V"), "{}", reason(&with.lossy));
        let without = down(ObjectKind::Cdr, cdr(), &as_cpo()).unwrap();
        for value in ["type UNKNOWN", "1 V and 1 A", "empty postal code"] {
            assert!(reason(&without.lossy).contains(value), "{}", reason(&without.lossy));
        }
    }

    #[test]
    fn a_session_without_the_evse_it_used_is_refused() {
        let session = json!({"id": "1", "auth_id": "X", "location": {"id": "LOC1", "evses": []}});
        let error = up(ObjectKind::Session, session, &as_cpo()).unwrap_err();
        assert!(matches!(error, BridgeError::Refused { .. }), "{error}");
    }

    #[test]
    fn flat_credentials_get_the_role_this_party_does_not_hold() {
        let theirs = json!({"token": "t", "url": "https://x.example/versions", "party_id": "EMS",
                            "country_code": "DE", "business_details": {"name": "EMS"}, "role": "CPO"});
        let up = up(ObjectKind::Credentials, theirs, &Parties::cpo(party("NL", "TNM"))).unwrap();
        assert_eq!(up.value["roles"][0]["role"], "EMSP", "never from the document");
        assert_eq!(up.value["roles"][0]["party_id"], "EMS");

        let ours = json!({"token": "t", "url": "https://x.example/versions", "roles": [
            {"role": "EMSP", "party_id": "TNM", "country_code": "NL", "business_details": {"name": "msp"}},
            {"role": "CPO", "party_id": "TNM", "country_code": "NL", "business_details": {"name": "cpo"}}]});
        let flat = down(ObjectKind::Credentials, ours.clone(), &Parties::cpo(party("NL", "TNM"))).unwrap();
        assert_eq!(flat.value["business_details"]["name"], "cpo");
        assert_eq!(pointers(&flat.lossy), ["/roles/0"]);

        let error = down(ObjectKind::Credentials, ours, &Parties::cpo(party("NL", "XXX"))).unwrap_err();
        assert!(matches!(error, BridgeError::Refused { .. }), "{error}");
    }

    #[test]
    fn a_reservation_id_that_is_not_an_integer_is_refused() {
        let reserve = |id: &str| {
            json!({"response_url": "https://x.example/c", "reservation_id": id,
                                         "location_id": "LOC1", "expiry_date": "2015-06-29T22:39:09Z"})
        };
        let ok = down(ObjectKind::ReserveNow, reserve("42"), &as_cpo()).unwrap();
        assert_eq!(ok.value["reservation_id"], 42);
        let error = down(ObjectKind::ReserveNow, reserve("abc-1"), &as_cpo()).unwrap_err();
        assert!(matches!(error, BridgeError::Refused { .. }), "{error}");
        let back = up(ObjectKind::ReserveNow, ok.value, &as_cpo()).unwrap();
        assert_eq!(back.value["reservation_id"], "42");
    }

    #[test]
    fn the_asynchronous_answer_is_a_command_response_in_2_1_1() {
        let up = up(ObjectKind::CommandResult, json!({"result": "UNKNOWN_SESSION"}), &as_cpo()).unwrap();
        assert_eq!(up.value["result"], "REJECTED");
        assert_eq!(up.value["message"][0]["text"], "UNKNOWN_SESSION");
        let down = down(ObjectKind::CommandResult, json!({"result": "EVSE_OCCUPIED"}), &as_cpo()).unwrap();
        assert_eq!(down.value["result"], "REJECTED");
        assert_eq!(pointers(&down.lossy), ["/result"]);

        let direct =
            super::up(ObjectKind::CommandResponse, json!({"result": "ACCEPTED"}), &as_cpo()).unwrap();
        assert_eq!(direct.value["timeout"], ASSUMED_COMMAND_TIMEOUT);
        assert_eq!(pointers(&direct.lossy), ["/timeout"]);
    }
}
