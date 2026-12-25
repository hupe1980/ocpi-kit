//! A partner still on OCPI 2.1.1, on both sides of the socket.
//!
//! The application is written against the canonical 2.3.0 model and never learns the partner's
//! version. These tests assert on the 2.1.1 JSON that crosses the socket — flat credentials,
//! objects without an owner, `auth_id`, a CDR with a whole Location — and on the loss account
//! that comes with every crossing.

#![cfg(all(feature = "client", feature = "server", feature = "testkit", feature = "v2_1_1"))]

use std::sync::{Arc, Mutex};

use ocpi_kit::client::{ClientConfig, Conformance, OcpiClient, Outcome, Registration};
use ocpi_kit::convert::Lossy;
use ocpi_kit::convert::legacy::Parties;
use ocpi_kit::convert::wire::ObjectKind;
use ocpi_kit::server::{Created, Handled, LocationsReceiver, OcpiRouter, RequestContext};
use ocpi_kit::testkit::{MockPeer, sample, test_cpo, test_msp, test_token};
use ocpi_kit::transport::{CredentialsToken, PageQuery, Patch};
use ocpi_kit::types::{PartyRef, Url, Validate};
use ocpi_kit::v2_3_0::credentials::PartyRole;
use ocpi_kit::v2_3_0::locations::{Connector, Evse, Location};
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::{VersionNumber, v2_1_1};
use serde_json::{Value, json};

const V2_1_1: VersionNumber = VersionNumber::V2_1_1;
const V2_3_0: VersionNumber = VersionNumber::V2_3_0;

/// The application's Location store, which also keeps what each translation cost.
#[derive(Clone)]
struct Locations {
    peer: MockPeer,
    accounts: Arc<Mutex<Vec<Lossy>>>,
}

impl LocationsReceiver for Locations {
    async fn location(&self, o: PartyRef, id: String, c: RequestContext) -> Handled<Location> {
        LocationsReceiver::location(&self.peer, o, id, c).await
    }
    async fn put_location(&self, o: PartyRef, location: Location, c: RequestContext) -> Handled<Created> {
        self.accounts.lock().expect("not poisoned").push(c.lossy.clone());
        self.peer.put_location(o, location, c).await
    }
    async fn put_evse(&self, o: PartyRef, id: String, evse: Evse, c: RequestContext) -> Handled<Created> {
        self.peer.put_evse(o, id, evse, c).await
    }
    async fn put_connector(
        &self,
        o: PartyRef,
        id: String,
        uid: String,
        connector: Connector,
        c: RequestContext,
    ) -> Handled<Created> {
        self.peer.put_connector(o, id, uid, connector, c).await
    }
    async fn patch(
        &self,
        o: PartyRef,
        id: String,
        uid: Option<String>,
        connector: Option<String>,
        patch: Patch<Value>,
        c: RequestContext,
    ) -> Handled<()> {
        self.accounts.lock().expect("not poisoned").push(c.lossy.clone());
        LocationsReceiver::patch(&self.peer, o, id, uid, connector, patch, c).await
    }
}

struct Running {
    root: Url,
    peer: MockPeer,
    accounts: Arc<Mutex<Vec<Lossy>>>,
}

/// A seeded mock party in `role`, serving `versions` from one router.
async fn start(role: Role, versions: &[VersionNumber]) -> Running {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let peer =
        if role == Role::Cpo { MockPeer::cpo(root.clone()) } else { MockPeer::msp(root.clone()) }.seeded();
    let accounts = Arc::new(Mutex::new(Vec::new()));
    let locations = Locations { peer: peer.clone(), accounts: Arc::clone(&accounts) };
    let router = OcpiRouter::new(root.clone(), peer.token_store_for(versions))
        .versions(versions.iter().filter(|v| **v != V2_1_1).cloned());
    let router = if versions.contains(&V2_1_1) {
        router.serve_2_1_1_as(PartyRole::new(peer.party().clone(), role))
    } else {
        router
    };
    let app = router
        .credentials(peer.clone())
        .locations_sender(peer.clone())
        .locations_receiver(locations)
        .tariffs_sender(peer.clone())
        .sessions_sender(peer.clone())
        .cdrs_sender(peer.clone())
        .cdrs_receiver(peer.clone())
        .tokens_sender(peer.clone())
        .tokens_receiver(peer.clone())
        .build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Running { root, peer, accounts }
}

fn client() -> OcpiClient {
    OcpiClient::with_config(ClientConfig::for_testing()).expect("can build a client")
}

/// One request as a 2.1.1 platform sends it: the token as issued, no routing headers.
async fn legacy(method: reqwest::Method, url: &Url, token: &str, body: Option<&Value>) -> (u16, Value) {
    let mut request = reqwest::Client::new()
        .request(method, url.as_str())
        .header("Authorization", format!("Token {token}"));
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.expect("the server answers");
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

fn typed<T: serde::de::DeserializeOwned + Validate>(value: &Value) -> T {
    let object: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{e}: {value}"));
    object.validate().unwrap_or_else(|e| panic!("{e}: {value}"));
    object
}

// ---------------------------------------------------------------------------------------------
// A 2.1.1 platform calling a 2.3.0 application
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_2_1_1_platform_registers_and_reads_flat_credentials() {
    let cpo = start(Role::Cpo, &[V2_3_0, V2_1_1]).await;

    // One versions endpoint lists both, and takes the bootstrap token as 2.1.1 writes it.
    let (status, versions) =
        legacy(reqwest::Method::GET, &cpo.root.join("versions"), "test-token-a", None).await;
    assert_eq!(status, 200, "{versions}");
    let listed = versions["data"].as_array().expect("a list");
    assert_eq!(listed.len(), 2, "{versions}");
    let details_url = listed.iter().find(|v| v["version"] == "2.1.1").expect("2.1.1 is listed")["url"]
        .as_str()
        .expect("a URL");
    assert_eq!(details_url, cpo.root.join("2.1.1").as_str());

    // Its details list one endpoint per module and no role.
    let (_, details) =
        legacy(reqwest::Method::GET, &Url::new(details_url).expect("valid URL"), "test-token-a", None).await;
    let details: v2_1_1::VersionDetails = typed(&details["data"]);
    let endpoint = |module: &str| {
        let found: Vec<_> = details.endpoints.iter().filter(|e| e.identifier.as_str() == module).collect();
        assert_eq!(found.len(), 1, "{module}: {details:?}");
        found[0].url.clone()
    };
    assert!(endpoint("tokens").as_str().ends_with("/2.1.1/receiver/tokens"), "a CPO receives tokens");
    assert!(endpoint("cdrs").as_str().ends_with("/2.1.1/cdrs"), "and is pulled for CDRs");

    // The handshake, with the 2.1.1 object: one party, no roles.
    let ours = serde_json::to_value(
        sample::v2_1_1::credentials("partner-token-b", "https://msp.example.com/versions").unwrap(),
    )
    .unwrap();
    assert!(ours.get("roles").is_none() && ours.get("party_id").is_some(), "{ours}");
    let (status, answer) =
        legacy(reqwest::Method::POST, &endpoint("credentials"), "test-token-a", Some(&ours)).await;
    assert_eq!((status, &answer["status_code"]), (200, &json!(1000)), "{answer}");
    let theirs: v2_1_1::Credentials = typed(&answer["data"]);
    assert_eq!((theirs.country_code.as_str(), theirs.party_id.as_str()), ("NL", "TNM"));
    assert!(answer["data"].get("roles").is_none(), "{answer}");
}

#[tokio::test]
async fn a_2_1_1_token_push_reaches_the_handler_as_a_canonical_token() {
    let cpo = start(Role::Cpo, &[V2_1_1]).await;
    let pushed = serde_json::to_value(sample::v2_1_1::token("04A1B2C3").unwrap()).unwrap();
    assert!(pushed.get("country_code").is_none() && pushed.get("contract_id").is_none(), "{pushed}");

    let url = cpo.root.join("2.1.1/receiver/tokens/DE/ABC/04A1B2C3");
    let (status, answer) = legacy(reqwest::Method::PUT, &url, "test-token-c", Some(&pushed)).await;
    assert_eq!((status, &answer["status_code"]), (201, &json!(1000)), "{answer}");

    // The handler was given a 2.3.0 Token: owned by the platform that pushed it, `auth_id` as
    // `contract_id`.
    let stored = cpo.peer.tokens.get("04A1B2C3").expect("the handler stored it");
    stored.validate().expect("a valid canonical Token");
    assert_eq!((stored.country_code.as_str(), stored.party_id.as_str()), ("DE", "ABC"));
    assert_eq!(stored.contract_id.as_str(), pushed["auth_id"]);

    // It reads back in the shape it came in.
    let (_, read) = legacy(reqwest::Method::GET, &url, "test-token-c", None).await;
    let read: v2_1_1::Token = typed(&read["data"]);
    assert_eq!(read.auth_id.as_str(), pushed["auth_id"]);

    // Another party's objects stay out of reach: the URL names whose they are.
    let foreign = cpo.root.join("2.1.1/receiver/tokens/NL/XXX/04A1B2C3");
    let (status, _) = legacy(reqwest::Method::PUT, &foreign, "test-token-c", Some(&pushed)).await;
    assert_eq!(status, 404);
    // A body that is not a 2.1.1 Token is refused before the handler.
    let (_, refused) =
        legacy(reqwest::Method::PUT, &url, "test-token-c", Some(&json!({"uid": "04A1B2C3"}))).await;
    assert_eq!(refused["status_code"], 2001, "{refused}");
}

#[tokio::test]
async fn a_2_1_1_platform_pulls_and_is_pushed_objects_in_its_own_shape() {
    let cpo = start(Role::Cpo, &[V2_3_0, V2_1_1]).await;
    let (_, cdrs) =
        legacy(reqwest::Method::GET, &cpo.root.join("2.1.1/cdrs"), "test-token-2.1.1", None).await;
    let cdr = &cdrs["data"][0];
    let read: v2_1_1::Cdr = serde_json::from_value(cdr.clone()).expect("a 2.1.1 CDR");
    assert_eq!(read.id.as_str(), "CDR1");
    // A CDR does not record the connector's voltage and amperage; 2.1.1 wants them, so they are
    // written as 0, and that is the only thing a strict reader finds — and the account names.
    let violations = read.validate().expect_err("voltage and amperage 0");
    assert!(
        violations
            .as_slice()
            .iter()
            .all(|v| v.pointer.ends_with("/voltage") || v.pointer.ends_with("/amperage")),
        "{violations}"
    );
    assert!(cdr.get("stop_date_time").is_some() && cdr.get("end_date_time").is_none(), "{cdr}");
    assert!(cdr["total_cost"].is_number() || cdr["total_cost"].is_string(), "a bare cost: {cdr}");
    assert!(cdr["location"]["evses"][0]["connectors"][0].is_object(), "the Location itself: {cdr}");
    assert!(cdr.get("country_code").is_none() && cdr.get("cdr_token").is_none(), "{cdr}");
    // The same crossing, asked for directly, says what it cost.
    let parties = Parties::cpo(test_cpo()).with_peer(test_msp());
    let canonical = serde_json::to_value(sample::cdr("CDR1").unwrap()).unwrap();
    let crossed =
        ObjectKind::Cdr.bridge_with(&V2_3_0, &V2_1_1, canonical, Some(&parties)).expect("it crosses");
    assert_eq!(&crossed.value, cdr, "the edge and the conversion agree");
    assert!(crossed.lossy.iter().any(|l| l.pointer == "/cdr_location" && l.reason.contains("assumed")));
    assert!(crossed.lossy.iter().any(|l| l.pointer == "/session_id"), "{:?}", crossed.lossy);

    let (_, locations) =
        legacy(reqwest::Method::GET, &cpo.root.join("2.1.1/locations"), "test-token-2.1.1", None).await;
    let _: v2_1_1::Location = typed(&locations["data"][0]);
    let (_, tariffs) =
        legacy(reqwest::Method::GET, &cpo.root.join("2.1.1/tariffs"), "test-token-2.1.1", None).await;
    let _: v2_1_1::Tariff = typed(&tariffs["data"][0]);
}

#[tokio::test]
async fn a_2_1_1_location_push_tells_the_handler_what_the_translation_assumed() {
    // This application is the eMSP; the 2.1.1 partner is a CPO pushing its Locations.
    let msp = start(Role::Emsp, &[V2_1_1]).await;
    let mut pushed = serde_json::to_value(sample::v2_1_1::location("LOC9").unwrap()).unwrap();
    // 2.1.1 lets a Location go without a time zone; 2.2.1 and later do not.
    pushed.as_object_mut().expect("an object").remove("time_zone");
    assert!(pushed.get("country_code").is_none(), "{pushed}");
    let url = msp.root.join("2.1.1/receiver/locations/NL/TNM/LOC9");
    let (status, answer) = legacy(reqwest::Method::PUT, &url, "test-token-c", Some(&pushed)).await;
    assert_eq!((status, &answer["status_code"]), (201, &json!(1000)), "{answer}");

    let stored = msp.peer.locations.get("LOC9").expect("the handler stored it");
    stored.validate().expect("a valid canonical Location");
    assert_eq!((stored.country_code.as_str(), stored.party_id.as_str()), ("NL", "TNM"));
    {
        let accounts = msp.accounts.lock().expect("not poisoned");
        let account = accounts.last().expect("the handler saw the account");
        let assumed: Vec<_> = account.iter().filter(|l| l.reason.starts_with("assumed")).collect();
        assert!(assumed.iter().any(|l| l.pointer == "/time_zone"), "{account:?}");
    }

    // A patch crosses field by field: a connector's `voltage` is `max_voltage` on this side.
    let connector = msp.root.join("2.1.1/receiver/locations/NL/TNM/LOC9/3256/1");
    let patch = json!({"voltage": 230, "last_updated": "2024-02-01T00:00:00Z"});
    let (_, answer) = legacy(reqwest::Method::PATCH, &connector, "test-token-c", Some(&patch)).await;
    assert_eq!(answer["status_code"], 1000, "{answer}");
    let stored = serde_json::to_value(msp.peer.locations.get("LOC9").expect("still there")).unwrap();
    assert_eq!(stored["evses"][0]["connectors"][0]["max_voltage"], 230, "{stored}");

    // A field that cannot cross alone refuses the whole patch, before the handler: a Location's
    // `type` became `parking_type`, with other values.
    let (_, refused) =
        legacy(reqwest::Method::PATCH, &url, "test-token-c", Some(&json!({"type": "OTHER"}))).await;
    assert_eq!(refused["status_code"], 3000, "{refused}");
    let message = refused["status_message"].as_str().expect("an explanation");
    assert!(message.contains("`type`") && message.contains("PUT instead"), "{message}");
}

// ---------------------------------------------------------------------------------------------
// A registered version is the only one a platform may call
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_platform_calling_another_version_than_it_registered_is_refused() {
    let cpo = start(Role::Cpo, &[V2_3_0, V2_1_1]).await;
    // `test-token-c` is registered in 2.3.0, `test-token-2.1.1` in 2.1.1.
    let before = cpo.peer.tokens.get("04A1B2C3").is_none();
    let pushed = serde_json::to_value(sample::v2_1_1::token("04A1B2C3").unwrap()).unwrap();
    for (method, path, body) in [
        (reqwest::Method::GET, "2.1.1/locations", None),
        (reqwest::Method::PUT, "2.1.1/receiver/tokens/DE/ABC/04A1B2C3", Some(&pushed)),
    ] {
        let url = cpo.root.join(path);
        let response = reqwest::Client::new()
            .request(method, url.as_str())
            .header("Authorization", test_token("c").to_header_value())
            .json(body.unwrap_or(&Value::Null))
            .send()
            .await
            .expect("the server answers");
        assert_eq!(response.status().as_u16(), 200, "{path}");
        let answer: Value = response.json().await.expect("an OCPI envelope");
        assert_eq!(answer["status_code"], 2001, "{answer}");
        let message = answer["status_message"].as_str().expect("an explanation");
        assert!(message.contains("2.3.0") && message.contains("2.1.1"), "{message}");
    }
    assert!(before && cpo.peer.tokens.get("04A1B2C3").is_none(), "the handler was never called");

    // The other way round too, and a 2.1.1 token form is not a way in to the 2.3.0 endpoints.
    let (status, answer) =
        legacy(reqwest::Method::GET, &cpo.root.join("2.3.0/locations"), "test-token-2.1.1", None).await;
    assert_eq!(status, 401, "an unencoded token is only read where 2.1.1 is spoken: {answer}");

    // Versions, details and credentials stay reachable, so a platform can move with a PUT.
    for path in ["versions", "2.1.1", "2.1.1/credentials"] {
        let (status, answer) = legacy(reqwest::Method::GET, &cpo.root.join(path), "test-token-c", None).await;
        assert_eq!((status, &answer["status_code"]), (200, &json!(1000)), "{path}: {answer}");
    }
}

// ---------------------------------------------------------------------------------------------
// A 2.3.0 application calling a 2.1.1 platform
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_client_registers_with_a_2_1_1_platform_and_speaks_its_version() {
    // The partner: an eMSP that only speaks 2.1.1. This application is the CPO.
    let msp = start(Role::Emsp, &[V2_1_1]).await;
    let client = client();
    let ours = sample::credentials("cpo-token-b", "https://cpo.example.com/ocpi/versions").unwrap();

    let discovered = Registration::new(msp.root.join("versions"), test_token("a"))
        .discover(client.transport())
        .await
        .expect("the token is retried as 2.1.1 writes it");
    let selected =
        discovered.select_best(client.transport()).await.expect("2.1.1 is a version this build speaks");
    assert_eq!(*selected.version(), V2_1_1);
    let peer = selected.register(client.transport(), &ours).await.expect("the handshake completes");
    assert_eq!(*peer.version(), V2_1_1);
    assert_eq!(peer.acting_as(), Some(&PartyRole::new(test_cpo(), Role::Cpo)));
    assert_eq!(peer.default_party(), Some(&test_msp()), "the flat credentials named the partner");

    // A CDR goes out as 2.1.1 and is stored by the partner as a canonical one.
    let mut cdr = sample::cdr("CDR-OUT").unwrap();
    cdr.cdr_token.country_code = test_msp().country_code;
    cdr.cdr_token.party_id = test_msp().party_id;
    let location = client.peer(&peer, test_cpo()).cdrs().post(&cdr).await.expect("the CDR is accepted");
    assert!(location.is_some_and(|url| url.as_str().contains("/2.1.1/")), "the partner's own URL");
    let stored = msp.peer.cdrs.get("CDR-OUT").expect("the partner stored it");
    assert_eq!(stored.total_cost.before_taxes, cdr.total_cost.before_taxes);
    assert_eq!(stored.cdr_location.evse_uid, cdr.cdr_location.evse_uid);

    // Tokens come back as canonical objects, owned by the partner.
    let tokens = client
        .peer(&peer, test_cpo())
        .tokens()
        .list(PageQuery::new())
        .expect("advertised")
        .collect_all()
        .await;
    let tokens = tokens.expect("a page of 2.1.1 tokens, translated");
    assert_eq!(tokens.len(), 1);
    tokens[0].validate().expect("a valid canonical Token");
    assert_eq!((tokens[0].country_code.as_str(), tokens[0].party_id.as_str()), ("DE", "ABC"));

    // Real-time authorisation, which 2.1.1 answers without the Token.
    let info = client.peer(&peer, test_cpo()).tokens().authorize("012345678", None, None).await;
    assert_eq!(info.expect("a known token").token.uid.as_str(), "012345678");
}

#[tokio::test]
async fn the_newest_version_both_sides_speak_is_selected() {
    let msp = start(Role::Emsp, &[V2_1_1, V2_3_0]).await;
    let client = client();
    let discovered = Registration::new(msp.root.join("versions"), test_token("a"))
        .discover(client.transport())
        .await
        .expect("discovered");
    assert_eq!(discovered.best_common_version().map(|v| &v.version), Some(&V2_3_0));
}

// ---------------------------------------------------------------------------------------------
// The conformance runner, told which version the token is registered in
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_conformance_runner_checks_the_version_it_is_told_to() {
    let versions = [V2_3_0, VersionNumber::V2_2_1, V2_1_1];
    let registered =
        [(V2_3_0, "test-token-c"), (VersionNumber::V2_2_1, "test-token-2.2.1"), (V2_1_1, "test-token-2.1.1")];
    for role in [Role::Cpo, Role::Emsp] {
        let server = start(role, &versions).await;
        for (version, token) in &registered {
            let run = Conformance::new(server.root.join("versions"), CredentialsToken::new(*token).unwrap());
            let report = run.clone().with_version(version.clone()).run(client().transport()).await;
            assert_eq!(report.version.as_ref(), Some(version), "{report}");
            assert!(!report.has_failures(), "{role:?} in {version}:\n{report}");
            // Each version is held to its own model. What a 2.1.1 Session and CDR lack is what the
            // canonical objects never carried: the Location's connectors and their ratings.
            let warned: Vec<&str> = report
                .checks
                .iter()
                .filter(|c| c.outcome == Outcome::Warn)
                .map(|c| c.title.as_str())
                .collect();
            let expected: &[&str] = if (role, version) == (Role::Cpo, &V2_1_1) {
                &["sessions objects conform", "cdrs objects conform"]
            } else {
                &[]
            };
            assert_eq!(warned, expected, "{role:?} in {version}:\n{report}");
            assert!(
                report.checks.iter().any(|c| c.id == "module.objects" && c.outcome == Outcome::Pass),
                "objects were read and validated:\n{report}"
            );
        }
    }
}

#[tokio::test]
async fn a_requested_version_the_peer_does_not_offer_is_a_finding() {
    let server = start(Role::Cpo, &[V2_3_0]).await;
    let report =
        Conformance::new(server.root.join("versions"), CredentialsToken::new("test-token-c").unwrap())
            .with_version(VersionNumber::V2_2_1)
            .run(client().transport())
            .await;
    assert_eq!(report.failures().map(|c| c.id).collect::<Vec<_>>(), ["versions.requested"], "{report}");
}
