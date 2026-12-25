//! The edge of a served version: who may call it, and in which wire format.
//!
//! [`OcpiRouter`](super::OcpiRouter) serves every version from one set of handlers written
//! against the canonical [`v2_3_0`](crate::v2_3_0) model. This middleware sits in front of each
//! version and does three things:
//!
//! * It **records the request**: one span with its ids, its parties and its outcome, and the same
//!   ids on every answer, whoever wrote it.
//! * It **refuses a platform that registered another version**. A body is read by the rules of
//!   the path it arrives under, so a 2.2.1 platform calling a 2.3.0 endpoint would have its
//!   document read in a version it did not negotiate. `versions`, the version details and
//!   `credentials` stay reachable, which is how a platform switches version.
//! * On a version other than the canonical one it **translates**: each request body up before a
//!   handler sees it, the `data` of each response down on the way out. It acts only on the
//!   endpoints whose object differs ([`ObjectKind::for_endpoint`]), so a canonical route buffers
//!   nothing.
//!
//! The token is resolved once, here; the [`Auth`](super::Auth) extractor reuses the result.
//!
//! Spec: 2.3.0 §transport_and_format_interface_endpoints, §version_information_endpoint

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::StatusCode as HttpStatus;
use tracing::Instrument as _;
use tracing::field::Empty;

use crate::convert::Lossy;
use crate::convert::legacy::Parties;
use crate::convert::wire::{BridgeError, ObjectKind, Payload, Uncarried};
use crate::transport::headers::{AUTHORIZATION, header_str};
use crate::transport::{CredentialsToken, OcpiError, RequestIds, RoutingHeaders, StatusCode};
use crate::{InterfaceRole, ModuleId, VersionNumber};

use super::auth::AuthenticatedPeer;
use super::error::OcpiErrorResponse;
use super::extract::AuthState;
use super::router::OcpiState;

/// The largest body this middleware will buffer in order to translate it.
///
/// A page of Locations is the biggest thing OCPI sends and is comfortably inside this; a body
/// past it is refused rather than held in memory, which is the same bound `axum` would apply.
const MAX_BRIDGED_BODY: usize = 8 * 1024 * 1024;

/// One request's crossing: the version the platform speaks and, for OCPI 2.1.1, who is who.
struct Crossing {
    theirs: VersionNumber,
    parties: Option<Parties>,
}

impl Crossing {
    /// Logs a crossing's account: a warning for 2.2.1, where a loss is an exception, a debug line
    /// for 2.1.1, where every object loses or assumes something.
    fn report(&self, kind: ObjectKind, lossy: &Lossy) {
        let Some(note) = lossy.to_status_message() else { return };
        if self.theirs == VersionNumber::V2_1_1 {
            tracing::debug!(ocpi.peer_version = %self.theirs, ocpi.object = %kind, "{note}");
        } else {
            tracing::warn!(ocpi.peer_version = %self.theirs, ocpi.object = %kind, "{note}");
        }
    }
}

/// The platform the request's token resolves to, or `None` to let the `Auth` extractor answer
/// `401` in its own words.
fn authenticate(state: &OcpiState, headers: &http::HeaderMap) -> Option<AuthenticatedPeer> {
    let header = header_str(headers, &AUTHORIZATION)?;
    let token = CredentialsToken::parse_header(header, state.quirks().accept_unencoded_token).ok()?;
    state.tokens().resolve(&token)
}

/// Runs one request inside its span, under one pair of ids.
///
/// The fields are a fixed list, and none is a path: what follows the module in a Tokens URL is a
/// card uid. Neither is a first segment that names no module, which is the caller's text.
pub(crate) async fn record(
    State(state): State<Arc<OcpiState>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Settled here, so the span, the handler and the answer agree on ids the caller left out.
    let ids = RequestIds::from_headers_or_generate(request.headers());
    ids.write_to(request.headers_mut());

    let peer = authenticate(&state, request.headers());
    let endpoint = state.endpoint_of(request.uri().path());
    let module = endpoint.as_ref().map(|(module, ..)| module);
    let mounted =
        endpoint.as_ref().filter(|(module, interface, _)| state.mounted().contains(module, *interface));
    let routing = RoutingHeaders::from_headers(request.headers());
    let span = tracing::info_span!(
        "ocpi.request",
        otel.kind = "server",
        http.request.method = %request.method(),
        // `/versions` is read before a version is agreed on.
        ocpi.version = (module != Some(&ModuleId::Versions)).then(|| display(state.version())),
        ocpi.module = module.filter(|m| m.is_known() || mounted.is_some()).map(display),
        ocpi.interface = mounted.map(|(_, interface, _)| display(interface)),
        ocpi.peer = peer.as_ref().map(|p| p.peer_id.as_str()),
        ocpi.request_id = ids.request_id.as_str(),
        ocpi.correlation_id = ids.correlation_id.as_str(),
        ocpi.from = routing.as_ref().map(|r| display(&r.from)),
        ocpi.to = routing.as_ref().and_then(|r| r.to.as_ref()).map(display),
        ocpi.status_code = Empty,
        http.response.status_code = Empty,
    );
    if let Some(peer) = peer {
        request.extensions_mut().insert(peer);
    }
    let mut response = next.run(request).instrument(span.clone()).await;
    span.record("http.response.status_code", response.status().as_u16());
    if let Some(status) = response.extensions().get::<StatusCode>() {
        span.record("ocpi.status_code", status.get());
    }
    ids.write_to(response.headers_mut());
    response
}

/// Checks the platform's registered version and translates between it and the canonical model.
pub(crate) async fn edge(State(state): State<Arc<OcpiState>>, request: Request, next: Next) -> Response {
    let peer = request.extensions().get::<AuthenticatedPeer>().cloned();
    let endpoint = state.endpoint_of(request.uri().path());
    if let (Some(peer), Some((module, ..))) = (&peer, &endpoint)
        && *module != ModuleId::Credentials
        && peer.role.may_access(module)
        && peer.version != *state.version()
    {
        let error = OcpiError::Remote {
            status_code: StatusCode::INVALID_PARAMETERS,
            status_message: Some(format!(
                "this platform is registered in OCPI {} and called an OCPI {} endpoint; call the endpoints \
                 of the version it registered, or switch version with a credentials PUT",
                peer.version,
                state.version(),
            )),
        };
        return OcpiErrorResponse::new(error).into_response();
    }
    let theirs = state.version().clone();
    let crossing = Crossing {
        parties: state.legacy().map(|us| match peer.as_ref().and_then(|p| p.parties().next()) {
            Some(peer) => us.clone().with_peer(peer.clone()),
            None => us.clone(),
        }),
        theirs,
    };
    let authenticated = peer.is_some();
    // The canonical version has nothing to translate, and so has a request that is about to be
    // answered 401. `/versions` and the version details are not endpoints of a module.
    let Some((module, interface, below)) = endpoint.filter(|_| crossing.theirs != crate::CANONICAL_VERSION)
    else {
        return next.run(request).await;
    };
    if !state.advertises(&module, interface) {
        // Mounted for the other versions; this one does not list it.
        let unlisted = OcpiError::NotFound(format!("OCPI {} has no such endpoint here", crossing.theirs));
        return OcpiErrorResponse::new(unlisted).into_response();
    }
    if !authenticated {
        return next.run(request).await;
    }

    let request = match rewrite_request(request, &crossing, &module, interface, &below).await {
        Ok(request) => request,
        Err(error) => return OcpiErrorResponse::new(error).into_response(),
    };
    let response = next.run(request).await;
    match rewrite_response(response, &crossing, &module, interface, &below).await {
        Ok(response) => response,
        Err(error) => OcpiErrorResponse::new(error).into_response(),
    }
}

async fn rewrite_request(
    request: Request,
    crossing: &Crossing,
    module: &ModuleId,
    interface: InterfaceRole,
    below: &str,
) -> Result<Request, OcpiError> {
    let theirs = &crossing.theirs;
    let Some(kind) = ObjectKind::for_endpoint(module, interface, below, Payload::Request)
        .filter(|kind| kind.differs(theirs, &crate::CANONICAL_VERSION))
    else {
        return Ok(request);
    };
    let (mut parts, body) = request.into_parts();
    let bytes = read(body).await?;
    if bytes.is_empty() {
        return Ok(Request::from_parts(parts, Body::from(bytes)));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| OcpiError::MalformedJson(e.to_string()))?;
    let is_patch = parts.method == http::Method::PATCH;
    let converted = kind
        .carry_request(is_patch, theirs, &crate::CANONICAL_VERSION, value, crossing.parties.as_ref())
        .map_err(|error| match error {
            Uncarried::Sender(BridgeError::Decode { version, kind, pointer, message }) => OcpiError::Decode {
                path: pointer,
                message: format!("not a valid OCPI {version} {kind}: {message}"),
            },
            Uncarried::Sender(e) => {
                OcpiError::Decode { path: e.pointer().unwrap_or_default(), message: e.to_string() }
            }
            Uncarried::Crossing(e) => OcpiError::Unsupported(e.to_string()),
        })?;
    let bytes = serde_json::to_vec(&converted.value).map_err(|e| OcpiError::MalformedJson(e.to_string()))?;
    parts.headers.remove(http::header::CONTENT_LENGTH);
    crossing.report(kind, &converted.lossy);
    parts.extensions.insert(converted.lossy);
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

async fn rewrite_response(
    response: Response,
    crossing: &Crossing,
    module: &ModuleId,
    interface: InterfaceRole,
    below: &str,
) -> Result<Response, OcpiError> {
    let theirs = &crossing.theirs;
    let Some(kind) = ObjectKind::for_endpoint(module, interface, below, Payload::Response)
        .filter(|kind| kind.differs(&crate::CANONICAL_VERSION, theirs))
    else {
        return Ok(response);
    };
    let (parts, body) = response.into_parts();
    let bytes = read(body).await?;
    if bytes.is_empty() {
        return Ok(Response::from_parts(parts, Body::from(bytes)));
    }
    let mut envelope: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        // Not an OCPI envelope — a 404 from `axum` itself, say. Leave it alone.
        Err(_) => return Ok(Response::from_parts(parts, Body::from(bytes))),
    };
    let Some(data) = envelope.get_mut("data").map(serde_json::Value::take) else {
        return Ok(Response::from_parts(parts, Body::from(bytes)));
    };
    let converted = kind
        .bridge_with(&crate::CANONICAL_VERSION, theirs, data, crossing.parties.as_ref())
        .map_err(|e| OcpiError::Unsupported(e.to_string()))?;
    envelope["data"] = converted.value;
    crossing.report(kind, &converted.lossy);
    let bytes = serde_json::to_vec(&envelope).map_err(|e| OcpiError::Transport(e.to_string()))?;
    let mut parts = parts;
    parts.headers.remove(http::header::CONTENT_LENGTH);
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

async fn read(body: Body) -> Result<axum::body::Bytes, OcpiError> {
    axum::body::to_bytes(body, MAX_BRIDGED_BODY).await.map_err(|e| {
        OcpiError::MalformedJson(format!(
            "could not read a body to translate it between OCPI versions ({}): {e}",
            HttpStatus::PAYLOAD_TOO_LARGE
        ))
    })
}

impl OcpiState {
    /// Which module and interface a request path addresses, and what follows the module segment.
    ///
    /// The router mounts a Receiver interface under
    /// [`ServerConfig::receiver_path_prefix`](super::ServerConfig::receiver_path_prefix) when it
    /// has one; where it does not, the deployment runs one router per role and only one interface
    /// of a module is mounted, so what is mounted settles it.
    pub(crate) fn endpoint_of(&self, path: &str) -> Option<(ModuleId, InterfaceRole, String)> {
        let (module, prefixed, below) = classify_path(self.config().receiver_prefix(), path)?;
        let interface = if prefixed {
            InterfaceRole::Receiver
        } else if self.mounted().contains(&module, InterfaceRole::Sender) {
            InterfaceRole::Sender
        } else {
            InterfaceRole::Receiver
        };
        Some((module, interface, below))
    }
}

/// Splits a path below the version base into module, whether it lies under the receiver prefix,
/// and the path below the module endpoint.
///
/// The one statement of the prefix rule: the router classifies its own requests with it and a
/// hub classifies the requests it forwards with it. `prefix` is normalised, as
/// [`ServerConfig::receiver_prefix`](super::ServerConfig::receiver_prefix) returns it, and may
/// span several segments (`ocpi/in`); it matches whole segments only, so `receivers/…` is not
/// under `receiver`.
pub(crate) fn classify_path(prefix: Option<&str>, path: &str) -> Option<(ModuleId, bool, String)> {
    let (rest, prefixed) = match prefix {
        Some(prefix) => match path.trim_start_matches('/').strip_prefix(prefix) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => (rest, true),
            _ => (path, false),
        },
        None => (path, false),
    };
    let mut segments = rest.split('/').filter(|s| !s.is_empty());
    let module = ModuleId::from(segments.next()?);
    let below = segments.collect::<Vec<_>>().join("/");
    Some((module, prefixed, below))
}
