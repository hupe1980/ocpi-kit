//! Forwarding one request through the hub, and fanning one out.

use http::Method;
use tracing::Instrument as _;

use crate::client::Transport;
use crate::convert::wire::{ObjectKind, Payload, Uncarried, bridgeable_without_parties as bridgeable};
use crate::convert::{Converted, Lossy};
use crate::transport::{
    OcpiError, OcpiRequest, OcpiResponse, RequestIds, RoutingHeaders, RoutingScenario, StatusCode,
};
use crate::types::{PartyRef, Url};
use crate::{InterfaceRole, ModuleId, VersionNumber};

use super::routing_table::RoutingTable;
use crate::server::{AuthenticatedPeer, OcpiErrorResponse, ServerConfig, classify_path};

/// What the hub was asked to relay.
#[derive(Debug)]
pub struct Forwardable {
    /// The HTTP method of the incoming request.
    pub method: Method,
    /// The module it addresses.
    pub module: ModuleId,
    /// Which interface of that module.
    pub interface: InterfaceRole,
    /// The path below the module endpoint, e.g. `NL/TNM/LOC1`.
    pub path: String,
    /// The query string, without the leading `?`.
    pub query: Option<String>,
    /// The routing headers as they arrived.
    pub routing: RoutingHeaders,
    /// The IDs as they arrived. The hub renews the request ID and keeps the correlation ID.
    pub ids: RequestIds,
    /// The request body, if any.
    pub body: Option<Vec<u8>>,
    /// The OCPI version the body is written in — the version of the endpoint it arrived on.
    ///
    /// A hub is the one place where the two ends of a conversation need not agree on it, so the
    /// forwarder translates between this and whatever the receiving platform speaks. See
    /// [`Forwarder::relay`].
    pub version: VersionNumber,
}

impl Forwardable {
    /// The request a connected platform sent, ready to forward — or why it must not be.
    ///
    /// `parts.uri` is the path **below the version base** the hub publishes, which is what a
    /// handler sees under `axum::Router::nest`. The module, the interface and the path below the
    /// module are read with the rule the router mounts and advertises its own interfaces with:
    /// under [`ServerConfig::receiver_path_prefix`] is a Receiver interface, anything else a
    /// Sender interface. The query is kept, a missing `X-Request-ID` is generated, and an empty
    /// body is no body.
    ///
    /// # Errors
    ///
    /// Refused with an [`OcpiErrorResponse`] carrying the request's IDs, so a handler answers
    /// with `?`:
    ///
    /// * the sender is not the platform's: `OCPI-from-*` names a party `peer` did not register —
    ///   `2001`. *"OCPI-from-country-code / OCPI-from-party-id: … the connected party this message
    ///   is sent from."* A hub that relays it vouches for a sender it never checked;
    /// * no `OCPI-from-*` headers — `2001`; a routed message names its sender;
    /// * a configuration module — `2001`. *"Credentials, Versions and Hub Client Info are not to
    ///   be routed"*;
    /// * `CREDENTIALS_TOKEN_A` on a functional module — HTTP 401, as the router answers;
    /// * no module segment, or a `config` without a receiver prefix, under which Sender and
    ///   Receiver paths cannot be told apart — `2001`.
    ///
    /// A hub peering with another hub, which sends for parties it does not hold, builds the
    /// `Forwardable` by hand instead.
    ///
    /// Spec: 2.3.0 §transport_and_format_message_routing
    pub fn from_request(
        parts: &http::request::Parts,
        body: &[u8],
        peer: &AuthenticatedPeer,
        version: VersionNumber,
        config: &ServerConfig,
    ) -> Result<Self, OcpiErrorResponse> {
        let ids = RequestIds::from_headers_or_generate(&parts.headers);
        let refuse = |error: OcpiError| OcpiErrorResponse::new(error).with_ids(ids.clone());
        let unroutable = |why: String| refuse(OcpiError::NotRoutable(why));

        let Some(prefix) = config.receiver_prefix() else {
            return Err(unroutable(
                "this hub publishes no receiver prefix, so a Sender and a Receiver path cannot be told apart"
                    .to_owned(),
            ));
        };
        let path = parts.uri.path();
        let Some((module, prefixed, below)) = classify_path(Some(prefix), path) else {
            return Err(unroutable(format!("{path} names no module")));
        };
        if module.is_configuration() {
            return Err(unroutable(format!("the {module} module is not routed")));
        }
        peer.check_scope(&module).map_err(refuse)?;
        let Some(routing) = RoutingHeaders::from_headers(&parts.headers) else {
            return Err(unroutable("a routed request names its sender in OCPI-from-*".to_owned()));
        };
        if !peer.owns(&routing.from) {
            return Err(unroutable(format!(
                "OCPI-from {} is not a party this platform registered",
                routing.from
            )));
        }

        Ok(Self {
            method: parts.method.clone(),
            module,
            interface: if prefixed { InterfaceRole::Receiver } else { InterfaceRole::Sender },
            path: below,
            query: parts.uri.query().map(str::to_owned),
            routing,
            ids,
            body: (!body.is_empty()).then(|| body.to_vec()),
            version,
        })
    }

    /// The scenario this request is, from its headers and method.
    ///
    /// > *To send a Broadcast Push, the client uses the party-id and country-code of the Hub in
    /// > the 'OCPI-to-' headers.*
    /// >
    /// > *When … the requesting party does not know the destination of a request, the 'OCPI-to-'
    /// > headers can be omitted.*
    /// >
    /// > *To request a GET All from a Hub, the client uses the party-id and country-code of the
    /// > Hub in the 'OCPI-to-' headers, and calls the GET method on the Sender interface.*
    ///
    /// # Why this can fail
    ///
    /// Addressing the hub itself is the one ambiguous case: it means a Broadcast Push for a
    /// write and a GET All for a `GET` on a Sender interface, and the two remaining combinations
    /// are not scenarios at all.
    ///
    /// > *GET SHALL NOT be used in combination with Broadcast Push. If the requesting party wants
    /// > to GET information of which it does not know the receiving party, an Open Routing
    /// > Request MUST be used.*
    ///
    /// A `GET` on a Receiver interface addressed to the hub is therefore refused rather than
    /// quietly broadcast — the sender is told to omit the `OCPI-to-` headers instead — and so is
    /// a write addressed to the hub on a Sender interface, which is neither a push to the
    /// connected parties nor a read to merge.
    ///
    /// # Errors
    ///
    /// Returns [`OcpiError::NotRoutable`], a `2001`, for those two combinations.
    ///
    /// Spec: 2.3.0 §transport_and_format_message_routing
    pub fn scenario(&self, hub: &PartyRef) -> Result<RoutingScenario, OcpiError> {
        match &self.routing.to {
            None => Ok(RoutingScenario::OpenRoutingRequest),
            Some(to) if to == hub => match (self.method == Method::GET, self.interface) {
                (true, InterfaceRole::Sender) => Ok(RoutingScenario::GetAllViaHub { hub: hub.clone() }),
                (false, InterfaceRole::Receiver) => Ok(RoutingScenario::BroadcastPush { hub: hub.clone() }),
                (true, InterfaceRole::Receiver) => Err(OcpiError::NotRoutable(
                    "a GET addressed to the hub on a Receiver interface is neither a GET All (which is \
                     a GET on a Sender interface) nor a Broadcast Push (which SHALL NOT be a \
                     GET); omit the OCPI-to- headers to make it an Open Routing Request"
                        .to_owned(),
                )),
                (false, InterfaceRole::Sender) => Err(OcpiError::NotRoutable(format!(
                    "a {} addressed to the hub on a Sender interface is not a scenario the \
                     specification defines; address the receiving party directly, or omit the \
                     OCPI-to- headers for an Open Routing Request",
                    self.method
                ))),
            },
            Some(_) => Ok(RoutingScenario::Direct),
        }
    }

    /// The URL this request becomes at `base`, the receiving platform's endpoint for the module.
    #[must_use]
    pub fn url_at(&self, base: &Url) -> Url {
        let url = if self.path.is_empty() { base.clone() } else { base.join(&self.path) };
        match &self.query {
            Some(query) if !query.is_empty() => url.with_query(query),
            _ => url,
        }
    }
}

/// The outcome of relaying one request to one party.
#[derive(Debug)]
pub struct Relayed {
    /// The party the request went to.
    pub party: PartyRef,
    /// What came back, or why nothing did.
    pub outcome: Result<OcpiResponse<serde_json::Value>, OcpiError>,
}

impl Relayed {
    /// Whether the party answered with a success status code.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.outcome.as_ref().is_ok_and(OcpiResponse::is_success)
    }
}

/// What a hub does with a message between two versions it has no conversions for — today, anything
/// involving OCPI 2.1.1 or a version this crate does not model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unbridgeable {
    /// Refuse the message, with a `2001` naming both versions. The default.
    ///
    /// Handing a 2.1.1 object to a 2.3.0 party — where a cost is a bare number rather than a
    /// `Price`, and no object carries its owner — produces a document the receiver misreads rather
    /// than rejects.
    #[default]
    Refuse,
    /// Relay the bytes unchanged, for a hub that is deliberately a pipe between parties that
    /// understand each other by some arrangement this crate does not model.
    RelayVerbatim,
}

/// How many parties a fan-out contacts at once, unless configured otherwise.
///
/// A Broadcast Push to fifty connected platforms, one at a time, with the client's timeout on
/// each, takes as long as the slowest fifty put together — and the sender is waiting for all of
/// it. Sixteen at a time keeps a hub's own connection pool and its partners' rate limits in view
/// while making the fan-out bounded by the slowest party rather than by their sum.
pub const DEFAULT_FANOUT_CONCURRENCY: usize = 16;

/// Relays requests to the platforms in a [`RoutingTable`].
#[derive(Debug)]
pub struct Forwarder<'a> {
    transport: &'a Transport,
    table: &'a RoutingTable,
    hub: PartyRef,
    unbridgeable: Unbridgeable,
    report_losses: bool,
    concurrency: usize,
}

impl<'a> Forwarder<'a> {
    /// A forwarder for the hub party `hub`.
    #[must_use]
    pub fn new(transport: &'a Transport, table: &'a RoutingTable, hub: PartyRef) -> Self {
        Self {
            transport,
            table,
            hub,
            unbridgeable: Unbridgeable::default(),
            report_losses: true,
            concurrency: DEFAULT_FANOUT_CONCURRENCY,
        }
    }

    /// How many parties a Broadcast Push or a GET All contacts at once.
    ///
    /// Defaults to [`DEFAULT_FANOUT_CONCURRENCY`]. `0` is read as `1`, which is a strictly
    /// sequential fan-out.
    #[must_use]
    pub const fn with_concurrency(mut self, parties: usize) -> Self {
        self.concurrency = if parties == 0 { 1 } else { parties };
        self
    }

    /// What to do with a message between two versions this build cannot translate.
    #[must_use]
    pub const fn on_unbridgeable(mut self, policy: Unbridgeable) -> Self {
        self.unbridgeable = policy;
        self
    }

    /// Whether a translation's losses are appended to the response's `status_message`. On by
    /// default; switch it off for a peer that treats `status_message` as machine-readable.
    #[must_use]
    pub const fn report_losses(mut self, report: bool) -> Self {
        self.report_losses = report;
        self
    }

    /// The hub's own party reference.
    #[must_use]
    pub const fn hub(&self) -> &PartyRef {
        &self.hub
    }

    /// Relays one request to the party the `OCPI-to-*` headers name.
    ///
    /// The forwarded request gets a **new** `X-Request-ID` and the **same** `X-Correlation-ID`:
    ///
    /// > *When a Hub forwards a request to a party, the request to this party SHALL contain a new
    /// > unique value in the X-Request-ID HTTP header, not a copy … the request SHALL contain the
    /// > same X-Correlation-ID HTTP header.*
    ///
    /// # Errors
    ///
    /// Returns the `4xxx` code that fits: `4001` when the destination is unknown, `4003` when it
    /// is not connected, `4002` on a timeout, `4000` otherwise.
    ///
    /// Spec: 2.3.0 §transport_and_format_unique_messageg_ids, §status_codes_4xxx_hub_errors
    pub async fn relay(&self, request: &Forwardable, to: &PartyRef, routing: RoutingHeaders) -> Relayed {
        // The outgoing request's span, with its new request id, is a child of this one: together
        // they say which incoming request it belongs to.
        let span = tracing::info_span!(
            "ocpi.relay",
            http.request.method = %request.method,
            ocpi.version = %request.version,
            ocpi.module = %request.module,
            ocpi.interface = %request.interface,
            ocpi.request_id = request.ids.request_id.as_str(),
            ocpi.correlation_id = request.ids.correlation_id.as_str(),
            ocpi.from = %request.routing.from,
            ocpi.to = %to,
            ocpi.status_code = tracing::field::Empty,
        );
        let relayed = self.send(request, to, routing).instrument(span.clone()).await;
        let status = match &relayed.outcome {
            Ok(response) => response.status_code,
            Err(error) => error.status_code(),
        };
        span.record("ocpi.status_code", status.get());
        relayed
    }

    async fn send(&self, request: &Forwardable, to: &PartyRef, routing: RoutingHeaders) -> Relayed {
        let target = self.table.with_platform(to, |platform| {
            platform.peer.endpoint_url(&request.module, request.interface).cloned().map(|base| {
                (
                    base,
                    platform.peer.token().clone(),
                    platform.peer.quirks().clone(),
                    platform.peer.version().clone(),
                )
            })
        });

        let (base, token, quirks, their_version) = match target {
            Err(e) => return Relayed { party: to.clone(), outcome: Err(e) },
            Ok(None) => {
                return Relayed {
                    party: to.clone(),
                    outcome: Err(OcpiError::Remote {
                        status_code: StatusCode::UNKNOWN_RECEIVER,
                        status_message: Some(format!(
                            "{to} does not implement the {} interface of {}",
                            request.interface, request.module
                        )),
                    }),
                };
            }
            Ok(Some(target)) => target,
        };

        let outgoing_body = match self.carry_request(request, &their_version) {
            Ok(body) => body,
            Err(e) => return Relayed { party: to.clone(), outcome: Err(e) },
        };

        let mut outgoing =
            OcpiRequest::new(request.method.clone(), request.url_at(&base), request.module.clone())
                .within(&base)
                .routed(routing)
                .with_ids(request.ids.forwarded());
        outgoing.body = outgoing_body.value;

        let outcome = self
            .transport
            .send_with_headers::<serde_json::Value>(&outgoing, &token, &quirks)
            .await
            .map(|(response, _)| response)
            .map_err(map_hub_error);

        let outcome = outcome
            .and_then(|response| self.carry_response(request, &their_version, response, outgoing_body.lossy));

        Relayed { party: to.clone(), outcome }
    }

    /// Rewrites a request body into the version the receiving platform speaks.
    ///
    /// Costs nothing when the two platforms agree, the request has no body, or the endpoint
    /// carries an object whose wire format did not change.
    fn carry_request(
        &self,
        request: &Forwardable,
        their_version: &VersionNumber,
    ) -> Result<Converted<Option<Vec<u8>>>, OcpiError> {
        let Some(body) = request.body.as_ref() else { return Ok(Converted::lossless(None)) };
        if request.version == *their_version {
            return Ok(Converted::lossless(Some(body.clone())));
        }
        let Some(kind) =
            ObjectKind::for_endpoint(&request.module, request.interface, &request.path, Payload::Request)
                .filter(|kind| kind.differs(&request.version, their_version))
        else {
            return Ok(Converted::lossless(Some(body.clone())));
        };
        if !bridgeable(&request.version, their_version) {
            return self
                .refuse_or_relay(&request.version, their_version)
                .map(|()| Converted::lossless(Some(body.clone())));
        }
        let value: serde_json::Value =
            serde_json::from_slice(body).map_err(|e| OcpiError::MalformedJson(e.to_string()))?;
        let is_patch = request.method == Method::PATCH;
        let converted =
            kind.carry_request(is_patch, &request.version, their_version, value, None).map_err(|error| {
                let (status_code, error) = match error {
                    Uncarried::Sender(e) => (StatusCode::INVALID_PARAMETERS, e),
                    Uncarried::Crossing(e) => (StatusCode::HUB_ERROR, e),
                };
                OcpiError::Remote { status_code, status_message: Some(error.to_string()) }
            })?;
        let bytes =
            serde_json::to_vec(&converted.value).map_err(|e| OcpiError::MalformedJson(e.to_string()))?;
        Ok(Converted::new(Some(bytes), converted.lossy))
    }

    /// Rewrites the `data` of a response back into the version the requesting party speaks.
    ///
    /// `lossy` carries what the outbound leg cost: from the requesting party's side the two legs
    /// are one exchange, so they share one `status_message`.
    fn carry_response(
        &self,
        request: &Forwardable,
        their_version: &VersionNumber,
        mut response: OcpiResponse<serde_json::Value>,
        mut lossy: Lossy,
    ) -> Result<OcpiResponse<serde_json::Value>, OcpiError> {
        let data = response.data.take();
        let Some(data) = data else {
            return Ok(self.annotate(response, lossy));
        };
        let kind = if request.version == *their_version {
            None
        } else {
            ObjectKind::for_endpoint(&request.module, request.interface, &request.path, Payload::Response)
                .filter(|kind| kind.differs(their_version, &request.version))
        };
        match kind {
            None => response.data = Some(data),
            // The outbound leg already applied `Unbridgeable` to this pair; reaching here means it
            // said to relay verbatim, and the answer travels back the same way.
            Some(_) if !bridgeable(their_version, &request.version) => {
                self.refuse_or_relay(their_version, &request.version)?;
                response.data = Some(data);
            }
            Some(kind) => {
                let converted =
                    kind.bridge(their_version, &request.version, data).map_err(|e| OcpiError::Remote {
                        status_code: StatusCode::HUB_ERROR,
                        status_message: Some(e.to_string()),
                    })?;
                lossy.absorb("/data", converted.lossy);
                response.data = Some(converted.value);
            }
        }
        Ok(self.annotate(response, lossy))
    }

    /// Appends a translation's losses to the response's `status_message`.
    fn annotate(
        &self,
        mut response: OcpiResponse<serde_json::Value>,
        lossy: Lossy,
    ) -> OcpiResponse<serde_json::Value> {
        if !self.report_losses {
            return response;
        }
        if let Some(note) = lossy.to_status_message() {
            response.status_message = Some(match response.status_message.take() {
                Some(existing) if !existing.is_empty() => format!("{existing}; {note}"),
                _ => note,
            });
        }
        response
    }

    /// Applies [`Unbridgeable`] to a crossing this build cannot make.
    fn refuse_or_relay(&self, from: &VersionNumber, to: &VersionNumber) -> Result<(), OcpiError> {
        match self.unbridgeable {
            Unbridgeable::RelayVerbatim => Ok(()),
            Unbridgeable::Refuse => Err(OcpiError::NotRoutable(format!(
                "this hub has no conversions between OCPI {from} and OCPI {to}, so it will not \
                 hand one party a document written for the other; set \
                 Forwarder::on_unbridgeable(Unbridgeable::RelayVerbatim) to relay the bytes \
                 unchanged instead"
            ))),
        }
    }

    /// Fans a Broadcast Push out to every party with an opposite role.
    ///
    /// > *When using Broadcast Push, the Hub broadcasts received information to all connected
    /// > clients … This means only one request to the Hub will be necessary.*
    ///
    /// Every target is attempted; the results are returned in full so the caller decides what to
    /// tell the sender. [`aggregate`] implements the usual policy.
    ///
    /// Spec: 2.3.0 §transport_and_format_message_routing_broadcast_push
    pub async fn broadcast(
        &self,
        request: &Forwardable,
        sender_role: crate::v2_3_0::types::Role,
    ) -> Vec<Relayed> {
        let targets = self.table.broadcast_targets(&request.routing.from, sender_role, &request.module);
        // "Broadcast request | Hub to receiving platform | Receiving-party | Hub"
        self.fan_out(request, targets.into_iter().map(|(_, party)| (self.hub.clone(), party))).await
    }

    /// Relays to many parties at once, yielding the results in the order the parties were given.
    ///
    /// The concurrency is bounded by [`with_concurrency`](Self::with_concurrency): a hub with two
    /// hundred connected platforms should not open two hundred sockets because one party pushed
    /// one Location.
    async fn fan_out(
        &self,
        request: &Forwardable,
        targets: impl Iterator<Item = (PartyRef, PartyRef)>,
    ) -> Vec<Relayed> {
        use futures_util::StreamExt as _;
        let calls = targets.map(|(from, to)| async move {
            self.relay(request, &to, RoutingHeaders::new(from, to.clone())).await
        });
        // `buffered` keeps the output in the order the calls were created, so a report reads the
        // same way on every run.
        futures_util::stream::iter(calls).buffered(self.concurrency).collect().await
    }

    /// Answers an Open Routing Request by asking the router to pick a destination.
    ///
    /// > *When a Hub has the intelligence to route messages based on the content of the request …
    /// > The Hub can then decide to which party a request needs to be routed, or that it needs to
    /// > be broadcasted if the destination cannot be determined.*
    ///
    /// # Errors
    ///
    /// Returns `4001` when the router cannot decide.
    ///
    /// Spec: 2.3.0 §transport_and_format_message_routing_open_routing_request
    pub async fn open_route(
        &self,
        request: &Forwardable,
        router: &dyn OpenRouter,
    ) -> Result<Relayed, OcpiError> {
        let to = router.destination(request).ok_or_else(|| OcpiError::Remote {
            status_code: StatusCode::UNKNOWN_RECEIVER,
            status_message: Some("the hub could not determine a destination from the request".to_owned()),
        })?;
        // "Open request | Hub to receiving platform | Receiving-party | Requesting-party"
        let routing = RoutingHeaders::new(request.routing.from.clone(), to.clone());
        Ok(self.relay(request, &to, routing).await)
    }

    /// Answers a GET All by asking every party that implements the Sender interface.
    ///
    /// > *The Hub can then combine objects from different connected parties and return them to
    /// > the client. The client can determine the owner of the objects by looking at the
    /// > `country_code` and `party_id` in the individual objects returned by the hub.*
    ///
    /// Because ownership is carried inside each object, merging is a concatenation; the hub does
    /// not have to rewrite anything, and — importantly — *"the `last_updated` fields SHALL NOT be
    /// updated by the Hub"*.
    ///
    /// Spec: 2.3.0 §transport_and_format_get_all_via_hubs
    pub async fn get_all(&self, request: &Forwardable) -> Vec<Relayed> {
        let sources = self.table.get_all_sources(&request.routing.from, &request.module);
        // The GET All table covers only the two legs between the requester and the hub
        // ("Requesting platform to Hub | Hub | Requesting-party"); it says nothing about the leg
        // from the hub onward, because from the sending party's side that leg is an ordinary
        // request. So it takes the ordinary relay headers — "Direct request | Hub to receiving
        // platform | Receiving-party | Requesting-party" — which also means the answering party
        // can see who actually asked, and authorise accordingly.
        let from = request.routing.from.clone();
        self.fan_out(request, sources.into_iter().map(move |(_, party)| (from.clone(), party))).await
    }
}

/// Decides where an Open Routing Request should go, from its content.
///
/// The specification leaves this entirely to the hub — *"When a Hub has the intelligence to route
/// messages based on the content of the request"* — so it is a trait. A typical implementation
/// looks at the `country_code`/`party_id` inside the body, or at the issuer of a token.
pub trait OpenRouter: Send + Sync {
    /// The party this request should be routed to, or `None` to give up with `4001`.
    fn destination(&self, request: &Forwardable) -> Option<PartyRef>;
}

/// An [`OpenRouter`] that reads `country_code` and `party_id` out of the request body.
///
/// This covers the common case: every client-owned object carries the party that owns it.
#[derive(Debug, Default)]
pub struct BodyOwnerRouter;

impl OpenRouter for BodyOwnerRouter {
    fn destination(&self, request: &Forwardable) -> Option<PartyRef> {
        let body = request.body.as_ref()?;
        let value: serde_json::Value = serde_json::from_slice(body).ok()?;
        let country = value.get("country_code")?.as_str()?;
        let party = value.get("party_id")?.as_str()?;
        PartyRef::new(country, party).ok()
    }
}

/// How a fan-out's results become one answer for the sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AggregatePolicy {
    /// Report the first failure. The safe default: the sender learns something went wrong.
    FirstErrorWins,
    /// Report success as long as one party accepted the message.
    AnySuccess,
    /// Always report success; the hub owns delivery from here.
    AlwaysSucceed,
}

/// Turns the results of a fan-out into the status code the sender is told.
///
/// A broadcast that reached nobody is `4003 Connection problem`; one where a party rejected the
/// object surfaces that party's own code, because the sender needs to see it.
///
/// Spec: 2.3.0 §status_codes_4xxx_hub_errors
#[must_use]
pub fn aggregate(results: &[Relayed], policy: AggregatePolicy) -> StatusCode {
    if results.is_empty() {
        return StatusCode::CONNECTION_PROBLEM;
    }
    let succeeded = results.iter().filter(|r| r.is_success()).count();
    match policy {
        AggregatePolicy::AlwaysSucceed => StatusCode::SUCCESS,
        AggregatePolicy::AnySuccess if succeeded > 0 => StatusCode::SUCCESS,
        _ => {
            if succeeded == results.len() {
                return StatusCode::SUCCESS;
            }
            results.iter().find(|r| !r.is_success()).map_or(StatusCode::HUB_ERROR, |failed| {
                match &failed.outcome {
                    Ok(response) => response.status_code,
                    Err(error) => error.status_code(),
                }
            })
        }
    }
}

/// Maps a transport failure onto the hub error code that describes it.
fn map_hub_error(error: OcpiError) -> OcpiError {
    match &error {
        OcpiError::Timeout(message) => OcpiError::Remote {
            status_code: StatusCode::TIMEOUT_ON_FORWARDED_REQUEST,
            status_message: Some(message.clone()),
        },
        OcpiError::Transport(message) => OcpiError::Remote {
            status_code: StatusCode::CONNECTION_PROBLEM,
            status_message: Some(message.clone()),
        },
        // The downstream party answered — it just did not answer in OCPI. Reporting that as
        // `4003 CONNECTION_PROBLEM` tells the requesting party the hub could not reach them,
        // which is the opposite of what happened and sends them chasing a network fault.
        OcpiError::Status { code, body } => OcpiError::Remote {
            status_code: StatusCode::SERVER_ERROR,
            status_message: Some(format!(
                "the receiving party answered HTTP {code}, which OCPI does not use: {body}"
            )),
        },
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DateTime;

    fn hub() -> PartyRef {
        PartyRef::new("NL", "HUB").unwrap()
    }

    fn request(method: Method, to: Option<PartyRef>, interface: InterfaceRole) -> Forwardable {
        Forwardable {
            method,
            module: ModuleId::Locations,
            interface,
            path: String::new(),
            query: None,
            routing: RoutingHeaders { to, from: PartyRef::new("NL", "TNM").unwrap() },
            ids: RequestIds::generate(),
            body: None,
            version: VersionNumber::V2_3_0,
        }
    }

    #[test]
    fn the_scenario_is_read_off_the_headers_and_method() {
        // "the client uses the party-id and country-code of the Hub in the 'OCPI-to-' headers"
        // plus a GET on a Sender interface is a GET All …
        assert!(matches!(
            request(Method::GET, Some(hub()), InterfaceRole::Sender).scenario(&hub()).unwrap(),
            RoutingScenario::GetAllViaHub { .. }
        ));
        // … and the same headers with a write is a Broadcast Push.
        assert!(matches!(
            request(Method::PUT, Some(hub()), InterfaceRole::Receiver).scenario(&hub()).unwrap(),
            RoutingScenario::BroadcastPush { .. }
        ));
        // No TO headers at all is an Open Routing Request.
        assert_eq!(
            request(Method::PUT, None, InterfaceRole::Receiver).scenario(&hub()).unwrap(),
            RoutingScenario::OpenRoutingRequest
        );
        // Anyone else in the TO headers is a plain relay.
        assert_eq!(
            request(Method::GET, Some(PartyRef::new("DE", "ABC").unwrap()), InterfaceRole::Sender)
                .scenario(&hub())
                .unwrap(),
            RoutingScenario::Direct
        );
    }

    #[test]
    fn a_get_addressed_to_the_hub_is_never_silently_broadcast() {
        // "GET SHALL NOT be used in combination with Broadcast Push." Classifying this as a
        // Broadcast Push would contradict `RoutingScenario::allows_get`, so it is refused with
        // the advice the spec itself gives.
        let error = request(Method::GET, Some(hub()), InterfaceRole::Receiver).scenario(&hub()).unwrap_err();
        assert_eq!(error.status_code(), StatusCode::INVALID_PARAMETERS);
        assert!(error.to_string().contains("Open Routing Request"), "{error}");

        // Nor is a write on a Sender interface a scenario at all.
        let error = request(Method::PUT, Some(hub()), InterfaceRole::Sender).scenario(&hub()).unwrap_err();
        assert_eq!(error.status_code(), StatusCode::INVALID_PARAMETERS);
    }

    #[test]
    fn every_scenario_agrees_with_what_it_says_it_allows() {
        // The classification and the method rules are two statements of the same spec text;
        // this pins them together.
        for (method, interface) in [
            (Method::GET, InterfaceRole::Sender),
            (Method::GET, InterfaceRole::Receiver),
            (Method::PUT, InterfaceRole::Sender),
            (Method::PUT, InterfaceRole::Receiver),
            (Method::POST, InterfaceRole::Receiver),
            (Method::DELETE, InterfaceRole::Receiver),
        ] {
            for to in [None, Some(hub()), Some(PartyRef::new("DE", "ABC").unwrap())] {
                let r = request(method.clone(), to, interface);
                let Ok(scenario) = r.scenario(&hub()) else { continue };
                if method == Method::GET {
                    assert!(scenario.allows_get(), "{scenario:?} classified a GET it forbids");
                } else {
                    assert!(scenario.allows_write(), "{scenario:?} classified a write it forbids");
                }
            }
        }
    }

    #[test]
    fn the_forwarded_url_keeps_the_path_and_query() {
        let mut r = request(Method::GET, Some(hub()), InterfaceRole::Sender);
        r.path = "NL/TNM/LOC1".to_owned();
        r.query = Some("offset=50&limit=10".to_owned());
        let base = Url::new("https://msp.example.com/ocpi/emsp/2.3.0/locations").unwrap();
        assert_eq!(
            r.url_at(&base).as_str(),
            "https://msp.example.com/ocpi/emsp/2.3.0/locations/NL/TNM/LOC1?offset=50&limit=10"
        );
    }

    #[test]
    fn the_body_router_reads_the_owner_out_of_the_object() {
        let mut r = request(Method::PUT, None, InterfaceRole::Receiver);
        r.body = Some(br#"{"country_code":"DE","party_id":"ABC","id":"LOC1"}"#.to_vec());
        assert_eq!(BodyOwnerRouter.destination(&r), Some(PartyRef::new("DE", "ABC").unwrap()));
        r.body = Some(br#"{"id":"LOC1"}"#.to_vec());
        assert_eq!(BodyOwnerRouter.destination(&r), None);
    }

    fn relayed(party: &str, status: StatusCode) -> Relayed {
        Relayed {
            party: PartyRef::new("DE", party).unwrap(),
            outcome: Ok(OcpiResponse {
                data: None,
                status_code: status,
                status_message: None,
                timestamp: DateTime::from_unix_timestamp(0).unwrap(),
            }),
        }
    }

    #[test]
    fn aggregation_surfaces_the_first_failure_by_default() {
        let results =
            vec![relayed("AAA", StatusCode::SUCCESS), relayed("BBB", StatusCode::INVALID_PARAMETERS)];
        assert_eq!(
            aggregate(&results, AggregatePolicy::FirstErrorWins),
            StatusCode::INVALID_PARAMETERS,
            "the sender needs to see the receiving party's own code"
        );
        assert_eq!(aggregate(&results, AggregatePolicy::AnySuccess), StatusCode::SUCCESS);
        assert_eq!(aggregate(&results, AggregatePolicy::AlwaysSucceed), StatusCode::SUCCESS);
    }

    #[test]
    fn a_broadcast_that_reached_nobody_is_a_connection_problem() {
        assert_eq!(aggregate(&[], AggregatePolicy::AlwaysSucceed), StatusCode::CONNECTION_PROBLEM);
    }

    #[test]
    fn a_timeout_becomes_4002_and_a_refused_connection_4003() {
        // The distinction comes from `reqwest::Error::is_timeout()`, carried through as a
        // variant, rather than from looking for the word "timeout" in a message another crate
        // formats.
        let timeout = map_hub_error(OcpiError::Timeout("operation timed out".into()));
        assert_eq!(timeout.status_code(), StatusCode::TIMEOUT_ON_FORWARDED_REQUEST);
        let refused = map_hub_error(OcpiError::Transport("connection refused".into()));
        assert_eq!(refused.status_code(), StatusCode::CONNECTION_PROBLEM);
        // A transport failure whose message happens to contain the word is still a 4003.
        let misleading = map_hub_error(OcpiError::Transport("connect: timed out resolving".into()));
        assert_eq!(misleading.status_code(), StatusCode::CONNECTION_PROBLEM);
    }

    mod ingress {
        use super::*;
        use crate::transport::TokenRole;
        use crate::v2_3_0::credentials::PartyRole;
        use crate::v2_3_0::types::Role;

        fn party(id: &str) -> PartyRef {
            PartyRef::new("NL", id).unwrap()
        }

        fn platform(token: TokenRole, parties: &[&str]) -> AuthenticatedPeer {
            AuthenticatedPeer {
                peer_id: "cpo".to_owned(),
                role: token,
                roles: parties.iter().map(|p| PartyRole::new(party(p), Role::Cpo)).collect(),
                version: VersionNumber::V2_3_0,
            }
        }

        fn parts(method: &str, uri: &str, from: Option<&str>) -> http::request::Parts {
            let mut builder = http::Request::builder().method(method).uri(uri);
            if let Some(from) = from {
                builder = builder
                    .header(crate::transport::headers::OCPI_FROM_COUNTRY_CODE, "NL")
                    .header(crate::transport::headers::OCPI_FROM_PARTY_ID, from)
                    .header(crate::transport::headers::OCPI_TO_COUNTRY_CODE, "DE")
                    .header(crate::transport::headers::OCPI_TO_PARTY_ID, "EMS");
            }
            builder.body(()).unwrap().into_parts().0
        }

        fn ingest(
            parts: &http::request::Parts,
            body: &[u8],
            peer: &AuthenticatedPeer,
        ) -> Result<Forwardable, OcpiErrorResponse> {
            ingest_with(parts, body, peer, &ServerConfig::default())
        }

        fn ingest_with(
            parts: &http::request::Parts,
            body: &[u8],
            peer: &AuthenticatedPeer,
            config: &ServerConfig,
        ) -> Result<Forwardable, OcpiErrorResponse> {
            Forwardable::from_request(parts, body, peer, VersionNumber::V2_3_0, config)
        }

        fn refused_2001(result: Result<Forwardable, OcpiErrorResponse>, says: &str) {
            match result.as_ref().map_err(OcpiErrorResponse::error) {
                Err(OcpiError::NotRoutable(why)) => assert!(why.contains(says), "{why}"),
                other => panic!("expected a 2001 saying {says:?}, got {other:?}"),
            }
        }

        #[test]
        fn a_receiver_write_is_classified_with_everything_it_carries() {
            let peer = platform(TokenRole::C, &["TNM"]);
            let request =
                ingest(&parts("PUT", "/receiver/locations/NL/TNM/LOC1?x=1", Some("TNM")), b"{}", &peer)
                    .expect("routable");
            assert_eq!(request.method, Method::PUT);
            assert_eq!(request.module, ModuleId::Locations);
            assert_eq!(request.interface, InterfaceRole::Receiver);
            assert_eq!(request.path, "NL/TNM/LOC1");
            assert_eq!(request.query.as_deref(), Some("x=1"));
            assert_eq!(request.routing.from, party("TNM"));
            assert_eq!(request.routing.to, Some(PartyRef::new("DE", "EMS").unwrap()));
            assert_eq!(request.body.as_deref(), Some(&b"{}"[..]));
            assert!(!request.ids.request_id.is_empty(), "a missing X-Request-ID is generated");
        }

        #[test]
        fn a_sender_read_has_no_body() {
            let peer = platform(TokenRole::C, &["TNM"]);
            let request =
                ingest(&parts("GET", "/locations?limit=10", Some("TNM")), b"", &peer).expect("routable");
            assert_eq!(request.interface, InterfaceRole::Sender);
            assert_eq!(request.path, "");
            assert_eq!(request.query.as_deref(), Some("limit=10"));
            assert_eq!(request.body, None);
        }

        #[test]
        fn the_ingress_classifies_every_path_as_the_router_does() {
            for prefix in ["receiver", "/receiver/", "ocpi/in"] {
                let config = ServerConfig::default().with_receiver_path_prefix(prefix);
                let normalised = config.receiver_prefix().unwrap().to_owned();
                let state = crate::server::OcpiState::serving_everything(config);
                let peer = platform(TokenRole::C, &["TNM"]);
                for path in [
                    format!("/{normalised}/locations/NL/TNM/LOC1"),
                    format!("/{normalised}/commands/START_SESSION"),
                    "/locations/LOC1/EVSE1/1".to_owned(),
                    "/commands/START_SESSION/1".to_owned(),
                ] {
                    let request = ingest_with(&parts("PUT", &path, Some("TNM")), b"", &peer, state.config())
                        .unwrap_or_else(|e| panic!("{prefix}: {path}: {:?}", e.error()));
                    let (module, interface, below) = state.endpoint_of(&path).unwrap();
                    assert_eq!(
                        (request.module, request.interface, request.path),
                        (module, interface, below),
                        "{prefix}: {path}"
                    );
                }
                // A segment that only starts like the prefix is a module of its own, not the prefix.
                let lookalike = format!("/{normalised}s/tariffs");
                let request = ingest_with(&parts("GET", &lookalike, Some("TNM")), b"", &peer, state.config())
                    .unwrap_or_else(|e| panic!("{lookalike}: {:?}", e.error()));
                assert_eq!(request.interface, InterfaceRole::Sender, "{lookalike}");
                assert_ne!(request.module, ModuleId::Tariffs, "{lookalike}");
            }
        }

        #[test]
        fn a_from_the_platform_did_not_register_is_refused() {
            let peer = platform(TokenRole::C, &["TNM"]);
            refused_2001(
                ingest(&parts("PUT", "/receiver/locations/NL/XXX/LOC1", Some("XXX")), b"{}", &peer),
                "NL/XXX is not a party this platform registered",
            );
            let two = platform(TokenRole::C, &["TNM", "TN2"]);
            for from in ["TNM", "TN2"] {
                assert!(ingest(&parts("GET", "/locations", Some(from)), b"", &two).is_ok(), "{from}");
            }
        }

        #[test]
        fn a_routed_request_without_a_sender_is_refused() {
            let peer = platform(TokenRole::C, &["TNM"]);
            refused_2001(ingest(&parts("GET", "/locations", None), b"", &peer), "OCPI-from");
        }

        #[test]
        fn configuration_modules_are_never_routed() {
            let peer = platform(TokenRole::C, &["TNM"]);
            for path in
                ["/credentials", "/versions", "/hubclientinfo/NL/TNM", "/receiver/hubclientinfo/NL/TNM"]
            {
                refused_2001(ingest(&parts("GET", path, Some("TNM")), b"", &peer), "is not routed");
            }
        }

        #[test]
        fn token_a_is_refused_as_the_router_refuses_it() {
            let peer = platform(TokenRole::A, &["TNM"]);
            let error = ingest(&parts("PUT", "/receiver/locations/NL/TNM/LOC1", Some("TNM")), b"{}", &peer)
                .expect_err("token A");
            assert!(matches!(error.error(), OcpiError::TokenAOutOfScope));
            assert_eq!(error.error().http_status(), 401);
        }

        #[test]
        fn no_module_or_no_prefix_is_refused() {
            let peer = platform(TokenRole::C, &["TNM"]);
            for path in ["/", "/receiver", "/receiver/"] {
                refused_2001(ingest(&parts("GET", path, Some("TNM")), b"", &peer), "names no module");
            }
            let split = ServerConfig::default().one_router_per_role();
            let error = Forwardable::from_request(
                &parts("GET", "/locations", Some("TNM")),
                b"",
                &peer,
                VersionNumber::V2_3_0,
                &split,
            )
            .expect_err("no prefix");
            assert!(matches!(error.error(), OcpiError::NotRoutable(why) if why.contains("receiver prefix")));
        }
    }
}
