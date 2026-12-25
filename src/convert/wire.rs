//! Translating a JSON document from one OCPI version to another.
//!
//! [`Upgrade`] and [`Downgrade`] work on typed objects. A hub, a client talking to a peer on an
//! older version and a server answering one face the problem one step earlier: they hold *bytes*
//! and know the endpoint those bytes came from, not the Rust type they will become.
//!
//! [`ObjectKind`] names the objects whose wire format changed between OCPI 2.2.1 and 2.3.0, says
//! which one an endpoint carries, and translates a [`serde_json::Value`] — one object or a whole
//! page — keeping the [`Lossy`] report.
//!
//! ```
//! use ocpi_kit::convert::wire::{ObjectKind, Payload};
//! use ocpi_kit::{InterfaceRole, ModuleId};
//!
//! // On a Locations Sender interface, `/{location_id}/{evse_uid}` is an EVSE.
//! let kind = ObjectKind::for_endpoint(
//!     &ModuleId::Locations,
//!     InterfaceRole::Sender,
//!     "LOC1/3256",
//!     Payload::Response,
//! );
//! assert_eq!(kind, Some(ObjectKind::Evse));
//! ```
//!
//! 2.2.1 ↔ 2.3.0 needs nothing but the document. A crossing that touches OCPI 2.1.1 also needs the
//! connection's [`Parties`], because a 2.1.1 object does not say who owns it: use
//! [`ObjectKind::bridge_with`]. [`bridgeable`] is the single answer to "can this build make this
//! crossing".

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::decode::{self, Undecodable};
use crate::{InterfaceRole, ModuleId, VersionNumber};

use super::legacy::{self, Parties, PatchField};
use super::{Converted, Downgrade, Loss, Lossy, Upgrade};

/// Which half of an exchange a document is, for the two endpoints whose request and response
/// carry different objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payload {
    /// The request body.
    Request,
    /// The `data` of the response envelope.
    Response,
}

/// Why a document could not be carried between two versions.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BridgeError {
    /// This build has no conversions between the two versions. See [`bridgeable`].
    #[error("this build cannot translate OCPI {from} to OCPI {to}")]
    Unsupported {
        /// The version the document is written in.
        from: VersionNumber,
        /// The version it was to be translated to.
        to: VersionNumber,
    },
    /// The document is not the object the endpoint is supposed to carry.
    #[error("the document is not a valid OCPI {version} {kind}: {pointer}{}{message}", if pointer.is_empty() { "" } else { ": " })]
    Decode {
        /// The version the document claimed to be written in.
        version: VersionNumber,
        /// The object it was expected to be.
        kind: ObjectKind,
        /// RFC 6901 pointer to the value that did not decode; empty for the whole document.
        pointer: String,
        /// What `serde` said.
        message: String,
    },
    /// The crossing touches OCPI 2.1.1 and the connection's parties were not given, or the one
    /// that owns this object is not known yet.
    #[error("an OCPI 2.1.1 {kind} does not say who owns it, and the connection's parties are not known")]
    PartiesRequired {
        /// The object that needed an owner.
        kind: ObjectKind,
    },
    /// The document cannot be written in the other version without inventing something.
    #[error("this {kind} cannot be written in the other OCPI version: {pointer}: {reason}")]
    Refused {
        /// The object that was to be translated.
        kind: ObjectKind,
        /// JSON Pointer to the value that has no counterpart.
        pointer: String,
        /// Why.
        reason: String,
    },
    /// A merge patch writes a field the sender's version does not define, under a name the other
    /// version gives a meaning. An undocumented field neither version knows crosses unchanged.
    #[error("an OCPI {version} {kind} has no `{field}`{}", renamed(*.known_as))]
    UnknownField {
        /// The version the patch is written in.
        version: VersionNumber,
        /// The object being patched.
        kind: ObjectKind,
        /// The field it does not have.
        field: String,
        /// What that version calls it, when it has it under another name.
        known_as: Option<&'static str>,
    },
}

impl BridgeError {
    /// RFC 6901 pointer to the value that stopped the crossing, when one value did.
    #[must_use]
    pub fn pointer(&self) -> Option<String> {
        match self {
            Self::Decode { pointer, .. } | Self::Refused { pointer, .. } => Some(pointer.clone()),
            Self::UnknownField { field, .. } => Some(format!("/{field}")),
            Self::Unsupported { .. } | Self::PartiesRequired { .. } => None,
        }
    }
}

fn renamed(name: Option<&str>) -> String {
    name.map_or_else(String::new, |name| format!("; it writes `{name}`"))
}

/// Why a request body could not be carried, by who can do something about it.
///
/// The specification draws the line: `2xxx` is *"the client did something wrong"*, `3xxx` a message
/// that *"was syntactically correct but could not be processed by the server"*.
///
/// Spec: 2.3.0 §status_codes
#[cfg(any(feature = "server", feature = "hub"))]
#[derive(Debug)]
pub(crate) enum Uncarried {
    /// The document is wrong in the version its sender speaks.
    Sender(BridgeError),
    /// The document is right, and this crossing cannot express it.
    Crossing(BridgeError),
}

/// Where a version sits among the ones this build translates between, oldest first.
fn rank(version: &VersionNumber) -> Option<u8> {
    match version {
        VersionNumber::V2_1_1 if cfg!(feature = "v2_1_1") => Some(0),
        VersionNumber::V2_2_1 => Some(1),
        VersionNumber::V2_3_0 => Some(2),
        _ => None,
    }
}

/// Whether this build can translate documents between two OCPI versions.
///
/// True for any two of 2.3.0, 2.2.1 and, with the `v2_1_1` feature, 2.1.1, and for a version to
/// itself. A crossing that touches 2.1.1 also needs the connection's [`Parties`].
#[must_use]
pub fn bridgeable(from: &VersionNumber, to: &VersionNumber) -> bool {
    from == to || (rank(from).is_some() && rank(to).is_some())
}

/// Whether a document can be carried between two versions knowing nothing but the document.
///
/// False where OCPI 2.1.1 is involved: its objects carry no owner and it has no routing headers,
/// so a hub cannot relay it.
#[must_use]
pub fn bridgeable_without_parties(from: &VersionNumber, to: &VersionNumber) -> bool {
    from == to || (bridgeable(from, to) && ![from, to].contains(&&VersionNumber::V2_1_1))
}

/// An OCPI object whose wire format changed between the versions this crate bridges.
///
/// Objects that are byte-identical across versions are deliberately absent: there is nothing to
/// do to them, and [`ObjectKind::for_endpoint`] returns `None` for the endpoints that carry them
/// so a caller can forward the bytes untouched. Two kinds differ only in OCPI 2.1.1; ask
/// [`ObjectKind::differs`] before buffering a body for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ObjectKind {
    /// `Location`, which gained `parking_places` and `help_phone` in 2.3.0.
    Location,
    /// `EVSE`, which gained `parking` and `accepted_service_providers`.
    Evse,
    /// `Connector`, which gained `capabilities`.
    Connector,
    /// `Session`, whose `total_cost` is a `Price`.
    Session,
    /// `CDR`, whose costs are `Price`s and whose `tariffs` are `Tariff`s.
    Cdr,
    /// `Tariff`, which gained `tax_included` and replaced `Price` limits with `PriceLimit`.
    Tariff,
    /// `Token`, whose `TokenType` was opened and gained `EMAID`.
    Token,
    /// `AuthorizationInfo`, which embeds a `Token`.
    AuthorizationInfo,
    /// `Credentials`, which gained `hub_party_id` and lost the `HUB` role.
    Credentials,
    /// `ClientInfo`, which carries a `Role`.
    ClientInfo,
    /// The `START_SESSION` command body, which embeds a `Token`.
    StartSession,
    /// The `RESERVE_NOW` command body, which embeds a `Token`.
    ReserveNow,
    /// The direct answer to a command. The same from 2.2 on; 2.1.1 has no `timeout`.
    CommandResponse,
    /// The asynchronous answer to a command, which OCPI 2.1.1 sends as a `CommandResponse`.
    CommandResult,
}

impl core::fmt::Display for ObjectKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Location => "Location",
            Self::Evse => "EVSE",
            Self::Connector => "Connector",
            Self::Session => "Session",
            Self::Cdr => "CDR",
            Self::Tariff => "Tariff",
            Self::Token => "Token",
            Self::AuthorizationInfo => "AuthorizationInfo",
            Self::Credentials => "Credentials",
            Self::ClientInfo => "ClientInfo",
            Self::StartSession => "StartSession",
            Self::ReserveNow => "ReserveNow",
            Self::CommandResponse => "CommandResponse",
            Self::CommandResult => "CommandResult",
        })
    }
}

/// Generates the 2.2.1 ↔ 2.3.0 step from the typed [`Upgrade`]/[`Downgrade`] impls.
macro_rules! bridge_kinds {
    ($($kind:ident => $old:path, $new:path;)*) => {
        impl ObjectKind {
            fn upgrade(self, value: Value) -> Result<Converted<Value>, BridgeError> {
                match self {
                    $(Self::$kind => up::<$old, $new>(self, value),)*
                    Self::CommandResponse | Self::CommandResult => Ok(Converted::lossless(value)),
                }
            }

            pub(super) fn downgrade(self, value: Value) -> Result<Converted<Value>, BridgeError> {
                match self {
                    $(Self::$kind => down::<$new, $old>(self, value),)*
                    Self::CommandResponse | Self::CommandResult => Ok(Converted::lossless(value)),
                }
            }
        }
    };
}

bridge_kinds! {
    Location => crate::v2_2_1::locations::Location, crate::v2_3_0::locations::Location;
    Evse => crate::v2_2_1::locations::Evse, crate::v2_3_0::locations::Evse;
    Connector => crate::v2_2_1::locations::Connector, crate::v2_3_0::locations::Connector;
    Session => crate::v2_2_1::sessions::Session, crate::v2_3_0::sessions::Session;
    Cdr => crate::v2_2_1::cdrs::Cdr, crate::v2_3_0::cdrs::Cdr;
    Tariff => crate::v2_2_1::tariffs::Tariff, crate::v2_3_0::tariffs::Tariff;
    Token => crate::v2_2_1::tokens::Token, crate::v2_3_0::tokens::Token;
    AuthorizationInfo =>
        crate::v2_2_1::tokens::AuthorizationInfo, crate::v2_3_0::tokens::AuthorizationInfo;
    Credentials => crate::v2_2_1::credentials::Credentials, crate::v2_3_0::credentials::Credentials;
    ClientInfo =>
        crate::v2_2_1::hub_client_info::ClientInfo, crate::v2_3_0::hub_client_info::ClientInfo;
    StartSession => crate::v2_2_1::commands::StartSession, crate::v2_3_0::commands::StartSession;
    ReserveNow => crate::v2_2_1::commands::ReserveNow, crate::v2_3_0::commands::ReserveNow;
}

fn up<O, N>(kind: ObjectKind, value: Value) -> Result<Converted<Value>, BridgeError>
where
    O: DeserializeOwned + Upgrade<N>,
    N: Serialize,
{
    let old: O = decode::from_value(&value).map_err(|e| undecodable(VersionNumber::V2_2_1, kind, e))?;
    Ok(reserialise(kind, VersionNumber::V2_3_0, old.upgrade()))
}

fn down<N, O>(kind: ObjectKind, value: Value) -> Result<Converted<Value>, BridgeError>
where
    N: DeserializeOwned + Downgrade<O>,
    O: Serialize,
{
    let new: N = decode::from_value(&value).map_err(|e| undecodable(VersionNumber::V2_3_0, kind, e))?;
    Ok(reserialise(kind, VersionNumber::V2_2_1, new.downgrade()))
}

fn undecodable(version: VersionNumber, kind: ObjectKind, error: Undecodable) -> BridgeError {
    BridgeError::Decode { version, kind, pointer: error.pointer, message: error.message }
}

fn reserialise<T: Serialize>(
    kind: ObjectKind,
    into: VersionNumber,
    converted: Converted<T>,
) -> Converted<Value> {
    // Serialising a wire struct this crate defines cannot fail: every field is a JSON-shaped type
    // and no map has non-string keys. Falling back to `null` rather than unwrapping keeps the
    // whole hub path panic-free even if that ever stopped being true.
    let value = serde_json::to_value(&converted.value).unwrap_or(Value::Null);
    debug_assert!(!value.is_null(), "a bridged {kind} serialised to null on the way to {into}");
    Converted::new(value, converted.lossy)
}

impl ObjectKind {
    /// Translates one object, or a whole page of them, from `from` to `to`.
    ///
    /// An array is translated element by element with each element's losses reported under its own
    /// index (`/17/help_phone`). A `null` — an envelope with no `data` — is returned unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`BridgeError::Unsupported`] when this build has no conversions between the two
    /// versions, [`BridgeError::Decode`] when the document is not the object the endpoint is
    /// supposed to carry, and [`BridgeError::PartiesRequired`] when either version is OCPI 2.1.1:
    /// use [`bridge_with`](Self::bridge_with) for those.
    pub fn bridge(
        self,
        from: &VersionNumber,
        to: &VersionNumber,
        value: Value,
    ) -> Result<Converted<Value>, BridgeError> {
        self.bridge_with(from, to, value, None)
    }

    /// [`bridge`](Self::bridge), for a connection whose parties are known.
    ///
    /// `parties` is read only when one of the versions is OCPI 2.1.1; see
    /// [`convert::legacy`](super::legacy) for what that crossing assumes, drops and refuses.
    ///
    /// # Errors
    ///
    /// As [`bridge`](Self::bridge), plus [`BridgeError::Refused`] when the document has no honest
    /// form in the other version.
    pub fn bridge_with(
        self,
        from: &VersionNumber,
        to: &VersionNumber,
        value: Value,
        parties: Option<&Parties>,
    ) -> Result<Converted<Value>, BridgeError> {
        if from == to {
            return Ok(Converted::lossless(value));
        }
        let (Some(source), Some(target)) = (rank(from), rank(to)) else {
            return Err(BridgeError::Unsupported { from: from.clone(), to: to.clone() });
        };
        match value {
            Value::Null => Ok(Converted::lossless(Value::Null)),
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                let mut lossy = Lossy::none();
                for (index, item) in items.into_iter().enumerate() {
                    let converted = self.bridge_one(source, target, item, parties)?;
                    lossy.absorb(&format!("/{index}"), converted.lossy);
                    out.push(converted.value);
                }
                Ok(Converted::new(Value::Array(out), lossy))
            }
            other => self.bridge_one(source, target, other, parties),
        }
    }

    /// One object, one step at a time: 2.1.1 ↔ 2.2.1 ↔ 2.3.0.
    fn bridge_one(
        self,
        source: u8,
        target: u8,
        value: Value,
        parties: Option<&Parties>,
    ) -> Result<Converted<Value>, BridgeError> {
        let legacy = || parties.ok_or(BridgeError::PartiesRequired { kind: self });
        let mut lossy = Lossy::none();
        let mut step = |converted: Converted<Value>| {
            lossy.absorb("", converted.lossy);
            converted.value
        };
        let mut value = value;
        if source < target {
            if source == 0 {
                let parties = legacy()?;
                self.check_legacy(&value).map_err(|e| undecodable(VersionNumber::V2_1_1, self, e))?;
                value = step(legacy::up(self, value, parties)?);
            }
            if target == 2 {
                value = step(self.upgrade(value)?);
            }
        } else {
            if source == 2 {
                value = step(self.downgrade(value)?);
            }
            if target == 0 {
                value = step(legacy::down(self, value, legacy()?)?);
                // What leaves must be an object a 2.1.1 party can decode; a value 2.1.1 does not
                // define (a newer connector standard) is kept, and reported.
                let unknown = self.check_legacy(&value).map_err(|e| BridgeError::Refused {
                    kind: self,
                    pointer: e.pointer,
                    reason: e.message,
                })?;
                for loss in unknown {
                    lossy.record(loss.pointer, loss.reason);
                }
            }
        }
        Ok(Converted::new(value, lossy))
    }

    /// Whether `value` decodes as the OCPI 2.1.1 form of this object.
    #[cfg(feature = "v2_1_1")]
    fn check_legacy(self, value: &Value) -> Result<Vec<Loss>, Undecodable> {
        use crate::types::Validate;
        use crate::v2_1_1 as legacy;
        fn read<T: DeserializeOwned + Validate>(value: &Value) -> Result<Vec<Loss>, Undecodable> {
            let object: T = decode::from_value(value)?;
            let violations = object.validate().err();
            Ok(violations
                .iter()
                .flat_map(crate::types::Violations::as_slice)
                .map(|v| Loss {
                    pointer: v.pointer.clone(),
                    // The code and not the message, which may quote the document: accounts are logged.
                    reason: format!("not valid OCPI 2.1.1 ({:?}); kept as it was", v.code),
                })
                .collect())
        }
        match self {
            Self::Location => read::<legacy::locations::Location>(value),
            Self::Evse => read::<legacy::locations::Evse>(value),
            Self::Connector => read::<legacy::locations::Connector>(value),
            Self::Session => read::<legacy::sessions::Session>(value),
            Self::Cdr => read::<legacy::cdrs::Cdr>(value),
            Self::Tariff => read::<legacy::tariffs::Tariff>(value),
            Self::Token => read::<legacy::tokens::Token>(value),
            Self::AuthorizationInfo => read::<legacy::tokens::AuthorizationInfo>(value),
            Self::Credentials => read::<legacy::credentials::Credentials>(value),
            Self::StartSession => read::<legacy::commands::StartSession>(value),
            Self::ReserveNow => read::<legacy::commands::ReserveNow>(value),
            Self::CommandResponse | Self::CommandResult => read::<legacy::commands::CommandResponse>(value),
            Self::ClientInfo => Err(Undecodable {
                pointer: String::new(),
                message: "OCPI 2.1.1 has no Hub Client Info module".to_owned(),
                malformed: false,
            }),
        }
    }

    #[cfg(not(feature = "v2_1_1"))]
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    fn check_legacy(self, _: &Value) -> Result<Vec<Loss>, Undecodable> {
        Ok(Vec::new())
    }

    /// Whether this object is written differently in the two versions.
    ///
    /// False for the two command answers unless one side is OCPI 2.1.1, so an edge can leave
    /// their bodies unbuffered between 2.2.1 and 2.3.0.
    #[must_use]
    pub fn differs(self, from: &VersionNumber, to: &VersionNumber) -> bool {
        from != to
            && (!matches!(self, Self::CommandResponse | Self::CommandResult)
                || [from, to].contains(&&VersionNumber::V2_1_1))
    }

    /// Translates a merge patch field by field.
    ///
    /// A patch is not an object, so it cannot go through [`bridge`](Self::bridge). A field that
    /// is the same in both versions crosses unchanged; one that translates on its own — a
    /// Session's `total_cost`, a field OCPI 2.1.1 names differently — is translated; any other
    /// refuses the whole patch.
    ///
    /// # Errors
    ///
    /// Returns [`BridgeError::Refused`] naming the first field that cannot cross alone: `PUT` the
    /// whole object instead. [`BridgeError::UnknownField`] when `from` does not define the field,
    /// and [`BridgeError::Decode`] when a value is malformed: a `PUT` would not help either.
    pub fn patch(
        self,
        from: &VersionNumber,
        to: &VersionNumber,
        patch: Value,
    ) -> Result<Converted<Value>, BridgeError> {
        if from == to {
            return Ok(Converted::lossless(patch));
        }
        let (Some(source), Some(target)) = (rank(from), rank(to)) else {
            return Err(BridgeError::Unsupported { from: from.clone(), to: to.clone() });
        };
        let Value::Object(mut fields) = patch else { return Ok(Converted::lossless(patch)) };
        let mut lossy = Lossy::none();
        let upward = source < target;
        // The 2.1.1 step comes first going up and last going down.
        let steps: &[bool] = match (source.min(target), source.max(target), upward) {
            (0, 1, _) => &[true],
            (1, 2, _) => &[false],
            (_, _, true) => &[true, false],
            (_, _, false) => &[false, true],
        };
        for &legacy_step in steps {
            let mut out = serde_json::Map::with_capacity(fields.len());
            for (field, value) in fields {
                let unknown = |known_as| BridgeError::UnknownField {
                    version: from.clone(),
                    kind: self,
                    field: field.clone(),
                    known_as,
                };
                let refuse = || BridgeError::Refused {
                    kind: self,
                    pointer: format!("/{field}"),
                    reason: format!(
                        "a PATCH cannot carry `{field}` between OCPI {from} and OCPI {to}; send the whole object with \
                         PUT instead"
                    ),
                };
                if legacy_step {
                    match legacy::patch_field(self, &field, upward) {
                        PatchField::Same => out.insert(field, value),
                        PatchField::Renamed(name) => out.insert(name.to_owned(), value),
                        PatchField::Translated => {
                            let (name, value) = legacy::patch_value(self, &field, value, upward, &mut lossy);
                            out.insert(name, value)
                        }
                        PatchField::Refused => return Err(refuse()),
                        PatchField::Unknown => {
                            let known_as = match legacy::patch_field(self, &field, !upward) {
                                PatchField::Renamed(name) => Some(name),
                                _ => None,
                            };
                            return Err(unknown(known_as));
                        }
                    };
                } else if self == Self::Session && field == "total_cost" && !value.is_null() {
                    let price = if upward {
                        up::<crate::v2_2_1::types::Price, crate::v2_3_0::types::Price>(self, value)
                    } else {
                        down::<crate::v2_3_0::types::Price, crate::v2_2_1::types::Price>(self, value)
                    };
                    let price = price.map_err(|error| match error {
                        BridgeError::Decode { kind, pointer, message, .. } => BridgeError::Decode {
                            version: from.clone(),
                            kind,
                            pointer: format!("/total_cost{pointer}"),
                            message,
                        },
                        other => other,
                    })?;
                    lossy.absorb("/total_cost", price.lossy);
                    out.insert(field, price.value);
                } else if upward && self.new_in_2_3_0().contains(&field.as_str()) {
                    return Err(unknown(None));
                } else if self.divergent_fields().contains(&field.as_str()) && field != "total_cost" {
                    return Err(refuse());
                } else {
                    out.insert(field, value);
                }
            }
            fields = out;
        }
        Ok(Converted::new(Value::Object(fields), lossy))
    }

    /// Translates a request body: a merge patch field by field, anything else as a whole.
    ///
    /// The server edge and the hub both take the verdict from here, so a document is judged the
    /// same whichever way it came.
    #[cfg(any(feature = "server", feature = "hub"))]
    pub(crate) fn carry_request(
        self,
        is_patch: bool,
        from: &VersionNumber,
        to: &VersionNumber,
        body: Value,
        parties: Option<&Parties>,
    ) -> Result<Converted<Value>, Uncarried> {
        let carried =
            if is_patch { self.patch(from, to, body) } else { self.bridge_with(from, to, body, parties) };
        carried.map_err(|error| match error {
            BridgeError::Unsupported { .. } | BridgeError::PartiesRequired { .. } => {
                Uncarried::Crossing(error)
            }
            // A whole object that is refused lacks what its own version requires; a patch that is
            // refused may be correct.
            BridgeError::Refused { .. } if is_patch => Uncarried::Crossing(error),
            _ => Uncarried::Sender(error),
        })
    }

    /// The [`divergent_fields`](Self::divergent_fields) of a patchable object that 2.2.1 does not
    /// have at all.
    const fn new_in_2_3_0(self) -> &'static [&'static str] {
        match self {
            Self::Location => &["parking_places", "help_phone"],
            Self::Evse => &["parking", "accepted_service_providers"],
            Self::Connector => &["capabilities"],
            _ => &[],
        }
    }

    /// The top-level fields of this object whose shape or presence differs between 2.2.1 and
    /// 2.3.0.
    ///
    /// Everything else is byte-identical between those two, which is what lets
    /// [`patch`](Self::patch) pass a field outside this list unchanged.
    ///
    /// Checked against the fixture corpus: every 2.2.1 spec example is carried to 2.3.0 and back,
    /// and no field outside its object's list may move.
    #[must_use]
    pub const fn divergent_fields(self) -> &'static [&'static str] {
        match self {
            Self::Location => &["evses", "parking_places", "help_phone"],
            Self::Evse => &["connectors", "parking", "accepted_service_providers"],
            Self::Connector => &["capabilities"],
            Self::Session => &["total_cost"],
            Self::Cdr => &[
                "tariffs",
                "booking_id",
                "total_cost",
                "total_fixed_cost",
                "total_energy_cost",
                "total_time_cost",
                "total_parking_cost",
                "total_reservation_cost",
            ],
            // `preauthorize_amount` has no 2.2.1 counterpart: a patch that writes it must not cross
            // the version boundary.
            Self::Tariff => &["min_price", "max_price", "tax_included", "preauthorize_amount"],
            Self::Credentials => &["roles", "hub_party_id"],
            Self::ClientInfo => &["role"],
            // A `TokenType` that 2.2.1 does not know keeps its text in a `Custom` variant, so the
            // string on the wire is the same in both versions and nothing here moves.
            Self::Token
            | Self::AuthorizationInfo
            | Self::StartSession
            | Self::ReserveNow
            | Self::CommandResponse
            | Self::CommandResult => &[],
        }
    }

    /// The object an endpoint carries, or `None` when it is the same in both versions.
    ///
    /// `path` is what follows the module's endpoint URL, with or without surrounding slashes and
    /// without a query string — `LOC1/3256` on a Locations Sender interface, `NL/TNM/LOC1` on the
    /// Receiver one. `None` means "nothing to do": either the endpoint carries an object that did
    /// not change between the versions, or it carries no object at all.
    ///
    /// Spec: 2.3.0 §mod_locations, §mod_sessions, §mod_cdrs, §mod_tariffs, §mod_tokens,
    /// §mod_commands, §credentials, §mod_hub_client_info
    #[must_use]
    pub fn for_endpoint(
        module: &ModuleId,
        interface: InterfaceRole,
        path: &str,
        payload: Payload,
    ) -> Option<Self> {
        let segments: Vec<&str> =
            path.split('?').next().unwrap_or("").split('/').filter(|s| !s.is_empty()).collect();
        // A Receiver interface addresses a client-owned object, so its path starts with the two
        // owner segments the Sender interface does not have.
        let owned = interface == InterfaceRole::Receiver;
        match module {
            ModuleId::Locations => match (segments.len(), owned) {
                (0 | 1, false) | (3, true) => Some(Self::Location),
                (2, false) | (4, true) => Some(Self::Evse),
                (3, false) | (5, true) => Some(Self::Connector),
                _ => None,
            },
            ModuleId::Sessions => match (segments.len(), owned) {
                (0, false) | (3, true) => Some(Self::Session),
                // `{session_id}/charging_preferences` carries a ChargingPreferences, unchanged.
                _ => None,
            },
            // The Receiver interface takes a POST of one CDR and a GET of one by id; the Sender
            // interface lists them.
            ModuleId::Cdrs => (segments.len() <= 1).then_some(Self::Cdr),
            ModuleId::Tariffs => match (segments.len(), owned) {
                (0, false) | (3, true) => Some(Self::Tariff),
                _ => None,
            },
            ModuleId::Tokens => match (segments.last(), owned) {
                // The request is a `LocationReferences`, unchanged; the response is the decision.
                (Some(&"authorize"), false) => {
                    (payload == Payload::Response).then_some(Self::AuthorizationInfo)
                }
                _ => match (segments.len(), owned) {
                    (0, false) | (3, true) => Some(Self::Token),
                    _ => None,
                },
            },
            // The request bodies arrive on the Receiver interface and two of the five carry a
            // Token; its answer is a `CommandResponse`. The Sender interface's
            // `{command}/{unique_id}` takes the asynchronous `CommandResult`, whatever the command.
            ModuleId::Commands => match (payload, owned, segments.first()) {
                (Payload::Request, true, Some(&"START_SESSION")) => Some(Self::StartSession),
                (Payload::Request, true, Some(&"RESERVE_NOW")) => Some(Self::ReserveNow),
                (Payload::Response, true, Some(_)) => Some(Self::CommandResponse),
                (Payload::Request, false, Some(_)) => Some(Self::CommandResult),
                _ => None,
            },
            ModuleId::Credentials => segments.is_empty().then_some(Self::Credentials),
            ModuleId::HubClientInfo => match (segments.len(), owned) {
                (0, false) | (2, true) => Some(Self::ClientInfo),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn location_2_2_1() -> Value {
        json!({
            "country_code": "BE", "party_id": "BEC", "id": "LOC1", "publish": true,
            "address": "F.Rooseveltlaan 3A", "city": "Gent", "country": "BEL",
            "coordinates": {"latitude": "51.047599", "longitude": "3.729944"},
            "time_zone": "Europe/Brussels", "last_updated": "2019-06-24T12:39:09Z"
        })
    }

    #[test]
    fn a_page_reports_each_objects_losses_under_its_own_index() {
        let mut location = location_2_2_1();
        let page = Value::Array(vec![location.clone(), location.clone()]);
        let up = ObjectKind::Location.bridge(&VersionNumber::V2_2_1, &VersionNumber::V2_3_0, page).unwrap();
        assert!(up.lossy.is_empty(), "2.2.1 → 2.3.0 adds fields, it does not drop them");

        // Give the second one something 2.2.1 cannot hold, and carry the page back.
        location["help_phone"] = json!("+3212345678");
        let up = ObjectKind::Location
            .bridge(&VersionNumber::V2_2_1, &VersionNumber::V2_3_0, location_2_2_1())
            .unwrap();
        let mut with_phone = up.value.clone();
        with_phone["help_phone"] = json!("+3212345678");
        let page = Value::Array(vec![up.value, with_phone]);
        let down = ObjectKind::Location.bridge(&VersionNumber::V2_3_0, &VersionNumber::V2_2_1, page).unwrap();
        assert_eq!(down.lossy.len(), 1);
        assert_eq!(down.lossy.as_slice()[0].pointer, "/1/help_phone");
    }

    #[test]
    fn a_version_to_itself_is_the_identity_and_costs_nothing() {
        let value = location_2_2_1();
        let same = ObjectKind::Location
            .bridge(&VersionNumber::V2_2_1, &VersionNumber::V2_2_1, value.clone())
            .unwrap();
        assert_eq!(same.value, value);
        assert!(same.lossy.is_empty());
    }

    #[test]
    fn a_crossing_this_build_cannot_make_is_refused_rather_than_guessed_at() {
        let error = ObjectKind::Location
            .bridge(&VersionNumber::V2_2, &VersionNumber::V2_3_0, location_2_2_1())
            .unwrap_err();
        assert!(matches!(error, BridgeError::Unsupported { .. }), "{error}");
        assert!(!bridgeable(&VersionNumber::V2_2, &VersionNumber::V2_3_0));
        assert!(bridgeable(&VersionNumber::V2_2_1, &VersionNumber::V2_3_0));
        assert!(bridgeable(&VersionNumber::V2_1_1, &VersionNumber::V2_1_1));
    }

    #[cfg(feature = "v2_1_1")]
    #[test]
    fn a_2_1_1_document_crosses_only_when_told_whose_it_is() {
        assert!(bridgeable(&VersionNumber::V2_1_1, &VersionNumber::V2_3_0));
        assert!(!bridgeable_without_parties(&VersionNumber::V2_1_1, &VersionNumber::V2_3_0));
        let error = ObjectKind::Location
            .bridge(&VersionNumber::V2_1_1, &VersionNumber::V2_3_0, json!({"id": "LOC1"}))
            .unwrap_err();
        assert!(matches!(error, BridgeError::PartiesRequired { .. }), "{error}");
    }

    #[test]
    fn a_document_that_is_not_the_object_the_endpoint_carries_is_named_as_such() {
        let error = ObjectKind::Tariff
            .bridge(&VersionNumber::V2_2_1, &VersionNumber::V2_3_0, json!({"id": "1"}))
            .unwrap_err();
        match error {
            BridgeError::Decode { kind, version, .. } => {
                assert_eq!(kind, ObjectKind::Tariff);
                assert_eq!(version, VersionNumber::V2_2_1);
            }
            other => panic!("{other}"),
        }
    }

    /// The names a patch is refused for, held against the typed models: one said to be unknown to a
    /// version must land in that object's `extensions`, and one merely refused must not.
    #[cfg(all(feature = "v2_1_1", feature = "testkit"))]
    #[test]
    fn a_patch_field_is_unknown_exactly_when_the_typed_model_does_not_have_it() {
        use crate::testkit::sample;
        use crate::{v2_1_1, v2_2_1, v2_3_0};

        type Undocumented = fn(&Value, &str) -> bool;
        fn undocumented<T: DeserializeOwned + Serialize>(sample: &Value, field: &str) -> bool {
            // No OCPI field takes an array of arrays, so a documented one fails to decode.
            let odd = json!([[0]]);
            let mut with = sample.clone();
            with[field] = odd.clone();
            serde_json::from_value::<T>(with)
                .is_ok_and(|object| serde_json::to_value(object).is_ok_and(|object| object[field] == odd))
        }
        let old = |kind: ObjectKind, value: Value| {
            kind.bridge(&VersionNumber::V2_3_0, &VersionNumber::V2_2_1, value).unwrap().value
        };
        let location = serde_json::to_value(sample::location("LOC1").unwrap()).unwrap();
        let session = serde_json::to_value(sample::session("S1").unwrap()).unwrap();
        let token = serde_json::to_value(sample::token("T1").unwrap()).unwrap();
        let legacy = serde_json::to_value(sample::v2_1_1::location("LOC1").unwrap()).unwrap();
        let evse = |l: &Value| l["evses"][0].clone();
        let connector = |l: &Value| l["evses"][0]["connectors"][0].clone();

        let mut names: Vec<String> = Vec::new();
        for object in [&location, &evse(&location), &connector(&location), &session, &token, &legacy] {
            names.extend(object.as_object().unwrap().keys().cloned());
        }
        for name in [
            "auth_id",
            "cdr_token",
            "location",
            "location_id",
            "authorization_reference",
            "start_datetime",
            "end_datetime",
            "start_date_time",
            "end_date_time",
            "total_cost",
            "voltage",
            "amperage",
            "max_voltage",
            "max_amperage",
            "tariff_id",
            "tariff_ids",
            "max_electric_power",
            "contract_id",
            "group_id",
            "default_profile_type",
            "energy_contract",
            "type",
            "parking_type",
            "publish",
            "publish_allowed_to",
            "state",
            "time_zone",
            "postal_code",
            "opening_times",
            "energy_mix",
            "help_phone",
            "parking_places",
            "parking",
            "accepted_service_providers",
            "capabilities",
            "evses",
            "connectors",
            "evse_uid",
            "connector_id",
            "country_code",
            "party_id",
        ] {
            names.push(name.to_owned());
        }
        let cases: [(ObjectKind, VersionNumber, Value, Undocumented); 10] = [
            (
                ObjectKind::Location,
                VersionNumber::V2_1_1,
                legacy.clone(),
                undocumented::<v2_1_1::locations::Location>,
            ),
            (ObjectKind::Evse, VersionNumber::V2_1_1, evse(&legacy), undocumented::<v2_1_1::locations::Evse>),
            (
                ObjectKind::Connector,
                VersionNumber::V2_1_1,
                connector(&legacy),
                undocumented::<v2_1_1::locations::Connector>,
            ),
            (
                ObjectKind::Session,
                VersionNumber::V2_1_1,
                serde_json::to_value(sample::v2_1_1::session("S1").unwrap()).unwrap(),
                undocumented::<v2_1_1::sessions::Session>,
            ),
            (
                ObjectKind::Token,
                VersionNumber::V2_1_1,
                serde_json::to_value(sample::v2_1_1::token("T1").unwrap()).unwrap(),
                undocumented::<v2_1_1::tokens::Token>,
            ),
            (
                ObjectKind::Location,
                VersionNumber::V2_2_1,
                old(ObjectKind::Location, location.clone()),
                undocumented::<v2_2_1::locations::Location>,
            ),
            (
                ObjectKind::Evse,
                VersionNumber::V2_2_1,
                old(ObjectKind::Evse, evse(&location)),
                undocumented::<v2_2_1::locations::Evse>,
            ),
            (
                ObjectKind::Connector,
                VersionNumber::V2_2_1,
                old(ObjectKind::Connector, connector(&location)),
                undocumented::<v2_2_1::locations::Connector>,
            ),
            (
                ObjectKind::Session,
                VersionNumber::V2_3_0,
                session.clone(),
                undocumented::<v2_3_0::sessions::Session>,
            ),
            (ObjectKind::Token, VersionNumber::V2_3_0, token.clone(), undocumented::<v2_3_0::tokens::Token>),
        ];
        let (mut unknown, mut refused) = (0, 0);
        for (kind, from, sample, undocumented) in cases {
            let to =
                if from == VersionNumber::V2_3_0 { VersionNumber::V2_1_1 } else { VersionNumber::V2_3_0 };
            for name in &names {
                match kind.patch(&from, &to, json!({ name: null })) {
                    Err(BridgeError::UnknownField { known_as, .. }) => {
                        unknown += 1;
                        assert!(undocumented(&sample, name), "OCPI {from} {kind} has `{name}`");
                        if let Some(real) = known_as {
                            assert!(!undocumented(&sample, real), "OCPI {from} {kind} has no `{real}`");
                        }
                    }
                    Err(BridgeError::Refused { .. }) => {
                        refused += 1;
                        assert!(!undocumented(&sample, name), "OCPI {from} {kind} has no `{name}`");
                    }
                    _ => {}
                }
            }
        }
        assert!(unknown > 30 && refused > 10, "{unknown} unknown, {refused} refused");
    }

    #[test]
    fn an_absent_data_field_survives() {
        let out =
            ObjectKind::Cdr.bridge(&VersionNumber::V2_3_0, &VersionNumber::V2_2_1, Value::Null).unwrap();
        assert_eq!(out.value, Value::Null);
    }

    #[test]
    fn the_locations_url_shapes_name_the_object_they_carry() {
        let sender = |p: &str| {
            ObjectKind::for_endpoint(&ModuleId::Locations, InterfaceRole::Sender, p, Payload::Response)
        };
        assert_eq!(sender(""), Some(ObjectKind::Location));
        assert_eq!(sender("LOC1"), Some(ObjectKind::Location));
        assert_eq!(sender("LOC1/3256"), Some(ObjectKind::Evse));
        assert_eq!(sender("/LOC1/3256/1/"), Some(ObjectKind::Connector));

        let receiver = |p: &str| {
            ObjectKind::for_endpoint(&ModuleId::Locations, InterfaceRole::Receiver, p, Payload::Request)
        };
        assert_eq!(receiver("NL/TNM/LOC1"), Some(ObjectKind::Location));
        assert_eq!(receiver("NL/TNM/LOC1/3256"), Some(ObjectKind::Evse));
        assert_eq!(receiver("NL/TNM/LOC1/3256/1"), Some(ObjectKind::Connector));
    }

    #[test]
    fn the_two_endpoints_whose_halves_differ_are_told_apart() {
        // `POST {tokens}/{uid}/authorize` sends a LocationReferences and gets a decision back.
        let authorize = |payload| {
            ObjectKind::for_endpoint(&ModuleId::Tokens, InterfaceRole::Sender, "012345/authorize", payload)
        };
        assert_eq!(authorize(Payload::Request), None);
        assert_eq!(authorize(Payload::Response), Some(ObjectKind::AuthorizationInfo));

        // A command's response is a `CommandResponse`, which differs only in OCPI 2.1.1.
        let command = |name: &str, payload| {
            ObjectKind::for_endpoint(&ModuleId::Commands, InterfaceRole::Receiver, name, payload)
        };
        assert_eq!(command("START_SESSION", Payload::Request), Some(ObjectKind::StartSession));
        assert_eq!(command("RESERVE_NOW", Payload::Request), Some(ObjectKind::ReserveNow));
        assert_eq!(command("STOP_SESSION", Payload::Request), None);
        assert_eq!(command("START_SESSION", Payload::Response), Some(ObjectKind::CommandResponse));

        // The result of a command posted to the Sender's callback is a `CommandResult`; its path
        // names the command it answers, not the object it carries.
        for name in ["START_SESSION/1234", "RESERVE_NOW/1234"] {
            assert_eq!(
                ObjectKind::for_endpoint(&ModuleId::Commands, InterfaceRole::Sender, name, Payload::Request),
                Some(ObjectKind::CommandResult),
                "{name}"
            );
        }
        let (old, new, legacy) = (VersionNumber::V2_2_1, VersionNumber::V2_3_0, VersionNumber::V2_1_1);
        assert!(!ObjectKind::CommandResult.differs(&old, &new), "nothing to buffer between 2.2.1 and 2.3.0");
        assert!(ObjectKind::CommandResult.differs(&legacy, &new));
        assert!(ObjectKind::Token.differs(&old, &new));
    }

    #[test]
    fn an_endpoint_whose_object_did_not_change_asks_for_no_work() {
        let query = |module| ObjectKind::for_endpoint(module, InterfaceRole::Sender, "", Payload::Response);
        assert_eq!(query(&ModuleId::ChargingProfiles), None);
        assert_eq!(query(&ModuleId::Payments), None);
        assert_eq!(query(&ModuleId::Versions), None);
        assert_eq!(
            ObjectKind::for_endpoint(
                &ModuleId::Sessions,
                InterfaceRole::Sender,
                "SESS1/charging_preferences",
                Payload::Request,
            ),
            None,
        );
    }
}
