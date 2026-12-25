//! The router: mount the interfaces this party serves, get an `axum::Router`.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};

use crate::convert::legacy::Parties;
use crate::transport::{OcpiError, Page, PageMeta, Quirks};
use crate::types::{PartyRef, Url};
use crate::v2_3_0::credentials::PartyRole;
use crate::{InterfaceRole, ModuleId, VersionNumber};

use super::auth::{MountedModules, TokenStore};
use super::error::{OcpiErrorResponse, OcpiReply};
use super::extract::{
    Auth, AuthState, ContentTypePolicy, Ids, OcpiJson, OcpiPatch, Owner, Page as PageParams, RequestContext,
    Routing, accepts_json,
};
use super::traits::{
    CdrsReceiver, CdrsSender, ChargingProfilesReceiver, ChargingProfilesSender, CommandsReceiver,
    CommandsSender, CredentialsHandler, HubClientInfoReceiver, HubClientInfoSender,
    InvoiceReconciliationReceiver, InvoiceReconciliationSender, LocationsReceiver, LocationsSender,
    SessionsReceiver, SessionsSender, TariffsReceiver, TariffsSender, TokensReceiver, TokensSender,
};
use super::traits::{PaymentsReceiver, PaymentsSender};

/// How the server behaves.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ServerConfig {
    /// The interoperability profile for incoming requests, chiefly whether an unencoded
    /// `Authorization` token is accepted.
    pub quirks: Quirks,
    /// The largest page a list endpoint will return, which is what `X-Limit` advertises.
    ///
    /// > *`X-Limit`: The maximum number of objects that the server can return.*
    pub max_page_limit: u64,
    /// A path segment inserted before every **Receiver** interface, e.g. `receiver`.
    ///
    /// # Why this exists
    ///
    /// The Locations Sender and Receiver interfaces have structurally identical URLs:
    ///
    /// ```text
    /// Sender:   {locations}/{location_id}/{evse_uid}/{connector_id}
    /// Receiver: {locations}/{country_code}/{party_id}/{location_id}
    /// ```
    ///
    /// Three path segments either way, so no router can tell them apart. The specification does
    /// not have this problem because the two are *different endpoints* with independently chosen
    /// URLs — in practice `/ocpi/cpo/2.3.0/locations` and `/ocpi/emsp/2.3.0/locations` — and
    /// *"The exact URL can be found by fetching the endpoint information from the API info
    /// endpoint"*.
    ///
    /// A platform that is both CPO and eMSP therefore has two choices, and this field picks
    /// between them:
    ///
    /// * `Some("receiver")` (the default) — one router, one `/versions`, and the Receiver
    ///   interfaces published one segment deeper. The generated version details say so.
    /// * `None` — the conventional split, with one [`OcpiRouter`] per role nested under its own
    ///   base URL; set it with [`one_router_per_role`](Self::one_router_per_role). Mounting both
    ///   interfaces of an ambiguously-shaped module on one router with no prefix is a
    ///   configuration error and panics at start-up with an explanation.
    ///
    /// Charging Profiles (`{session_id}` on both sides) and Payments
    /// (`terminals/{terminal_id}` on both sides) have the same problem as Locations.
    ///
    /// Spec: 2.3.0 §transport_and_format_interface_endpoints
    pub receiver_path_prefix: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            quirks: Quirks::default(),
            max_page_limit: 100,
            receiver_path_prefix: Some("receiver".to_owned()),
        }
    }
}

impl ServerConfig {
    /// Sets the interoperability profile for incoming requests.
    #[must_use]
    pub fn with_quirks(mut self, quirks: Quirks) -> Self {
        self.quirks = quirks;
        self
    }

    /// Sets the largest page a list endpoint will return, which is what `X-Limit` advertises and
    /// what the [`Page`](super::Page) extractor clamps an incoming `limit` to.
    #[must_use]
    pub const fn with_max_page_limit(mut self, limit: u64) -> Self {
        self.max_page_limit = limit;
        self
    }

    /// Publishes the Receiver interfaces under `prefix` instead of the default `receiver`.
    #[must_use]
    pub fn with_receiver_path_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.receiver_path_prefix = Some(prefix.into());
        self
    }

    /// The receiver prefix as it appears in a path: without surrounding `/`, and `None` when it is
    /// empty — `Some("/emsp/")` and `Some("emsp")` publish the same URLs, `Some("")` publishes
    /// none.
    #[must_use]
    pub fn receiver_prefix(&self) -> Option<&str> {
        self.receiver_path_prefix.as_deref().map(|p| p.trim_matches('/')).filter(|p| !p.is_empty())
    }

    /// Publishes the Receiver interfaces at their bare paths, for a deployment that runs **one
    /// router per role**.
    ///
    /// This is the conventional OCPI split — `/ocpi/cpo/2.3.0/locations` and
    /// `/ocpi/emsp/2.3.0/locations` are different endpoints with independently chosen URLs — and
    /// it is the right choice when each role has its own base URL. It is *not* a choice a
    /// platform serving both roles from one router can make: see
    /// [`receiver_path_prefix`](Self::receiver_path_prefix) for why, and expect a panic at
    /// start-up if you try.
    #[must_use]
    pub fn one_router_per_role(mut self) -> Self {
        self.receiver_path_prefix = None;
        self
    }
}

/// Everything the extractors and handlers share.
pub struct OcpiState {
    tokens: Arc<dyn TokenStore>,
    config: ServerConfig,
    base_url: Url,
    mounted: MountedModules,
    version: VersionNumber,
    /// Who this party is towards OCPI 2.1.1 partners; set on the 2.1.1 state only.
    legacy: Option<Parties>,
}

impl OcpiState {
    /// A state for a hub-side test: `config` with both interfaces of every functional module
    /// mounted, as a hub serves them.
    #[cfg(all(test, feature = "hub"))]
    pub(crate) fn serving_everything(config: ServerConfig) -> Self {
        let mut mounted = MountedModules::new();
        for module in [ModuleId::Locations, ModuleId::Commands, ModuleId::Tariffs] {
            mounted.add(module.clone(), InterfaceRole::Sender);
            mounted.add(module, InterfaceRole::Receiver);
        }
        Self {
            tokens: Arc::new(super::InMemoryTokenStore::new()),
            config,
            base_url: Url::new("https://hub.example.com/ocpi/2.3.0").expect("a valid URL"),
            mounted,
            version: VersionNumber::V2_3_0,
            legacy: None,
        }
    }

    /// The configuration in use.
    #[must_use]
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// The base URL this server's endpoints are published under.
    #[must_use]
    pub const fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// The modules and interfaces that were mounted.
    #[must_use]
    pub const fn mounted(&self) -> &MountedModules {
        &self.mounted
    }

    /// The OCPI version this router publishes.
    #[must_use]
    pub const fn version(&self) -> &VersionNumber {
        &self.version
    }

    /// The version details this server advertises, generated from what was mounted.
    #[must_use]
    pub fn version_details(&self) -> crate::v2_3_0::versions::VersionDetails {
        version_details(&self.version, &self.base_url, &self.mounted, &self.config, self.legacy.as_ref())
    }

    /// Who this party is on an OCPI 2.1.1 connection, on the state that serves 2.1.1.
    pub(crate) const fn legacy(&self) -> Option<&Parties> {
        self.legacy.as_ref()
    }

    /// Whether this version's details list the interface, which is what decides whether a
    /// request to it is answered.
    pub(crate) fn advertises(&self, module: &ModuleId, role: InterfaceRole) -> bool {
        self.mounted.contains(module, role) && advertised(&self.version, self.legacy.as_ref(), module, role)
    }
}

/// Whether `version` lists an interface that is mounted: Payments and Invoice Reconciliation
/// arrived in 2.3.0.
///
/// OCPI 2.1.1 has seven modules and one endpoint for each: the interface the role this party
/// holds towards 2.1.1 partners serves. A CPO sends Locations, Sessions, CDRs and Tariffs and
/// receives Tokens and Commands; an eMSP the other way round.
fn advertised(
    version: &VersionNumber,
    legacy: Option<&Parties>,
    module: &ModuleId,
    role: InterfaceRole,
) -> bool {
    if *version != VersionNumber::V2_1_1 {
        return module.exists_in(version);
    }
    let we_are_cpo = legacy.is_some_and(|parties| parties.us().role == crate::v2_3_0::types::Role::Cpo);
    match module {
        ModuleId::Credentials => true,
        ModuleId::Locations | ModuleId::Sessions | ModuleId::Cdrs | ModuleId::Tariffs => {
            (role == InterfaceRole::Sender) == we_are_cpo
        }
        ModuleId::Tokens | ModuleId::Commands => (role == InterfaceRole::Receiver) == we_are_cpo,
        _ => false,
    }
}

/// The version details for what is mounted, each endpoint at the path [`endpoint_path`] gives.
fn version_details(
    version: &VersionNumber,
    base_url: &Url,
    mounted: &MountedModules,
    config: &ServerConfig,
    legacy: Option<&Parties>,
) -> crate::v2_3_0::versions::VersionDetails {
    let prefix = config.receiver_prefix();
    let endpoints = mounted
        .all()
        .iter()
        .filter(|(module, role)| advertised(version, legacy, module, *role))
        .map(|(module, role)| {
            let path = endpoint_path(prefix, module, *role);
            crate::v2_3_0::versions::Endpoint::new(module.clone(), *role, base_url.join(&path))
        })
        .collect();
    crate::v2_3_0::versions::VersionDetails::new(version.clone(), endpoints)
}

impl AuthState for OcpiState {
    fn tokens(&self) -> &dyn TokenStore {
        self.tokens.as_ref()
    }
    fn quirks(&self) -> &Quirks {
        &self.config.quirks
    }
}

impl super::extract::PagePolicy for Arc<OcpiState> {
    fn max_page_limit(&self) -> u64 {
        self.config.max_page_limit
    }
}

impl ContentTypePolicy for Arc<OcpiState> {
    fn accepts_content_type(&self, headers: &http::HeaderMap) -> bool {
        accepts_json(headers, self.config.quirks.lenient_content_type)
    }
}

/// Builds the `axum::Router` that serves this party's OCPI interfaces, in every version it
/// speaks.
///
/// ```no_run
/// use std::sync::Arc;
/// use ocpi_kit::server::{InMemoryTokenStore, OcpiRouter};
/// use ocpi_kit::types::Url;
/// use ocpi_kit::VersionNumber;
///
/// # fn build(locations: impl ocpi_kit::server::LocationsSender,
/// #          credentials: impl ocpi_kit::server::CredentialsHandler)
/// # -> Result<axum::Router, Box<dyn std::error::Error>> {
/// let router = OcpiRouter::new(Url::new("https://cpo.example.com/ocpi")?, Arc::new(InMemoryTokenStore::new()))
///     .versions([VersionNumber::V2_3_0, VersionNumber::V2_2_1])
///     .credentials(credentials)
///     .locations_sender(locations)
///     .build();
/// # Ok(router)
/// # }
/// ```
///
/// Nest it where the root URL points. It answers:
///
/// ```text
/// {root}/versions               every served version
/// {root}/{version}              that version's details
/// {root}/{version}/{module}/…   the mounted interfaces, in that version's wire format
/// ```
///
/// Handlers are written once, against [`v2_3_0`](crate::v2_3_0); the router translates at the
/// edge. The version details are generated from exactly what was mounted, so a peer's discovery
/// can never disagree with what this server serves.
pub struct OcpiRouter {
    router: Router<Arc<OcpiState>>,
    tokens: Arc<dyn TokenStore>,
    config: ServerConfig,
    root: Url,
    mounted: MountedModules,
    versions: Vec<VersionNumber>,
    legacy: Option<Parties>,
}

impl OcpiRouter {
    /// Records that this router serves `role` of `module` and returns where its routes go.
    ///
    /// The version details advertise exactly what was recorded here, at the path
    /// [`endpoint_path`] gives, and the routes are mounted below that same path.
    fn endpoint(&mut self, module: ModuleId, role: InterfaceRole) -> Endpoint {
        let path = endpoint_path(self.config.receiver_prefix(), &module, role);
        self.mounted.add(module, role);
        Endpoint(path)
    }

    /// The version details this router will advertise for `version` once built: every interface
    /// mounted so far, at the URL a partner must call. `None` for a version it does not serve.
    ///
    /// The same document is served at `{root}/{version}`. Print it at start-up, or assert on it
    /// in a test, to see what partners will see.
    #[must_use]
    pub fn version_details(
        &self,
        version: &VersionNumber,
    ) -> Option<crate::v2_3_0::versions::VersionDetails> {
        self.versions.contains(version).then(|| {
            let base = self.root.join(version.as_str());
            version_details(version, &base, &self.mounted, &self.config, self.legacy.as_ref())
        })
    }

    /// Refuses, with an explanation, a combination no router can serve.
    ///
    /// # Panics
    ///
    /// Panics when both interfaces of a module whose two interfaces have the same URL shape are
    /// mounted on one router with no [`ServerConfig::receiver_path_prefix`]. Better a clear
    /// message at start-up than the routing conflict `axum` would raise a moment later.
    ///
    /// Checked in **both** mount orders, because the conflict does not care which came first.
    fn check_interface_conflict(&self, module: &ModuleId, mounting: InterfaceRole) {
        // Locations:        `{loc}/{evse}/{conn}`   vs `{cc}/{party}/{loc}`
        // ChargingProfiles: `{session_id}`          vs `{session_id}`
        // Payments:         `terminals/{id}`        vs `terminals/{id}`
        let ambiguous =
            matches!(module, ModuleId::Locations | ModuleId::ChargingProfiles | ModuleId::Payments);
        let other =
            if mounting == InterfaceRole::Sender { InterfaceRole::Receiver } else { InterfaceRole::Sender };
        assert!(
            !(ambiguous && self.config.receiver_prefix().is_none() && self.mounted.contains(module, other)),
            "cannot mount both interfaces of the {module} module on one router with no \
                 receiver path prefix: the Sender and Receiver URLs have the same shape, so no \
                 route ordering can tell them apart. Either set \
                 ServerConfig::receiver_path_prefix, or build one OcpiRouter per interface role \
                 and nest them under different base URLs.",
        );
    }

    /// Starts a router published under `root`, serving the canonical version.
    #[must_use]
    pub fn new(root: Url, tokens: Arc<dyn TokenStore>) -> Self {
        Self {
            router: Router::new(),
            tokens,
            config: ServerConfig::default(),
            root,
            mounted: MountedModules::new(),
            versions: vec![crate::CANONICAL_VERSION],
            legacy: None,
        }
    }

    /// Sets the versions this router serves; `/versions` lists exactly these.
    ///
    /// Any version this build can translate. OCPI 2.1.1 needs one more statement, so it is
    /// added with [`serve_2_1_1_as`](Self::serve_2_1_1_as).
    #[must_use]
    pub fn versions(mut self, versions: impl IntoIterator<Item = VersionNumber>) -> Self {
        let legacy = self.versions.contains(&VersionNumber::V2_1_1);
        self.versions.clear();
        for version in versions.into_iter().chain(legacy.then_some(VersionNumber::V2_1_1)) {
            if !self.versions.contains(&version) {
                self.versions.push(version);
            }
        }
        self
    }

    /// Also serves OCPI 2.1.1, as `us`: a party in the role of CPO or eMSP.
    ///
    /// OCPI 2.1.1 writes neither into its documents. Its credentials name one party and no
    /// role, its objects no owner, and its version details one endpoint per module. Saying who
    /// this party is settles all three: a 2.1.1 partner is given the other role, objects are
    /// owned by whichever of the two owns that kind, and each module is listed at the interface
    /// this role serves. A party that is both CPO and eMSP towards 2.1.1 partners runs one
    /// router for each.
    #[must_use]
    pub fn serve_2_1_1_as(mut self, us: PartyRole) -> Self {
        self.legacy =
            Some(Parties::acting_as(&us).unwrap_or_else(|| {
                panic!("OCPI 2.1.1 knows the roles CPO and EMSP; {:?} is neither", us.role)
            }));
        if !self.versions.contains(&VersionNumber::V2_1_1) {
            self.versions.push(VersionNumber::V2_1_1);
        }
        self
    }

    /// Overrides the server configuration.
    #[must_use]
    pub fn with_config(mut self, config: ServerConfig) -> Self {
        self.config = config;
        self
    }

    /// Mounts the credentials module, which every implementation must serve.
    #[must_use]
    pub fn credentials<H: CredentialsHandler>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Credentials, InterfaceRole::Sender);
        let get_handler = Arc::clone(&handler);
        let post_handler = Arc::clone(&handler);
        let put_handler = Arc::clone(&handler);
        let delete_handler = handler;
        self.router = self.router.route(
            &at.path(""),
            get(async move |auth: Auth, here: Here, ids: Ids| -> Result<_, OcpiErrorResponse> {
                let context = context_of(auth, here, ids, Routing(None), &ModuleId::Credentials)?;
                let ids = context.ids.clone();
                get_handler
                    .get(context)
                    .await
                    .map(|c| OcpiReply::ok(c).with_ids(ids.clone()))
                    .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
            })
            .post(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            OcpiJson(body): OcpiJson<crate::v2_3_0::credentials::Credentials>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::Credentials)?;
                    let ids = context.ids.clone();
                    post_handler
                        .post(body, context)
                        .await
                        .map(|c| OcpiReply::ok(c).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            OcpiJson(body): OcpiJson<crate::v2_3_0::credentials::Credentials>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::Credentials)?;
                    let ids = context.ids.clone();
                    put_handler
                        .put(body, context)
                        .await
                        .map(|c| OcpiReply::ok(c).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .delete(
                async move |auth: Auth, here: Here, ids: Ids| -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::Credentials)?;
                    let ids = context.ids.clone();
                    delete_handler
                        .delete(context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Locations Sender interface: `GET` on locations, EVSEs and connectors.
    #[must_use]
    pub fn locations_sender<H: LocationsSender>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::Locations, InterfaceRole::Sender);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Locations, InterfaceRole::Sender);

        let list = Arc::clone(&handler);
        let one = Arc::clone(&handler);
        let evse = Arc::clone(&handler);
        let connector = handler;

        self.router = self
            .router
            .route(
                &at.path(""),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                PageParams(query): PageParams,
                                State(state): State<Arc<OcpiState>>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Locations)?;
                        let ids = context.ids.clone();
                        let responder = context.addressed_to().cloned();
                        let response_routing = responder.as_ref().and_then(|r| context.response_routing(r));
                        list.list(query, context)
                            .await
                            .map(|page| page_reply(page, &state))
                            .map(|reply| {
                                let reply = reply.with_ids(ids.clone());
                                match response_routing {
                                    Some(r) => reply.with_routing(r),
                                    None => reply,
                                }
                            })
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{location_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(location_id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Locations)?;
                        let ids = context.ids.clone();
                        one.location(location_id, context)
                            .await
                            .map(|l| OcpiReply::ok(l).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{location_id}/{evse_uid}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((location_id, evse_uid)): Path<(String, String)>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Locations)?;
                        let ids = context.ids.clone();
                        evse.evse(location_id, evse_uid, context)
                            .await
                            .map(|e| OcpiReply::ok(e).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{location_id}/{evse_uid}/{connector_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((location_id, evse_uid, connector_id)): Path<(
                        String,
                        String,
                        String,
                    )>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Locations)?;
                        let ids = context.ids.clone();
                        connector
                            .connector(location_id, evse_uid, connector_id, context)
                            .await
                            .map(|c| OcpiReply::ok(c).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Locations Receiver interface: `GET`, `PUT` and `PATCH` of a Location, and `PUT`
    /// and `PATCH` of an EVSE or a Connector inside one.
    #[must_use]
    pub fn locations_receiver<H: LocationsReceiver>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::Locations, InterfaceRole::Receiver);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Locations, InterfaceRole::Receiver);

        let get_one = Arc::clone(&handler);
        let put_location = Arc::clone(&handler);
        let put_evse = Arc::clone(&handler);
        let put_connector = Arc::clone(&handler);
        let patch_evse = Arc::clone(&handler);
        let patch_connector = Arc::clone(&handler);
        let patch_any = handler;

        self.router = self
            .router
            .route(
                &at.path("/{country_code}/{party_id}/{location_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id)): Path<(
                        String,
                        String,
                        String,
                    )>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        get_one
                            .location(owner, location_id, context)
                            .await
                            .map(|l| OcpiReply::ok(l).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id)): Path<(
                        String,
                        String,
                        String,
                    )>,
                                OcpiJson(location): OcpiJson<crate::v2_3_0::locations::Location>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        pushed_matches_path(
                            (&country_code, &party_id, &location_id),
                            (
                                location.country_code.as_str(),
                                location.party_id.as_str(),
                                location.id.as_str(),
                            ),
                        )
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                        put_location
                            .put_location(owner, location, context)
                            .await
                            .map(|created| {
                                OcpiReply::<()>::no_content()
                                    .with_http_status(status_of(created))
                                    .with_ids(ids.clone())
                            })
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .patch(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id)): Path<(
                        String,
                        String,
                        String,
                    )>,
                                OcpiPatch(patch): OcpiPatch<serde_json::Value>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        patch_any
                            .patch(owner, location_id, None, None, patch, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{country_code}/{party_id}/{location_id}/{evse_uid}"),
                put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id, evse_uid)): Path<(
                        String,
                        String,
                        String,
                        String,
                    )>,
                                OcpiJson(evse): OcpiJson<crate::v2_3_0::locations::Evse>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        sub_object_matches_path("uid", &evse_uid, evse.uid.as_str())
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                        put_evse
                            .put_evse(owner, location_id, evse, context)
                            .await
                            .map(|created| {
                                OcpiReply::<()>::no_content()
                                    .with_http_status(status_of(created))
                                    .with_ids(ids.clone())
                            })
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .patch(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id, evse_uid)): Path<(
                        String,
                        String,
                        String,
                        String,
                    )>,
                                OcpiPatch(patch): OcpiPatch<serde_json::Value>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        patch_evse
                            .patch(owner, location_id, Some(evse_uid), None, patch, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{country_code}/{party_id}/{location_id}/{evse_uid}/{connector_id}"),
                put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id, evse_uid, connector_id)): Path<
                        (String, String, String, String, String),
                    >,
                                OcpiJson(connector): OcpiJson<crate::v2_3_0::locations::Connector>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        sub_object_matches_path("id", &connector_id, connector.id.as_str())
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                        put_connector
                            .put_connector(owner, location_id, evse_uid, connector, context)
                            .await
                            .map(|created| {
                                OcpiReply::<()>::no_content()
                                    .with_http_status(status_of(created))
                                    .with_ids(ids.clone())
                            })
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .patch(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path((country_code, party_id, location_id, evse_uid, connector_id)): Path<
                        (String, String, String, String, String),
                    >,
                                OcpiPatch(patch): OcpiPatch<serde_json::Value>|
                                -> Result<_, OcpiErrorResponse> {
                        let (context, owner) = owned_context(
                            auth,
                            here,
                            ids,
                            routing,
                            &ModuleId::Locations,
                            &country_code,
                            &party_id,
                        )?;
                        let ids = context.ids.clone();
                        patch_connector
                            .patch(owner, location_id, Some(evse_uid), Some(connector_id), patch, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Tokens Sender interface: `GET` list and real-time authorization.
    #[must_use]
    pub fn tokens_sender<H: TokensSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Tokens, InterfaceRole::Sender);
        let list = Arc::clone(&handler);
        let authorize = handler;

        self.router = self
            .router
            .route(
                &at.path(""),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                PageParams(query): PageParams,
                                State(state): State<Arc<OcpiState>>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Tokens)?;
                        let ids = context.ids.clone();
                        list.list(query, context)
                            .await
                            .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{token_uid}/authorize"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(token_uid): Path<String>,
                                Query(params): Query<TokenTypeQuery>,
                                body: axum::body::Bytes|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Tokens)?;
                        let ids = context.ids.clone();
                        // "LocationReferences: Location and EVSEs for which the driver wants to
                        //  charge" — the body is optional, so an empty or `{}` body means
                        //  "anywhere".
                        let location =
                            decode_optional_body::<crate::v2_3_0::tokens::LocationReferences>(&body)
                                .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                        authorize
                            .authorize(token_uid, params.token_type, location, context)
                            .await
                            .map(|info| OcpiReply::ok(info).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Tokens Receiver interface.
    #[must_use]
    pub fn tokens_receiver<H: TokensReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Tokens, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let patch_one = handler;

        self.router = self.router.route(
            &at.path("/{country_code}/{party_id}/{token_uid}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, token_uid)): Path<(String, String, String)>,
                            Query(params): Query<TokenTypeQuery>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) =
                        owned_context(auth, here, ids, routing, &ModuleId::Tokens, &country_code, &party_id)?;
                    let ids = context.ids.clone();
                    get_one
                        .token(owner, token_uid, params.token_type, context)
                        .await
                        .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, token_uid)): Path<(String, String, String)>,
                            OcpiJson(token): OcpiJson<crate::v2_3_0::tokens::Token>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) =
                        owned_context(auth, here, ids, routing, &ModuleId::Tokens, &country_code, &party_id)?;
                    let ids = context.ids.clone();
                    pushed_matches_path_as(
                        "uid",
                        (&country_code, &party_id, &token_uid),
                        (token.country_code.as_str(), token.party_id.as_str(), token.uid.as_str()),
                    )
                    .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                    put_one
                        .put_token(owner, token, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .patch(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, token_uid)): Path<(String, String, String)>,
                            Query(params): Query<TokenTypeQuery>,
                            OcpiPatch(patch): OcpiPatch<crate::v2_3_0::tokens::Token>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) =
                        owned_context(auth, here, ids, routing, &ModuleId::Tokens, &country_code, &party_id)?;
                    let ids = context.ids.clone();
                    patch_one
                        .patch_token(owner, token_uid, params.token_type, patch, context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the CDRs Sender interface.
    #[must_use]
    pub fn cdrs_sender<H: CdrsSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Cdrs, InterfaceRole::Sender);
        self.router = self.router.route(
            &at.path(""),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            PageParams(query): PageParams,
                            State(state): State<Arc<OcpiState>>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::Cdrs)?;
                    let ids = context.ids.clone();
                    handler
                        .list(query, context)
                        .await
                        .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the CDRs Receiver interface, including the `POST` that returns a `Location` header.
    #[must_use]
    pub fn cdrs_receiver<H: CdrsReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Cdrs, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let post_one = handler;

        self.router = self
            .router
            .route(
                &at.path(""),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                OcpiJson(cdr): OcpiJson<crate::v2_3_0::cdrs::Cdr>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Cdrs)?;
                        let ids = context.ids.clone();
                        post_one
                            .post_cdr(cdr, context)
                            .await
                            .map(|location| {
                                let mut headers = http::HeaderMap::new();
                                if let Ok(value) = http::HeaderValue::from_str(location.as_str()) {
                                    headers.insert(crate::transport::headers::LOCATION, value);
                                }
                                OcpiReply::<()>::no_content()
                                    .with_http_status(http::StatusCode::CREATED)
                                    .with_headers(headers)
                                    .with_ids(ids.clone())
                            })
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{cdr_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(cdr_id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Cdrs)?;
                        let ids = context.ids.clone();
                        get_one
                            .cdr(cdr_id, context)
                            .await
                            .map(|c| OcpiReply::ok(c).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Sessions Sender interface, including `PUT charging_preferences`.
    #[must_use]
    pub fn sessions_sender<H: SessionsSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Sessions, InterfaceRole::Sender);
        let list = Arc::clone(&handler);
        let preferences = handler;

        self.router = self
            .router
            .route(
                &at.path(""),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                PageParams(query): PageParams,
                                State(state): State<Arc<OcpiState>>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Sessions)?;
                        let ids = context.ids.clone();
                        list.list(query, context)
                            .await
                            .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{session_id}/charging_preferences"),
                put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(session_id): Path<String>,
                                OcpiJson(body): OcpiJson<crate::v2_3_0::sessions::ChargingPreferences>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Sessions)?;
                        let ids = context.ids.clone();
                        preferences
                            .set_charging_preferences(session_id, body, context)
                            .await
                            .map(|r| OcpiReply::ok(r).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Sessions Receiver interface.
    #[must_use]
    pub fn sessions_receiver<H: SessionsReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Sessions, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let patch_one = handler;

        self.router = self.router.route(
            &at.path("/{country_code}/{party_id}/{session_id}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, session_id)): Path<(String, String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Sessions,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    get_one
                        .session(owner, session_id, context)
                        .await
                        .map(|s| OcpiReply::ok(s).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, session_id)): Path<(String, String, String)>,
                            OcpiJson(session): OcpiJson<crate::v2_3_0::sessions::Session>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Sessions,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    pushed_matches_path(
                        (&country_code, &party_id, &session_id),
                        (session.country_code.as_str(), session.party_id.as_str(), session.id.as_str()),
                    )
                    .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                    put_one
                        .put_session(owner, session, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .patch(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, session_id)): Path<(String, String, String)>,
                            OcpiPatch(patch): OcpiPatch<crate::v2_3_0::sessions::Session>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Sessions,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    patch_one
                        .patch_session(owner, session_id, patch, context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Tariffs Sender interface.
    #[must_use]
    pub fn tariffs_sender<H: TariffsSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Tariffs, InterfaceRole::Sender);
        self.router = self.router.route(
            &at.path(""),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            PageParams(query): PageParams,
                            State(state): State<Arc<OcpiState>>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::Tariffs)?;
                    let ids = context.ids.clone();
                    handler
                        .list(query, context)
                        .await
                        .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Tariffs Receiver interface, including the `DELETE`.
    #[must_use]
    pub fn tariffs_receiver<H: TariffsReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Tariffs, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let delete_one = handler;

        self.router = self.router.route(
            &at.path("/{country_code}/{party_id}/{tariff_id}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, tariff_id)): Path<(String, String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Tariffs,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    get_one
                        .tariff(owner, tariff_id, context)
                        .await
                        .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, tariff_id)): Path<(String, String, String)>,
                            OcpiJson(tariff): OcpiJson<crate::v2_3_0::tariffs::Tariff>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Tariffs,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    pushed_matches_path(
                        (&country_code, &party_id, &tariff_id),
                        (tariff.country_code.as_str(), tariff.party_id.as_str(), tariff.id.as_str()),
                    )
                    .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                    put_one
                        .put_tariff(owner, tariff, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            // On the object route itself, the URL the client builds: no trailing slash.
            .delete(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, tariff_id)): Path<(String, String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::Tariffs,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    delete_one
                        .delete_tariff(owner, tariff_id, context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Invoice Reconciliation Sender interface: the records this party issued, to be
    /// pulled.
    #[must_use]
    pub fn invoice_reconciliation_sender<H: InvoiceReconciliationSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::InvoiceReconciliation, InterfaceRole::Sender);
        self.router = self.router.route(
            &at.path(""),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            PageParams(query): PageParams,
                            State(state): State<Arc<OcpiState>>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::InvoiceReconciliation)?;
                    let ids = context.ids.clone();
                    handler
                        .list(query, context)
                        .await
                        .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Invoice Reconciliation Receiver interface: `POST` to the collection, and
    /// `GET`, `PUT` and `DELETE` on `{country_code}/{party_id}/{id}`.
    ///
    /// The `POST` URL names no owner, so the record's own `country_code`/`party_id` must be a
    /// party the authenticated peer holds; a `PUT` body must name the party and id of its path.
    #[must_use]
    pub fn invoice_reconciliation_receiver<H: InvoiceReconciliationReceiver>(mut self, handler: H) -> Self {
        use crate::v2_3_0::invoice_reconciliation::InvoiceReconciliationRecord;

        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::InvoiceReconciliation, InterfaceRole::Receiver);
        let post_one = Arc::clone(&handler);
        let get_one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let delete_one = handler;

        self.router = self.router.route(
            &at.path(""),
            post(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            OcpiJson(record): OcpiJson<InvoiceReconciliationRecord>|
                            -> Result<_, OcpiErrorResponse> {
                    let request_ids = ids.0.clone();
                    let context = context_of(auth, here, ids, routing, &ModuleId::InvoiceReconciliation)?;
                    context
                        .peer
                        .check_ownership(&record.owner_party())
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))?;
                    let ids = context.ids.clone();
                    post_one
                        .post_record(record, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self.router = self.router.route(
            &at.path("/{country_code}/{party_id}/{id}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, id)): Path<(String, String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::InvoiceReconciliation,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    get_one
                        .record(owner, id, context)
                        .await
                        .map(|r| OcpiReply::ok(r).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, id)): Path<(String, String, String)>,
                            OcpiJson(record): OcpiJson<InvoiceReconciliationRecord>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::InvoiceReconciliation,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    pushed_matches_path(
                        (&country_code, &party_id, &id),
                        (record.country_code.as_str(), record.party_id.as_str(), record.id.as_str()),
                    )
                    .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                    put_one
                        .put_record(owner, record, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .delete(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((country_code, party_id, id)): Path<(String, String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let (context, owner) = owned_context(
                        auth,
                        here,
                        ids,
                        routing,
                        &ModuleId::InvoiceReconciliation,
                        &country_code,
                        &party_id,
                    )?;
                    let ids = context.ids.clone();
                    delete_one
                        .delete_record(owner, id, context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Commands Receiver interface: `POST {commands}/{command}`.
    #[must_use]
    pub fn commands_receiver<H: CommandsReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Commands, InterfaceRole::Receiver);
        self.router = self.router.route(
            &at.path("/{command}"),
            post(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path(command_name): Path<String>,
                            body: axum::body::Bytes|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::Commands)?;
                    let ids = context.ids.clone();
                    let command = parse_command(&command_name, &body)
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
                    handler
                        .command(command, context)
                        .await
                        .map(|r| OcpiReply::ok(r).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Hub Client Info Sender interface: `GET {hubclientinfo}`.
    ///
    /// A configuration module, so its requests carry no routing headers.
    #[must_use]
    pub fn hub_client_info_sender<H: HubClientInfoSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::HubClientInfo, InterfaceRole::Sender);
        self.router = self.router.route(
            &at.path(""),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            PageParams(query): PageParams,
                            State(state): State<Arc<OcpiState>>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::HubClientInfo)?;
                    let ids = context.ids.clone();
                    handler
                        .list(query, context)
                        .await
                        .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Hub Client Info Receiver interface: `GET`/`PUT {hubclientinfo}/{cc}/{party}`.
    ///
    /// The party in the URL is the party the `ClientInfo` is **about**, not the party that owns
    /// the object — a hub pushes information about every other party to each of its clients — so
    /// the ownership rule that guards the other client-owned-object URLs deliberately does not
    /// apply here.
    #[must_use]
    pub fn hub_client_info_receiver<H: HubClientInfoReceiver>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::HubClientInfo, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let put_one = handler;

        self.router = self.router.route(
            &at.path("/{country_code}/{party_id}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            Path((country_code, party_id)): Path<(String, String)>|
                            -> Result<_, OcpiErrorResponse> {
                    let request_ids = ids.0.clone();
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::HubClientInfo)?;
                    let Owner(party) = Owner::from_path(&country_code, &party_id)
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
                    get_one
                        .client_info(party, context)
                        .await
                        .map(|info| OcpiReply::ok(info).with_ids(request_ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            Path((country_code, party_id)): Path<(String, String)>,
                            OcpiJson(info): OcpiJson<crate::v2_3_0::hub_client_info::ClientInfo>|
                            -> Result<_, OcpiErrorResponse> {
                    let request_ids = ids.0.clone();
                    let context = context_of(auth, here, ids, Routing(None), &ModuleId::HubClientInfo)?;
                    let Owner(party) = Owner::from_path(&country_code, &party_id)
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
                    put_one
                        .put_client_info(party, info, context)
                        .await
                        .map(|created| {
                            OcpiReply::<()>::no_content()
                                .with_http_status(status_of(created))
                                .with_ids(request_ids.clone())
                        })
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))
                },
            ),
        );
        self
    }

    /// Mounts the Commands Sender interface: the callback the Receiver POSTs its result to.
    ///
    /// The path is `{commands}/{command}/{unique_id}`, which is the shape the specification's own
    /// example uses (`.../commands/RESERVE_NOW/1234`). Build the matching `response_url` with
    /// [`CallbackUrls::command_result`] so the two can never drift apart.
    ///
    /// > *This URL might contain a unique ID to be able to distinguish between StartSession
    /// > requests.*
    #[must_use]
    pub fn commands_sender<H: CommandsSender>(mut self, handler: H) -> Self {
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Commands, InterfaceRole::Sender);
        self.router = self.router.route(
            &at.path("/{command}/{unique_id}"),
            post(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path((_command, unique_id)): Path<(String, String)>,
                            OcpiJson(result): OcpiJson<crate::v2_3_0::commands::CommandResult>|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::Commands)?;
                    let ids = context.ids.clone();
                    handler
                        .command_result(unique_id, result, context)
                        .await
                        .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            ),
        );
        self
    }

    /// Mounts the Charging Profiles Receiver interface: `GET`/`PUT`/`DELETE` on a session.
    #[must_use]
    pub fn charging_profiles_receiver<H: ChargingProfilesReceiver>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::ChargingProfiles, InterfaceRole::Receiver);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::ChargingProfiles, InterfaceRole::Receiver);
        let get_one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let delete_one = handler;

        self.router = self.router.route(
            &at.path("/{session_id}"),
            get(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path(session_id): Path<String>,
                            Query(q): Query<ActiveProfileQuery>|
                            -> Result<_, OcpiErrorResponse> {
                    let request_ids = ids.0.clone();
                    let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                    let response_url = q
                        .response_url
                        .ok_or_else(|| missing_query("response_url"))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
                    get_one
                        .active_charging_profile(session_id, q.duration.unwrap_or(0), response_url, context)
                        .await
                        .map(|r| OcpiReply::ok(r).with_ids(request_ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))
                },
            )
            .put(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path(session_id): Path<String>,
                            OcpiJson(request): OcpiJson<
                    crate::v2_3_0::charging_profiles::SetChargingProfile,
                >|
                            -> Result<_, OcpiErrorResponse> {
                    let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                    let ids = context.ids.clone();
                    put_one
                        .set_charging_profile(session_id, request, context)
                        .await
                        .map(|r| OcpiReply::ok(r).with_ids(ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                },
            )
            .delete(
                async move |auth: Auth,
                            here: Here,
                            ids: Ids,
                            routing: Routing,
                            Path(session_id): Path<String>,
                            Query(q): Query<ActiveProfileQuery>|
                            -> Result<_, OcpiErrorResponse> {
                    let request_ids = ids.0.clone();
                    let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                    let response_url = q
                        .response_url
                        .ok_or_else(|| missing_query("response_url"))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
                    delete_one
                        .clear_charging_profile(session_id, response_url, context)
                        .await
                        .map(|r| OcpiReply::ok(r).with_ids(request_ids.clone()))
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))
                },
            ),
        );
        self
    }

    /// Mounts the Charging Profiles Sender interface: the three result callbacks and the
    /// CPO-initiated `PUT` of a changed active profile.
    ///
    /// See [`ChargingProfilesSender`] for why there are three callback paths rather than one, and
    /// [`CallbackUrls`] for building the `response_url`s that reach them.
    #[must_use]
    pub fn charging_profiles_sender<H: ChargingProfilesSender>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::ChargingProfiles, InterfaceRole::Sender);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::ChargingProfiles, InterfaceRole::Sender);
        let active = Arc::clone(&handler);
        let set = Arc::clone(&handler);
        let clear = Arc::clone(&handler);
        let pushed = handler;

        self.router = self
            .router
            .route(
                &at.path("/result/active/{unique_id}"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(unique_id): Path<String>,
                                OcpiJson(result): OcpiJson<
                        crate::v2_3_0::charging_profiles::ActiveChargingProfileResult,
                    >|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                        let ids = context.ids.clone();
                        active
                            .active_charging_profile_result(unique_id, result, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/result/set/{unique_id}"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(unique_id): Path<String>,
                                OcpiJson(result): OcpiJson<
                        crate::v2_3_0::charging_profiles::ChargingProfileResult,
                    >|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                        let ids = context.ids.clone();
                        set.charging_profile_result(unique_id, result, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/result/clear/{unique_id}"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(unique_id): Path<String>,
                                OcpiJson(result): OcpiJson<
                        crate::v2_3_0::charging_profiles::ClearProfileResult,
                    >|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                        let ids = context.ids.clone();
                        clear
                            .clear_profile_result(unique_id, result, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/{session_id}"),
                put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(session_id): Path<String>,
                                OcpiJson(profile): OcpiJson<
                        crate::v2_3_0::charging_profiles::ActiveChargingProfile,
                    >|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::ChargingProfiles)?;
                        let ids = context.ids.clone();
                        pushed
                            .put_active_charging_profile(session_id, profile, context)
                            .await
                            .map(|()| OcpiReply::<()>::no_content().with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Payments Sender interface: the terminals and financial advice this PTP owns.
    #[must_use]
    pub fn payments_sender<H: PaymentsSender>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::Payments, InterfaceRole::Sender);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Payments, InterfaceRole::Sender);
        let list = Arc::clone(&handler);
        let one = Arc::clone(&handler);
        let put_one = Arc::clone(&handler);
        let patch_one = Arc::clone(&handler);
        let activate = Arc::clone(&handler);
        let deactivate = Arc::clone(&handler);
        let fac_list = Arc::clone(&handler);
        let fac_one = handler;

        self.router = self
            .router
            .route(
                &at.path("/terminals"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                PageParams(query): PageParams,
                                State(state): State<Arc<OcpiState>>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        list.terminals(query, context)
                            .await
                            .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            // A static segment beats a capture at the same position, so this stays reachable
            // even though `/payments/terminals/{terminal_id}` also matches it.
            .route(
                &at.path("/terminals/activate"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                body: axum::body::Bytes|
                                -> Result<_, OcpiErrorResponse> {
                        let request_ids = ids.0.clone();
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        // Deliberately not `OcpiPatch`: this is a POST carrying a partial
                        // object, not an RFC 7396 merge patch, so the rule that a PATCH must
                        // carry `last_updated` does not apply to it.
                        let terminal = partial_object(&body)
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
                        activate
                            .activate_terminal(terminal, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(request_ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))
                    },
                ),
            )
            .route(
                &at.path("/terminals/{terminal_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(terminal_id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        one.terminal(terminal_id, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .put(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(terminal_id): Path<String>,
                                OcpiJson(terminal): OcpiJson<crate::v2_3_0::payments::Terminal>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        put_one
                            .put_terminal(terminal_id, terminal, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                )
                .patch(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(terminal_id): Path<String>,
                                OcpiPatch(patch): OcpiPatch<crate::v2_3_0::payments::Terminal>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        patch_one
                            .patch_terminal(terminal_id, patch, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/terminals/{terminal_id}/deactivate"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(terminal_id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        deactivate
                            .deactivate_terminal(terminal_id, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/financial-advice-confirmations"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                PageParams(query): PageParams,
                                State(state): State<Arc<OcpiState>>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        fac_list
                            .financial_advice_confirmations(query, context)
                            .await
                            .map(|page| page_reply(page, &state).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/financial-advice-confirmations/{id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        fac_one
                            .financial_advice_confirmation(id, context)
                            .await
                            .map(|f| OcpiReply::ok(f).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Mounts the Payments Receiver interface: the CPO's copy of the PTP's objects.
    ///
    /// Note the `POST`: unlike every other Receiver interface in OCPI these objects are created
    /// with `POST` and their URLs carry no owning party.
    #[must_use]
    pub fn payments_receiver<H: PaymentsReceiver>(mut self, handler: H) -> Self {
        self.check_interface_conflict(&ModuleId::Payments, InterfaceRole::Receiver);
        let handler = Arc::new(handler);
        let at = self.endpoint(ModuleId::Payments, InterfaceRole::Receiver);
        let get_terminal = Arc::clone(&handler);
        let post_terminal = Arc::clone(&handler);
        let get_fac = Arc::clone(&handler);
        let post_fac = handler;

        self.router = self
            .router
            .route(
                &at.path("/terminals"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                OcpiJson(terminal): OcpiJson<crate::v2_3_0::payments::Terminal>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        post_terminal
                            .post_terminal(terminal, context)
                            .await
                            .map(|t| OcpiReply::created(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/terminals/{terminal_id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(terminal_id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        get_terminal
                            .terminal(terminal_id, context)
                            .await
                            .map(|t| OcpiReply::ok(t).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/financial-advice-confirmations"),
                post(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                OcpiJson(confirmation): OcpiJson<
                        crate::v2_3_0::payments::FinancialAdviceConfirmation,
                    >|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        post_fac
                            .post_financial_advice_confirmation(confirmation, context)
                            .await
                            .map(|f| OcpiReply::created(f).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            )
            .route(
                &at.path("/financial-advice-confirmations/{id}"),
                get(
                    async move |auth: Auth,
                                here: Here,
                                ids: Ids,
                                routing: Routing,
                                Path(id): Path<String>|
                                -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, routing, &ModuleId::Payments)?;
                        let ids = context.ids.clone();
                        get_fac
                            .financial_advice_confirmation(id, context)
                            .await
                            .map(|f| OcpiReply::ok(f).with_ids(ids.clone()))
                            .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids))
                    },
                ),
            );
        self
    }

    /// Finishes the router.
    ///
    /// `/versions` and each version's details are added automatically and describe exactly what
    /// was mounted.
    ///
    /// # Panics
    ///
    /// Panics on a configuration that could only fail later, in front of a partner:
    ///
    /// * a served version this build cannot translate the canonical model into;
    /// * OCPI 2.1.1 among the versions without [`serve_2_1_1_as`](Self::serve_2_1_1_as);
    /// * a translated version with both interfaces of a module mounted and no
    ///   [`ServerConfig::receiver_path_prefix`], so the edge could not tell which object a body
    ///   is.
    pub fn build(self) -> Router {
        for version in &self.versions {
            assert!(
                crate::convert::wire::bridgeable(&crate::CANONICAL_VERSION, version),
                "this build cannot serve OCPI {version}: the handler traits speak the canonical {} model \
                 and there are no conversions between the two. Serve a version this build can translate \
                 (enable its Cargo feature), or the canonical one.",
                crate::CANONICAL_VERSION,
            );
        }
        assert!(
            self.legacy.is_some() || !self.versions.contains(&VersionNumber::V2_1_1),
            "OCPI 2.1.1 documents do not say who owns them or which role a party holds; say who this \
             party is towards 2.1.1 partners with OcpiRouter::serve_2_1_1_as",
        );
        if self.versions.iter().any(|v| *v != crate::CANONICAL_VERSION) {
            // The edge sees a path, not a route, so the receiver prefix is what tells it which
            // interface a request addressed. Without one it would translate some bodies with the
            // other interface's rules, and neither fails loudly.
            let doubled: Vec<String> = self
                .mounted
                .all()
                .iter()
                .filter(|(module, role)| {
                    *role == InterfaceRole::Sender && self.mounted.contains(module, InterfaceRole::Receiver)
                })
                .map(|(module, _)| module.to_string())
                .collect();
            assert!(
                self.config.receiver_prefix().is_some() || doubled.is_empty(),
                "a router serving a version other than OCPI {} translates every body at the edge, and \
                 it recognises a Receiver request by ServerConfig::receiver_path_prefix. With no prefix \
                 and both interfaces of {} mounted, it cannot tell the two apart. Set a \
                 receiver_path_prefix, or build one router per interface role.",
                crate::CANONICAL_VERSION,
                doubled.join(", "),
            );
        }

        let serves_legacy = self.versions.contains(&VersionNumber::V2_1_1);
        let state_for = |version: &VersionNumber, base_url: Url| {
            let mut config = self.config.clone();
            // OCPI 2.1.1 predates the Base64 rule; `/versions` is read before the version is known.
            config.quirks.accept_unencoded_token |=
                *version == VersionNumber::V2_1_1 || (serves_legacy && base_url == self.root);
            Arc::new(OcpiState {
                tokens: Arc::clone(&self.tokens),
                config,
                base_url,
                mounted: self.mounted.clone(),
                version: version.clone(),
                legacy: (*version == VersionNumber::V2_1_1).then(|| self.legacy.clone()).flatten(),
            })
        };

        let listed: Vec<crate::v2_3_0::versions::Version> = self
            .versions
            .iter()
            .map(|v| crate::v2_3_0::versions::Version::new(v.clone(), self.root.join(v.as_str())))
            .collect();
        let root_state = state_for(&crate::CANONICAL_VERSION, self.root.clone());
        let mut app = Router::new()
            .route(
                "/versions",
                get(async move |auth: Auth, ids: Ids| -> Result<_, OcpiErrorResponse> {
                    auth.0
                        .check_scope(&ModuleId::Versions)
                        .map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.0.clone()))?;
                    Ok(OcpiReply::ok(listed.clone()).with_ids(ids.0))
                }),
            )
            .with_state(Arc::clone(&root_state))
            .layer(axum::middleware::from_fn_with_state(root_state, super::bridge::record));

        for version in &self.versions {
            let state = state_for(version, self.root.join(version.as_str()));
            let details = Arc::clone(&state);
            let served = self
                .router
                .clone()
                .route(
                    "/",
                    get(async move |auth: Auth, here: Here, ids: Ids| -> Result<_, OcpiErrorResponse> {
                        let context = context_of(auth, here, ids, Routing(None), &ModuleId::Versions)?;
                        Ok(OcpiReply::ok(details.wire_details()).with_ids(context.ids))
                    }),
                )
                // Answers in the envelope too, so a mistyped URL is still a readable OCPI error.
                .fallback(async || {
                    OcpiErrorResponse::new(OcpiError::NotFound("no such endpoint here".to_owned()))
                })
                .method_not_allowed_fallback(async || {
                    OcpiErrorResponse::new(OcpiError::MethodNotAllowed(
                        "this endpoint does not take this method".to_owned(),
                    ))
                })
                .with_state(Arc::clone(&state))
                .layer(axum::middleware::from_fn_with_state(Arc::clone(&state), super::bridge::edge))
                .layer(axum::middleware::from_fn_with_state(state, super::bridge::record));
            app = app.nest(&format!("/{version}"), served);
        }
        app
    }
}

impl OcpiState {
    /// The version details as this version writes them: without `role` in OCPI 2.1.1.
    fn wire_details(&self) -> serde_json::Value {
        let details = self.version_details();
        #[cfg(feature = "v2_1_1")]
        if self.version == VersionNumber::V2_1_1 {
            use crate::v2_1_1::versions::{Endpoint, VersionDetails};
            let endpoints =
                details.endpoints.into_iter().map(|e| Endpoint::new(e.identifier, e.url)).collect();
            let legacy = VersionDetails {
                version: details.version,
                endpoints,
                extensions: crate::types::Extensions::default(),
            };
            return serde_json::to_value(legacy).unwrap_or_default();
        }
        serde_json::to_value(details).unwrap_or_default()
    }
}

/// Where an interface lives below the base URL: the one rule both the routes and the version
/// details are built from, so a route can never sit somewhere other than where it is advertised.
///
/// A Receiver interface is published under [`ServerConfig::receiver_path_prefix`] when there is
/// one; everything else, and every interface of a router with no prefix, sits at `/{module}`.
fn endpoint_path(prefix: Option<&str>, module: &ModuleId, role: InterfaceRole) -> String {
    debug_assert!(prefix.is_none_or(|p| !p.is_empty() && !p.starts_with('/') && !p.ends_with('/')));
    match prefix {
        Some(prefix) if role == InterfaceRole::Receiver => format!("/{prefix}/{module}"),
        _ => format!("/{module}"),
    }
}

/// One mounted interface, as [`OcpiRouter::endpoint`] recorded it. Its routes are written relative
/// to it, so none can name a path outside the URL the version details give for it.
struct Endpoint(String);

impl Endpoint {
    /// The route `below` this interface's endpoint: `""` for the endpoint itself, else a path
    /// starting with `/`.
    fn path(&self, below: &str) -> String {
        debug_assert!(below.is_empty() || below.starts_with('/'), "{below:?} is not below an endpoint");
        format!("{}{below}", self.0)
    }
}

/// The `?duration=` and `?response_url=` parameters of the Charging Profiles Receiver interface.
///
/// > *NOTE: As it is not common to add a body to a GET request, all parameters are added to the
/// > URL.*
#[derive(Debug, serde::Deserialize)]
struct ActiveProfileQuery {
    #[serde(default)]
    duration: Option<u64>,
    #[serde(default)]
    response_url: Option<Url>,
}

/// Decodes a body that is an object with fields left out, as `POST .../terminals/activate` is.
///
/// This is not a merge patch — nothing is being merged — so it is decoded as a plain JSON object
/// and wrapped, rather than going through the [`OcpiPatch`] extractor and picking up the rule
/// that a `PATCH` must carry `last_updated`. Payments is the only module with such a body.
fn partial_object<T>(body: &[u8]) -> Result<crate::transport::Patch<T>, OcpiError> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| OcpiError::MalformedJson(e.to_string()))?;
    if !value.is_object() {
        return Err(OcpiError::Decode { path: String::new(), message: "expected a JSON object".to_owned() });
    }
    Ok(crate::transport::Patch::from_value(value))
}

/// The `2001` for a URL parameter the specification marks required.
fn missing_query(name: &str) -> OcpiError {
    OcpiError::Decode { path: format!("?{name}"), message: format!("the {name} query parameter is required") }
}

/// Builds the `response_url`s that reach the callbacks this crate's router mounts.
///
/// The asynchronous halves of the Commands and Charging Profiles modules are the one place where
/// OCPI hands the URL shape to the implementation:
///
/// > *No structure defined. This is open to the eMSP to define, the URL is provided to the
/// > Receiver by the Sender.*
///
/// That freedom is easy to get wrong in a way that only shows up minutes later, when a Charge
/// Point answers into a 404. So the Sender-side mounts on [`OcpiRouter`] use fixed shapes, and
/// this type builds exactly those — pass the same `base_url` the router is published under and
/// the two cannot drift apart.
///
/// ```
/// use ocpi_kit::server::CallbackUrls;
/// use ocpi_kit::types::Url;
///
/// let urls = CallbackUrls::new(Url::new("https://msp.example.com/ocpi/emsp/2.3.0").unwrap());
/// assert_eq!(
///     urls.command_result("RESERVE_NOW", "1234").as_str(),
///     "https://msp.example.com/ocpi/emsp/2.3.0/commands/RESERVE_NOW/1234",
/// );
/// assert_eq!(
///     urls.clear_profile_result("5678").as_str(),
///     "https://msp.example.com/ocpi/emsp/2.3.0/chargingprofiles/result/clear/5678",
/// );
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackUrls {
    base: Url,
}

impl CallbackUrls {
    /// Callback URLs under `base_url`: the URL of the version details the peer registered with,
    /// `{root}/{version}`.
    #[must_use]
    pub const fn new(base_url: Url) -> Self {
        Self { base: base_url }
    }

    /// Callback URLs for a router published under `root`, in the version agreed with the peer.
    #[must_use]
    pub fn for_version(root: &Url, version: &VersionNumber) -> Self {
        Self { base: root.join(version.as_str()) }
    }

    /// The base URL these callbacks are built from.
    #[must_use]
    pub const fn base(&self) -> &Url {
        &self.base
    }

    /// `{base}/commands/{command}/{unique_id}` — where a `CommandResult` is expected.
    ///
    /// Put this in the `response_url` of a
    /// [`Command`](crate::v2_3_0::commands::Command); it reaches
    /// [`CommandsSender::command_result`] with `unique_id`.
    #[must_use]
    pub fn command_result(&self, command: &str, unique_id: &str) -> Url {
        self.base.join("commands").join(command).join(unique_id)
    }

    /// `{base}/chargingprofiles/result/active/{unique_id}` — for an `ActiveChargingProfileResult`.
    #[must_use]
    pub fn active_charging_profile_result(&self, unique_id: &str) -> Url {
        self.base.join("chargingprofiles/result/active").join(unique_id)
    }

    /// `{base}/chargingprofiles/result/set/{unique_id}` — for a `ChargingProfileResult`.
    #[must_use]
    pub fn charging_profile_result(&self, unique_id: &str) -> Url {
        self.base.join("chargingprofiles/result/set").join(unique_id)
    }

    /// `{base}/chargingprofiles/result/clear/{unique_id}` — for a `ClearProfileResult`.
    #[must_use]
    pub fn clear_profile_result(&self, unique_id: &str) -> Url {
        self.base.join("chargingprofiles/result/clear").join(unique_id)
    }
}

/// The `?type=` query parameter that the Tokens module uses.
#[derive(Debug, serde::Deserialize)]
struct TokenTypeQuery {
    #[serde(rename = "type", default)]
    token_type: Option<crate::v2_3_0::tokens::TokenType>,
}

/// Decodes a request body that the specification marks optional.
///
/// An empty body, and a body that is an empty JSON object, both mean "not given".
fn decode_optional_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<Option<T>, OcpiError> {
    let trimmed = body.trim_ascii();
    if trimmed.is_empty() || trimmed == b"{}" {
        return Ok(None);
    }
    Ok(Some(crate::decode::from_slice(trimmed)?))
}

fn status_of(created: super::traits::Created) -> http::StatusCode {
    http::StatusCode::from_u16(created.http_status()).unwrap_or(http::StatusCode::OK)
}

fn page_reply<T: crate::types::Validate>(page: Page<T>, state: &Arc<OcpiState>) -> OcpiReply<Vec<T>> {
    let mut headers = http::HeaderMap::new();
    let meta = PageMeta { limit: Some(state.config.max_page_limit), ..page.meta };
    meta.write_to(&mut headers);
    OcpiReply::ok(page.items).with_headers(headers)
}

/// Builds the handler context, enforcing the `CREDENTIALS_TOKEN_A` scope rule.
fn context_of(
    Auth(peer): Auth,
    Here { endpoint, lossy }: Here,
    Ids(ids): Ids,
    Routing(routing): Routing,
    module: &ModuleId,
) -> Result<RequestContext, OcpiErrorResponse> {
    peer.check_scope(module).map_err(|e| OcpiErrorResponse::new(e).with_ids(ids.clone()))?;
    Ok(RequestContext { peer, ids, routing, endpoint, lossy })
}

/// What the edge knows about a request: the advertised URL of the endpoint it arrived at, for
/// [`RequestContext::endpoint`], and what translating its body cost.
///
/// The URL is read from the path with the classification the edge translation uses, and turned
/// into a URL with [`endpoint_path`] — the rule the routes were mounted with — so it is the URL
/// the version details list for that interface.
struct Here {
    endpoint: Url,
    lossy: crate::convert::Lossy,
}

impl axum::extract::FromRequestParts<Arc<OcpiState>> for Here {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut http::request::Parts,
        state: &Arc<OcpiState>,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            endpoint: state.endpoint_url(parts.uri.path()),
            lossy: parts.extensions.remove::<crate::convert::Lossy>().unwrap_or_default(),
        })
    }
}

impl OcpiState {
    /// The advertised URL of the endpoint `path` addresses; the base URL for the version details.
    fn endpoint_url(&self, path: &str) -> Url {
        match self.endpoint_of(path) {
            Some((module, role, _)) if self.mounted.contains(&module, role) => {
                self.base_url.join(&endpoint_path(self.config.receiver_prefix(), &module, role))
            }
            // `/versions` and the version details are not interfaces of a module.
            _ => self.base_url.join(path),
        }
    }
}

/// Builds the context for a client-owned-object URL, enforcing the ownership rule as well.
fn owned_context(
    auth: Auth,
    here: Here,
    ids: Ids,
    routing: Routing,
    module: &ModuleId,
    country_code: &str,
    party_id: &str,
) -> Result<(RequestContext, PartyRef), OcpiErrorResponse> {
    let request_ids = ids.0.clone();
    let context = context_of(auth, here, ids, routing, module)?;
    let Owner(owner) = Owner::from_path(country_code, party_id)
        .map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids.clone()))?;
    context.peer.check_ownership(&owner).map_err(|e| OcpiErrorResponse::new(e).with_ids(request_ids))?;
    Ok((context, owner))
}

/// Refuses a pushed client-owned object whose body names another party or another id than the
/// URL it was pushed to, before the handler sees it.
///
/// The path is what ownership was checked against; a body that disagrees with it would reach the
/// handler as the path owner's object while naming someone else's. Identifiers are `CiString`s,
/// so the comparison ignores case.
///
/// > *"server implementations are advised to return 2001 when the {object-id} in the URL is
/// > different from the id in the object being pushed"*
///
/// Spec: 2.3.0 §transport_and_format_client_owned_object_push
fn pushed_matches_path(path: (&str, &str, &str), body: (&str, &str, &str)) -> Result<(), OcpiError> {
    pushed_matches_path_as("id", path, body)
}

/// Refuses an EVSE or Connector whose own identifier differs from the one in the URL it was
/// pushed to — the same rule as [`pushed_matches_path`], for objects that carry no owner.
fn sub_object_matches_path(field: &str, in_path: &str, in_body: &str) -> Result<(), OcpiError> {
    if in_path.eq_ignore_ascii_case(in_body) {
        Ok(())
    } else {
        Err(OcpiError::Decode {
            path: format!("/{field}"),
            message: format!("the object's {field} {in_body:?} does not match the {in_path:?} in the URL"),
        })
    }
}

/// [`pushed_matches_path`] for an object whose identifier is not called `id` — a Token's `uid`.
fn pushed_matches_path_as(
    id_field: &str,
    path: (&str, &str, &str),
    body: (&str, &str, &str),
) -> Result<(), OcpiError> {
    for (field, in_path, in_body) in
        [("country_code", path.0, body.0), ("party_id", path.1, body.1), (id_field, path.2, body.2)]
    {
        if !in_path.eq_ignore_ascii_case(in_body) {
            return Err(OcpiError::Decode {
                path: format!("/{field}"),
                message: format!(
                    "the object's {field} {in_body:?} does not match the {in_path:?} in the URL"
                ),
            });
        }
    }
    Ok(())
}

/// Decodes the body of `POST {commands}/{command}` into the right command object.
fn parse_command(name: &str, body: &[u8]) -> Result<crate::v2_3_0::commands::Command, OcpiError> {
    use crate::v2_3_0::commands::{
        CancelReservation, Command, CommandType, ReserveNow, StartSession, StopSession, UnlockConnector,
    };

    fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, OcpiError> {
        Ok(crate::decode::from_slice(body)?)
    }

    match CommandType::from(name) {
        CommandType::CancelReservation => Ok(Command::CancelReservation(decode::<CancelReservation>(body)?)),
        CommandType::ReserveNow => Ok(Command::ReserveNow(Box::new(decode::<ReserveNow>(body)?))),
        CommandType::StartSession => Ok(Command::StartSession(Box::new(decode::<StartSession>(body)?))),
        CommandType::StopSession => Ok(Command::StopSession(decode::<StopSession>(body)?)),
        CommandType::UnlockConnector => Ok(Command::UnlockConnector(decode::<UnlockConnector>(body)?)),
        other => Err(OcpiError::NotFound(format!("no such command: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_decoded_by_the_name_in_the_url() {
        let body = br#"{"response_url":"https://msp.example.com/cb/1","session_id":"101"}"#;
        let command = parse_command("STOP_SESSION", body).unwrap();
        assert_eq!(command.command_type(), crate::v2_3_0::commands::CommandType::StopSession);
        assert!(parse_command("nltnm-CUSTOM", body).is_err());
        // A body that is not the command it claims to be reports where it went wrong.
        let err = parse_command("STOP_SESSION", b"{}").unwrap_err();
        assert_eq!(err.status_code(), crate::transport::StatusCode::INVALID_PARAMETERS);
    }

    fn router(config: ServerConfig) -> OcpiRouter {
        OcpiRouter::new(
            Url::new("https://cpo.example.com/ocpi/cpo").expect("a valid URL"),
            Arc::new(super::super::InMemoryTokenStore::new()),
        )
        .with_config(config)
    }

    #[test]
    fn a_receiver_interface_lives_under_the_prefix_and_nothing_else_does() {
        use InterfaceRole::{Receiver, Sender};
        let commands = ModuleId::Commands;
        for (configured, at) in [("receiver", "receiver"), ("/emsp/", "emsp"), ("ocpi/in", "ocpi/in")] {
            let config = ServerConfig::default().with_receiver_path_prefix(configured);
            assert_eq!(config.receiver_prefix(), Some(at));
            let prefix = config.receiver_prefix();
            assert_eq!(endpoint_path(prefix, &commands, Receiver), format!("/{at}/commands"));
            assert_eq!(endpoint_path(prefix, &commands, Sender), "/commands");
        }
        for configured in ["", "/", "//"] {
            let config = ServerConfig::default().with_receiver_path_prefix(configured);
            assert_eq!(config.receiver_prefix(), None, "{configured:?}");
        }
        assert_eq!(endpoint_path(None, &commands, Receiver), "/commands");
    }

    struct Commands;

    impl CommandsReceiver for Commands {
        async fn command(
            &self,
            _command: crate::v2_3_0::commands::Command,
            _context: RequestContext,
        ) -> super::super::Handled<crate::v2_3_0::commands::CommandResponse> {
            unreachable!("never called: only the advertisement is under test")
        }
    }

    impl CommandsSender for Commands {
        async fn command_result(
            &self,
            _unique_id: String,
            _result: crate::v2_3_0::commands::CommandResult,
            _context: RequestContext,
        ) -> super::super::Handled<()> {
            unreachable!("never called: only the advertisement is under test")
        }
    }

    /// The defect a downstream party found: the Commands Receiver was advertised under the prefix
    /// and mounted without it, so a partner following the version details got a 404.
    #[test]
    fn the_commands_receiver_is_advertised_under_the_prefix_and_its_callback_is_not() {
        let details = router(ServerConfig::default())
            .commands_receiver(Commands)
            .commands_sender(Commands)
            .version_details(&VersionNumber::V2_3_0)
            .expect("the canonical version is served by default");
        let url = |role| {
            details
                .endpoints
                .iter()
                .find(|e| e.identifier == ModuleId::Commands && e.role == role)
                .map(|e| e.url.as_str().to_owned())
        };
        assert_eq!(
            url(InterfaceRole::Receiver).as_deref(),
            Some("https://cpo.example.com/ocpi/cpo/2.3.0/receiver/commands")
        );
        assert_eq!(
            url(InterfaceRole::Sender).as_deref(),
            Some("https://cpo.example.com/ocpi/cpo/2.3.0/commands")
        );
        // The Sender endpoint is where `CallbackUrls` writes the `response_url`.
        let callback = CallbackUrls::new(Url::new("https://cpo.example.com/ocpi/cpo/2.3.0").unwrap())
            .command_result("START_SESSION", "1");
        assert!(callback.as_str().starts_with(url(InterfaceRole::Sender).unwrap().as_str()));
    }

    /// The edge translation recognises an interface by the same rule the router mounts it with,
    /// so a request is translated with the rules of the interface it actually addressed.
    #[test]
    fn the_edge_translation_classifies_each_commands_route_as_the_interface_it_was_mounted_for() {
        let r = router(ServerConfig::default()).commands_receiver(Commands).commands_sender(Commands);
        let state = OcpiState {
            tokens: r.tokens,
            config: r.config,
            base_url: r.root.join("2.2.1"),
            mounted: r.mounted,
            version: VersionNumber::V2_2_1,
            legacy: None,
        };
        let receiver = state.endpoint_of("/receiver/commands/START_SESSION").unwrap();
        assert_eq!((receiver.0, receiver.1), (ModuleId::Commands, InterfaceRole::Receiver));
        let sender = state.endpoint_of("/commands/START_SESSION/1").unwrap();
        assert_eq!(
            (sender.0, sender.1, sender.2.as_str()),
            (ModuleId::Commands, InterfaceRole::Sender, "START_SESSION/1")
        );
    }

    /// The ambiguity does not care which interface was mounted first, so neither may the check.
    ///
    /// It fired from the Receiver mounts only, so mounting Receiver-then-Sender fell through to
    /// whatever `axum` says about a route conflict — a different message, at a different moment,
    /// about a different thing.
    #[test]
    fn an_ambiguous_pair_is_refused_in_both_mount_orders() {
        for module in [ModuleId::Locations, ModuleId::ChargingProfiles, ModuleId::Payments] {
            for (first, second) in [
                (InterfaceRole::Sender, InterfaceRole::Receiver),
                (InterfaceRole::Receiver, InterfaceRole::Sender),
            ] {
                let mut r = router(ServerConfig::default().one_router_per_role());
                r.mounted.add(module.clone(), first);
                let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    r.check_interface_conflict(&module, second);
                }));
                assert!(refused.is_err(), "{module} mounted {first} then {second} must be refused");
            }
        }
    }

    #[test]
    fn a_receiver_path_prefix_is_what_makes_the_pair_servable() {
        let mut r = router(ServerConfig::default());
        r.mounted.add(ModuleId::Locations, InterfaceRole::Sender);
        // The default prefix publishes the Receiver one segment deeper, so there is no ambiguity.
        r.check_interface_conflict(&ModuleId::Locations, InterfaceRole::Receiver);

        // And a module whose two interfaces have different URL shapes never had the problem.
        let mut r = router(ServerConfig::default().one_router_per_role());
        r.mounted.add(ModuleId::Tokens, InterfaceRole::Sender);
        r.check_interface_conflict(&ModuleId::Tokens, InterfaceRole::Receiver);
    }

    /// A bridging router cannot serve both interfaces of *any* module without a prefix.
    ///
    /// `check_interface_conflict` covers the modules whose two interfaces have the same path
    /// arity, because those confuse `axum`'s router. This is a wider problem and a quieter one:
    /// the translating middleware sees a path rather than a route, and with both interfaces at
    /// the same shape it cannot tell which object a body is — so it would translate some bodies
    /// with the wrong rules and skip others, neither of which fails visibly.
    #[test]
    fn a_bridging_router_refuses_both_interfaces_of_a_module_with_no_prefix() {
        let build = |version: VersionNumber, prefix: Option<&str>| {
            let config = match prefix {
                Some(p) => ServerConfig::default().with_receiver_path_prefix(p),
                None => ServerConfig::default().one_router_per_role(),
            };
            let mut r = OcpiRouter::new(
                Url::new("https://cpo.example.com/ocpi/cpo").expect("a valid URL"),
                Arc::new(super::super::InMemoryTokenStore::new()),
            )
            .versions([version])
            .with_config(config);
            // Tokens is not path-ambiguous, so nothing else refuses this combination.
            r.mounted.add(ModuleId::Tokens, InterfaceRole::Sender);
            r.mounted.add(ModuleId::Tokens, InterfaceRole::Receiver);
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || r.build()))
        };

        assert!(build(VersionNumber::V2_2_1, None).is_err(), "a 2.2.1 router must refuse it");
        assert!(build(VersionNumber::V2_2_1, Some("receiver")).is_ok(), "a prefix settles it");
        assert!(
            build(VersionNumber::V2_3_0, None).is_ok(),
            "a canonical router translates nothing, so it never had this problem",
        );
    }

    /// OCPI 2.1.1 lists one endpoint per module: the interface the declared role serves.
    #[test]
    fn a_2_1_1_partner_is_shown_one_endpoint_per_module_for_the_role_this_party_holds() {
        use crate::v2_3_0::types::Role;
        let party = crate::types::PartyRef::new("NL", "TNM").unwrap();
        let listed = |role| {
            let details = router(ServerConfig::default())
                .serve_2_1_1_as(PartyRole::new(party.clone(), role))
                .commands_receiver(Commands)
                .commands_sender(Commands)
                .version_details(&VersionNumber::V2_1_1)
                .expect("2.1.1 is served");
            details.endpoints.iter().map(|e| e.url.as_str().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(listed(Role::Cpo), ["https://cpo.example.com/ocpi/cpo/2.1.1/receiver/commands"]);
        assert_eq!(listed(Role::Emsp), ["https://cpo.example.com/ocpi/cpo/2.1.1/commands"]);
    }

    #[test]
    fn a_router_refuses_to_start_with_a_version_it_cannot_serve() {
        let build = |r: OcpiRouter| std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || r.build()));
        assert!(build(router(ServerConfig::default()).versions([VersionNumber::V2_2])).is_err());
        assert!(
            build(router(ServerConfig::default()).versions([VersionNumber::V2_1_1])).is_err(),
            "2.1.1 needs to be told who this party is"
        );
        let us = PartyRole::new(
            crate::types::PartyRef::new("NL", "TNM").unwrap(),
            crate::v2_3_0::types::Role::Cpo,
        );
        assert_eq!(
            build(router(ServerConfig::default()).serve_2_1_1_as(us)).is_ok(),
            cfg!(feature = "v2_1_1"),
            "served exactly when the build has the 2.1.1 model",
        );
    }

    #[test]
    fn every_documented_alternative_is_reachable_from_outside_the_crate() {
        // `ServerConfig` is `#[non_exhaustive]`, so a struct literal is not an option for a user;
        // the builders are the whole API and each one must exist.
        let config = ServerConfig::default()
            .with_quirks(Quirks::default())
            .with_max_page_limit(25)
            .with_receiver_path_prefix("emsp");
        assert_eq!(config.max_page_limit, 25);
        assert_eq!(config.receiver_path_prefix.as_deref(), Some("emsp"));
        assert_eq!(ServerConfig::default().one_router_per_role().receiver_path_prefix, None);
    }
}
