//! Every interface answers where the version details say it is.
//!
//! A partner learns this party's URLs from one document and nothing else:
//!
//! > *"The exact URL can be found by fetching the endpoint information from the API info
//! > endpoint."*
//!
//! So this file reads that document over a socket — never a URL written here — and calls every
//! endpoint it lists, both interfaces of every module, under every way a router can be laid out:
//! the default receiver prefix, a custom one, one router per role, and a router published as
//! OCPI 2.2.1. Without a token every endpoint must refuse with `401`, before any handler runs;
//! with one, none may answer with a routing `404`.
//!
//! It exists because the Commands Receiver was advertised under the receiver prefix and mounted
//! without it, and a downstream party found out the way a partner would have.

#![cfg(all(feature = "client", feature = "server", feature = "testkit"))]

use std::sync::{Arc, Mutex};

use axum::Router;
use ocpi_kit::server::{
    CallbackUrls, ChargingProfilesReceiver, ChargingProfilesSender, CommandsReceiver, CommandsSender,
    Created, Handled, HubClientInfoReceiver, HubClientInfoSender, OcpiRouter, PaymentsReceiver,
    PaymentsSender, RequestContext, ServerConfig,
};
use ocpi_kit::testkit::{MockPeer, sample, test_cpo, test_token};
use ocpi_kit::transport::{Page, PageQuery, Patch, StatusCode};
use ocpi_kit::types::{PartyRef, Url};
use ocpi_kit::v2_3_0::charging_profiles::{
    ActiveChargingProfile, ActiveChargingProfileResult, ChargingProfileResponse, ChargingProfileResponseType,
    ChargingProfileResult, ClearProfileResult, SetChargingProfile,
};
use ocpi_kit::v2_3_0::commands::{Command, CommandResponse, CommandResponseType, CommandResult};
use ocpi_kit::v2_3_0::hub_client_info::{ClientInfo, ConnectionStatus};
use ocpi_kit::v2_3_0::payments::{FinancialAdviceConfirmation, Terminal};
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::{InterfaceRole, ModuleId, VersionNumber};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// The interfaces MockPeer does not serve, each recording that it was called.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Extra(Arc<Mutex<Vec<String>>>);

impl Extra {
    fn record(&self, entry: impl Into<String>) {
        self.0.lock().expect("journal").push(entry.into());
    }

    fn entries(&self) -> Vec<String> {
        self.0.lock().expect("journal").clone()
    }
}

fn accepted() -> ChargingProfileResponse {
    ChargingProfileResponse::builder().result(ChargingProfileResponseType::Accepted).timeout(30u32).build()
}

fn terminal(id: &str) -> Terminal {
    Terminal::builder().terminal_id(id).last_updated(sample::timestamp()).build()
}

impl CommandsReceiver for Extra {
    async fn command(&self, command: Command, _c: RequestContext) -> Handled<CommandResponse> {
        let what = match &command {
            Command::StartSession(start) => format!("START_SESSION at {}", start.location_id),
            other => format!("{:?}", other.command_type()),
        };
        self.record(what);
        Ok(CommandResponse::builder().result(CommandResponseType::Accepted).timeout(30u32).build())
    }
}

impl CommandsSender for Extra {
    async fn command_result(
        &self,
        unique_id: String,
        result: CommandResult,
        _c: RequestContext,
    ) -> Handled<()> {
        self.record(format!("result {unique_id} {:?}", result.result));
        Ok(())
    }
}

impl ChargingProfilesReceiver for Extra {
    async fn active_charging_profile(
        &self,
        session_id: String,
        _duration_seconds: u64,
        _response_url: Url,
        _c: RequestContext,
    ) -> Handled<ChargingProfileResponse> {
        self.record(format!("active profile {session_id}"));
        Ok(accepted())
    }

    async fn set_charging_profile(
        &self,
        session_id: String,
        _request: SetChargingProfile,
        _c: RequestContext,
    ) -> Handled<ChargingProfileResponse> {
        self.record(format!("set profile {session_id}"));
        Ok(accepted())
    }

    async fn clear_charging_profile(
        &self,
        session_id: String,
        _response_url: Url,
        _c: RequestContext,
    ) -> Handled<ChargingProfileResponse> {
        self.record(format!("clear profile {session_id}"));
        Ok(accepted())
    }
}

impl ChargingProfilesSender for Extra {
    async fn active_charging_profile_result(
        &self,
        unique_id: String,
        _result: ActiveChargingProfileResult,
        _c: RequestContext,
    ) -> Handled<()> {
        self.record(format!("active result {unique_id}"));
        Ok(())
    }

    async fn charging_profile_result(
        &self,
        unique_id: String,
        _result: ChargingProfileResult,
        _c: RequestContext,
    ) -> Handled<()> {
        self.record(format!("set result {unique_id}"));
        Ok(())
    }

    async fn clear_profile_result(
        &self,
        unique_id: String,
        _result: ClearProfileResult,
        _c: RequestContext,
    ) -> Handled<()> {
        self.record(format!("clear result {unique_id}"));
        Ok(())
    }

    async fn put_active_charging_profile(
        &self,
        session_id: String,
        _profile: ActiveChargingProfile,
        _c: RequestContext,
    ) -> Handled<()> {
        self.record(format!("pushed profile {session_id}"));
        Ok(())
    }
}

impl PaymentsSender for Extra {
    async fn terminals(&self, _q: PageQuery, _c: RequestContext) -> Handled<Page<Terminal>> {
        self.record("terminals");
        Ok(Page::single(vec![terminal("T1")]))
    }

    async fn terminal(&self, terminal_id: String, _c: RequestContext) -> Handled<Terminal> {
        Ok(terminal(&terminal_id))
    }

    async fn put_terminal(&self, _id: String, terminal: Terminal, _c: RequestContext) -> Handled<Terminal> {
        Ok(terminal)
    }

    async fn patch_terminal(
        &self,
        id: String,
        patch: Patch<Terminal>,
        _c: RequestContext,
    ) -> Handled<Terminal> {
        patch.apply(&terminal(&id))
    }

    async fn activate_terminal(&self, _t: Patch<Terminal>, _c: RequestContext) -> Handled<Terminal> {
        Ok(terminal("NEW"))
    }

    async fn deactivate_terminal(&self, id: String, _c: RequestContext) -> Handled<Terminal> {
        Ok(terminal(&id))
    }

    async fn financial_advice_confirmations(
        &self,
        _q: PageQuery,
        _c: RequestContext,
    ) -> Handled<Page<FinancialAdviceConfirmation>> {
        Ok(Page::single(Vec::new()))
    }

    async fn financial_advice_confirmation(
        &self,
        id: String,
        _c: RequestContext,
    ) -> Handled<FinancialAdviceConfirmation> {
        Err(ocpi_kit::transport::OcpiError::NotFound(id))
    }
}

impl PaymentsReceiver for Extra {
    async fn terminal(&self, terminal_id: String, _c: RequestContext) -> Handled<Terminal> {
        self.record(format!("receiver terminal {terminal_id}"));
        Ok(terminal(&terminal_id))
    }

    async fn post_terminal(&self, terminal: Terminal, _c: RequestContext) -> Handled<Terminal> {
        Ok(terminal)
    }

    async fn financial_advice_confirmation(
        &self,
        id: String,
        _c: RequestContext,
    ) -> Handled<FinancialAdviceConfirmation> {
        Err(ocpi_kit::transport::OcpiError::NotFound(id))
    }

    async fn post_financial_advice_confirmation(
        &self,
        confirmation: FinancialAdviceConfirmation,
        _c: RequestContext,
    ) -> Handled<FinancialAdviceConfirmation> {
        Ok(confirmation)
    }
}

impl HubClientInfoSender for Extra {
    async fn list(&self, _q: PageQuery, _c: RequestContext) -> Handled<Page<ClientInfo>> {
        self.record("client infos");
        Ok(Page::single(vec![ClientInfo::new(
            test_cpo(),
            Role::Cpo,
            ConnectionStatus::Connected,
            sample::timestamp(),
        )]))
    }
}

impl HubClientInfoReceiver for Extra {
    async fn client_info(&self, party: PartyRef, _c: RequestContext) -> Handled<ClientInfo> {
        self.record(format!("client info {party}"));
        Ok(ClientInfo::new(party, Role::Cpo, ConnectionStatus::Offline, sample::timestamp()))
    }

    async fn put_client_info(
        &self,
        _party: PartyRef,
        _info: ClientInfo,
        _c: RequestContext,
    ) -> Handled<Created> {
        Ok(Created::Yes)
    }
}

// ---------------------------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------------------------

/// Which interfaces a router mounts.
#[derive(Clone, Copy, PartialEq)]
enum Roles {
    Both,
    Sender,
    Receiver,
}

/// Mounts every interface `roles` covers. Payments and Invoice Reconciliation exist only in 2.3.0.
fn mount(
    mut r: OcpiRouter,
    peer: &MockPeer,
    extra: &Extra,
    roles: Roles,
    version: &VersionNumber,
) -> OcpiRouter {
    let only_2_3 = *version == VersionNumber::V2_3_0;
    r = r.credentials(peer.clone());
    if roles != Roles::Receiver {
        r = r
            .locations_sender(peer.clone())
            .sessions_sender(peer.clone())
            .cdrs_sender(peer.clone())
            .tariffs_sender(peer.clone())
            .tokens_sender(peer.clone())
            .commands_sender(extra.clone())
            .charging_profiles_sender(extra.clone())
            .hub_client_info_sender(extra.clone());
        if only_2_3 {
            r = r.invoice_reconciliation_sender(peer.clone()).payments_sender(extra.clone());
        }
    }
    if roles != Roles::Sender {
        r = r
            .locations_receiver(peer.clone())
            .sessions_receiver(peer.clone())
            .cdrs_receiver(peer.clone())
            .tariffs_receiver(peer.clone())
            .tokens_receiver(peer.clone())
            .commands_receiver(extra.clone())
            .charging_profiles_receiver(extra.clone())
            .hub_client_info_receiver(extra.clone());
        if only_2_3 {
            r = r.invoice_reconciliation_receiver(peer.clone()).payments_receiver(extra.clone());
        }
    }
    r
}

/// One request each interface answers, relative to its advertised URL.
fn probes(
    module: &ModuleId,
    role: InterfaceRole,
    version: &VersionNumber,
) -> Vec<(http::Method, String, Value)> {
    use InterfaceRole::{Receiver, Sender};
    use http::Method as M;
    let none = Value::Null;
    let callback = "https://msp.example.com/ocpi/cb/1";
    let start_session = if *version == VersionNumber::V2_3_0 {
        serde_json::to_value(sample::start_session(Url::new(callback).unwrap()).unwrap()).unwrap()
    } else {
        serde_json::to_value(sample::v2_2_1::start_session(Url::new(callback).unwrap()).unwrap()).unwrap()
    };
    let get = |below: &str| (M::GET, below.to_owned(), none.clone());
    match (module, role) {
        (ModuleId::Locations, Sender) => vec![get(""), get("/LOC1")],
        (ModuleId::Locations, Receiver) => vec![get("/NL/TNM/LOC1")],
        (
            ModuleId::Credentials
            | ModuleId::HubClientInfo
            | ModuleId::Sessions
            | ModuleId::Tariffs
            | ModuleId::Tokens
            | ModuleId::Cdrs
            | ModuleId::InvoiceReconciliation,
            Sender,
        ) => {
            vec![get("")]
        }
        (ModuleId::Sessions, Receiver) => vec![get("/DE/ABC/S1")],
        (ModuleId::Tariffs, Receiver) => vec![get("/DE/ABC/T1")],
        (ModuleId::Tokens, Receiver) => vec![get("/DE/ABC/TOK1")],
        (ModuleId::Cdrs, Receiver) => vec![get("/CDR1")],
        (ModuleId::InvoiceReconciliation, Receiver) => vec![get("/DE/ABC/IR1")],
        (ModuleId::Commands, Sender) => vec![
            (M::POST, "/START_SESSION/1234".to_owned(), json!({ "result": "ACCEPTED" })),
            (M::POST, "/RESERVE_NOW/1234".to_owned(), json!({ "result": "ACCEPTED" })),
        ],
        (ModuleId::Commands, Receiver) => vec![
            (M::POST, "/START_SESSION".to_owned(), start_session),
            // A command name the specification does not define is the parser's answer, not a 404.
            (M::POST, "/NOT_A_COMMAND".to_owned(), json!({})),
        ],
        (ModuleId::ChargingProfiles, Sender) => {
            vec![(M::POST, "/result/set/1".to_owned(), json!({ "result": "ACCEPTED" }))]
        }
        (ModuleId::ChargingProfiles, Receiver) => {
            vec![get(&format!("/S1?duration=60&response_url={callback}"))]
        }
        (ModuleId::HubClientInfo, Receiver) => vec![get("/NL/TNM")],
        (ModuleId::Payments, Sender) => vec![get("/terminals")],
        (ModuleId::Payments, Receiver) => vec![get("/terminals/T1")],
        other => panic!("no probe for {other:?}: a module was mounted that this test does not know"),
    }
}

/// One served layout: the base URLs a partner is given, and what is behind them.
struct Served {
    bases: Vec<(Url, VersionNumber)>,
    extra: Extra,
    _handle: tokio::task::JoinHandle<()>,
}

/// Serves `routers` (each `(path, version, config, roles)`) on one socket, nested at `path`.
async fn serve(routers: &[(&str, VersionNumber, ServerConfig, Roles)]) -> Served {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let host = format!("http://127.0.0.1:{}", listener.local_addr().expect("an address").port());
    let extra = Extra::default();
    let mut app = Router::new();
    let mut bases = Vec::new();
    for (path, version, config, roles) in routers {
        let root = Url::new(format!("{host}{path}")).expect("valid URL");
        let peer = MockPeer::cpo(root.clone()).seeded();
        let versions = std::slice::from_ref(version);
        let router = OcpiRouter::new(root.clone(), peer.token_store_for(versions))
            .versions(versions.iter().cloned())
            .with_config(config.clone());
        app = app.nest(path, mount(router, &peer, &extra, *roles, version).build());
        bases.push((root.join(version.as_str()), version.clone()));
    }
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Served { bases, extra, _handle: handle }
}

/// The endpoints the version details served at `base` list.
async fn advertised(http: &reqwest::Client, base: &Url) -> Vec<(ModuleId, InterfaceRole, String)> {
    let details: Value = http
        .get(base.as_str())
        .header("Authorization", test_token("c").to_header_value())
        .send()
        .await
        .expect("the version details answer")
        .json()
        .await
        .expect("an OCPI envelope");
    details["data"]["endpoints"]
        .as_array()
        .expect("a list of endpoints")
        .iter()
        .map(|e| {
            let module: ModuleId = serde_json::from_value(e["identifier"].clone()).expect("a module id");
            let role: InterfaceRole = serde_json::from_value(e["role"].clone()).expect("a role");
            (module, role, e["url"].as_str().expect("a URL").to_owned())
        })
        .collect()
}

async fn call(
    http: &reqwest::Client,
    method: &http::Method,
    url: &str,
    body: &Value,
    token: bool,
) -> (u16, Option<Value>) {
    let mut request = http.request(method.clone(), url);
    if token {
        request = request.header("Authorization", test_token("c").to_header_value());
    }
    if !body.is_null() {
        request = request.json(body);
    }
    let response = request.send().await.expect("the request completes");
    let status = response.status().as_u16();
    let body = response.json::<Value>().await.ok().filter(|v| v.get("status_code").is_some());
    (status, body)
}

/// Calls every advertised endpoint twice — without a token, then with one — and returns how many
/// requests were made.
async fn sweep(served: &Served) -> usize {
    let http = reqwest::Client::new();
    let mut requests = Vec::new();
    for (base, version) in &served.bases {
        for (module, role, url) in advertised(&http, base).await {
            for (method, below, body) in probes(&module, role, version) {
                requests.push((
                    format!("{module} {role} {method} {below} on {version}"),
                    method,
                    format!("{url}{below}"),
                    body,
                ));
            }
        }
    }

    for (what, method, url, body) in &requests {
        let (status, envelope) = call(&http, method, url, body, false).await;
        assert_eq!(status, 401, "{what}: {url} without a token");
        assert!(envelope.is_some(), "{what}: {url} refused without an OCPI envelope, so no route matched");
    }
    assert_eq!(served.extra.entries(), Vec::<String>::new(), "a handler ran for a request without a token");

    for (what, method, url, body) in &requests {
        let (status, envelope) = call(&http, method, url, body, true).await;
        assert!(
            envelope.is_some(),
            "{what}: {url} answered {status} without an OCPI envelope: no route matched"
        );
    }
    requests.len()
}

fn eleven_interfaces_each(count: usize, at_least: usize) {
    assert!(count >= at_least, "only {count} requests: an interface was not advertised");
}

#[tokio::test]
async fn every_endpoint_answers_under_the_default_prefix() {
    let served = serve(&[("/ocpi", VersionNumber::V2_3_0, ServerConfig::default(), Roles::Both)]).await;
    eleven_interfaces_each(sweep(&served).await, 22);
    assert!(
        served.extra.entries().contains(&"START_SESSION at LOC1".to_owned()),
        "{:?}",
        served.extra.entries()
    );
}

#[tokio::test]
async fn every_endpoint_answers_under_a_custom_prefix() {
    let config = ServerConfig::default().with_receiver_path_prefix("/emsp/");
    let served = serve(&[("/ocpi", VersionNumber::V2_3_0, config, Roles::Both)]).await;
    eleven_interfaces_each(sweep(&served).await, 22);
}

#[tokio::test]
async fn every_endpoint_answers_with_one_router_per_role() {
    let split = ServerConfig::default().one_router_per_role();
    let served = serve(&[
        ("/ocpi/cpo", VersionNumber::V2_3_0, split.clone(), Roles::Sender),
        ("/ocpi/emsp", VersionNumber::V2_3_0, split, Roles::Receiver),
    ])
    .await;
    eleven_interfaces_each(sweep(&served).await, 22);
}

#[tokio::test]
async fn every_endpoint_answers_on_a_2_2_1_router() {
    let served = serve(&[("/ocpi", VersionNumber::V2_2_1, ServerConfig::default(), Roles::Both)]).await;
    eleven_interfaces_each(sweep(&served).await, 18);
    assert!(
        served.extra.entries().contains(&"START_SESSION at LOC1".to_owned()),
        "{:?}",
        served.extra.entries()
    );
    assert!(
        served.extra.entries().contains(&"result 1234 Accepted".to_owned()),
        "{:?}",
        served.extra.entries()
    );
}

#[tokio::test]
async fn every_endpoint_answers_on_a_2_2_1_receiver_router_without_a_prefix() {
    let served = serve(&[(
        "/ocpi/cpo",
        VersionNumber::V2_2_1,
        ServerConfig::default().one_router_per_role(),
        Roles::Receiver,
    )])
    .await;
    eleven_interfaces_each(sweep(&served).await, 9);
    assert!(
        served.extra.entries().contains(&"START_SESSION at LOC1".to_owned()),
        "{:?}",
        served.extra.entries()
    );
}

/// The asynchronous half of a remote start against an eMSP on 2.2.1: the CPO posts the result to
/// the `response_url` this crate built, and the eMSP's handler gets it — rather than the edge
/// translation decoding a `CommandResult` as the `StartSession` the path names.
#[tokio::test]
async fn a_command_result_reaches_a_2_2_1_emsp_at_the_url_it_published() {
    let served = serve(&[("/ocpi/emsp", VersionNumber::V2_2_1, ServerConfig::default(), Roles::Both)]).await;
    let callbacks = CallbackUrls::new(served.bases[0].0.clone());
    let http = reqwest::Client::new();
    for command in ["START_SESSION", "RESERVE_NOW"] {
        let url = callbacks.command_result(command, "1234");
        let body = serde_json::to_value(sample::command_result()).unwrap();
        let (status, envelope) = call(&http, &http::Method::POST, url.as_str(), &body, true).await;
        let envelope = envelope.unwrap_or_else(|| panic!("{command}: {status} without an envelope"));
        assert_eq!(envelope["status_code"], StatusCode::SUCCESS.get(), "{command}: {envelope}");
    }
    assert_eq!(served.extra.entries(), vec!["result 1234 Accepted", "result 1234 Accepted"]);
}
