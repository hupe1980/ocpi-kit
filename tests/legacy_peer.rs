//! A partner still on OCPI 2.1.1, on both sides of the socket.
//!
//! The application is written against the canonical 2.3.0 model and never learns the partner's
//! version. These tests assert on the 2.1.1 JSON that crosses the socket — flat credentials,
//! objects without an owner, `auth_id`, a CDR with a whole Location — and on the loss account
//! that comes with every crossing.

#![cfg(all(feature = "client", feature = "server", feature = "testkit", feature = "v2_1_1"))]

use std::sync::{Arc, Mutex};

use ocpi_kit::client::{ClientConfig, Conformance, OcpiClient, Outcome, Peer, Registration};
use ocpi_kit::convert::Lossy;
use ocpi_kit::convert::legacy::{ASSUMED_RATING, Parties};
use ocpi_kit::convert::wire::ObjectKind;
use ocpi_kit::server::{Created, Handled, LocationsReceiver, OcpiRouter, RequestContext};
use ocpi_kit::testkit::{MockPeer, sample, test_cpo, test_msp, test_token};
use ocpi_kit::transport::{CredentialsToken, PageQuery, Patch};
use ocpi_kit::types::{PartyRef, Url, Validate};
use ocpi_kit::v2_3_0::credentials::PartyRole;
use ocpi_kit::v2_3_0::locations::{Connector, Evse, Location};
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::{InterfaceRole, ModuleId, VersionNumber, v2_1_1};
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
        .sessions_receiver(peer.clone())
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
    // Valid 2.1.1, although a CDR does not record all that 2.1.1 requires; the account below says so.
    let read: v2_1_1::Cdr = typed(cdr);
    assert_eq!(read.id.as_str(), "CDR1");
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
    let (_, sessions) =
        legacy(reqwest::Method::GET, &cpo.root.join("2.1.1/sessions"), "test-token-2.1.1", None).await;
    let _: v2_1_1::Session = typed(&sessions["data"][0]);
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

#[tokio::test]
async fn a_refused_patch_says_whose_fault_it_is_and_carries_the_ids() {
    let msp = start(Role::Emsp, &[V2_1_1]).await;
    let session = sample::session("S-1").unwrap();
    msp.peer.sessions.put(session.clone());
    let base = msp.root.join("2.1.1/receiver");
    // Read from text: `json!` cannot write a number this long when the build is in float mode.
    let past_decimal: Value = serde_json::from_str(r#"{"kwh": 1000000000000000000000000000000}"#).unwrap();
    // What 2.1.1 does not define, or a value that is none, is the sender's to correct. A field
    // 2.1.1 does define and that cannot cross alone is not.
    for (path, patch, code, says) in [
        ("sessions/NL/TNM/S-1", json!({"end_date_time": "2024-01-15T11:00:00Z"}), 2001, "`end_datetime`"),
        ("sessions/NL/TNM/S-1", json!({"cdr_token": {}}), 2001, "no `cdr_token`"),
        ("sessions/NL/TNM/S-1", json!({"total_cost": "abc"}), 2001, "/total_cost"),
        ("sessions/NL/TNM/S-1", past_decimal, 2001, "/kwh"),
        ("locations/NL/TNM/LOC1", json!({"help_phone": "+31"}), 2001, "no `help_phone`"),
        ("locations/NL/TNM/LOC1", json!({"type": "OTHER"}), 3000, "PUT instead"),
    ] {
        let mut patch = patch;
        patch["last_updated"] = json!("2024-02-01T00:00:00Z");
        let response = reqwest::Client::new()
            .patch(base.join(path).as_str())
            .header("Authorization", "Token test-token-c")
            .header("X-Request-ID", "request-1")
            .header("X-Correlation-ID", "correlation-1")
            .json(&patch)
            .send()
            .await
            .expect("the server answers");
        let ids = ["x-request-id", "x-correlation-id"].map(|h| response.headers().get(h).cloned());
        let answer: Value = response.json().await.expect("an envelope");
        assert_eq!(answer["status_code"], code, "{patch}: {answer}");
        assert!(answer["status_message"].as_str().is_some_and(|m| m.contains(says)), "{patch}: {answer}");
        assert_eq!(ids.map(|id| id.expect("echoed")), ["request-1", "correlation-1"], "{patch}");
    }
    assert_eq!(msp.peer.sessions.get("S-1"), Some(session), "nothing was applied");
    assert!(msp.accounts.lock().expect("not poisoned").is_empty(), "no handler ran");
}

#[tokio::test]
async fn a_refusal_names_the_same_value_whichever_version_it_came_in() {
    let token = |uid: Value| {
        json!({"uid": uid, "type": "RFID", "auth_id": "A1", "contract_id": "A1", "issuer": "TNM",
               "country_code": "NL", "party_id": "TNM", "valid": true, "whitelist": "ALLOWED",
               "energy_contract": {"supplier_name": 7}, "last_updated": "2024-01-15T10:00:00Z"})
    };
    for (versions, path, pointer) in [
        ([V2_3_0], "2.3.0/receiver/tokens/NL/TNM/T1", "/energy_contract/supplier_name"),
        ([VersionNumber::V2_2_1], "2.2.1/receiver/tokens/NL/TNM/T1", "/energy_contract/supplier_name"),
    ] {
        let cpo = start(Role::Cpo, &versions).await;
        let url = cpo.root.join(path);
        // From 2.2 on the token travels Base64-encoded.
        let header = "dGVzdC10b2tlbi1j";
        let (_, answer) = legacy(reqwest::Method::PUT, &url, header, Some(&token(json!("T1")))).await;
        assert_eq!(answer["status_code"], 2001, "{path}: {answer}");
        let message = answer["status_message"].as_str().expect("a message");
        assert!(message.contains(&format!("cannot decode {pointer}: ")), "{path}: {message}");
    }
    let cpo = start(Role::Cpo, &[V2_1_1]).await;
    let url = cpo.root.join("2.1.1/receiver/tokens/NL/TNM/T1");
    let mut token = token(json!(7));
    token.as_object_mut().expect("an object").remove("energy_contract");
    let (_, answer) = legacy(reqwest::Method::PUT, &url, "test-token-c", Some(&token)).await;
    let message = answer["status_message"].as_str().expect("a message");
    assert!(message.contains("cannot decode /uid: not a valid OCPI 2.1.1 Token"), "{message}");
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

/// The other side of the handshake: the partner POSTed its credentials here, and this party reads
/// the partner's versions with the token in them.
#[tokio::test]
async fn a_party_that_is_registered_with_gets_a_peer_that_works() {
    let msp = start(Role::Emsp, &[V2_1_1]).await;
    let client = client();
    let ours = sample::credentials("cpo-token", "https://cpo.example.com/ocpi/versions").unwrap();
    let theirs = msp.peer.credentials();
    let selected = Registration::new(msp.root.join("versions"), test_token("a"))
        .discover(client.transport())
        .await
        .expect("the unencoded token is tried")
        .select_best(client.transport())
        .await
        .expect("2.1.1");
    assert!(selected.quirks().send_unencoded_token);

    // Not the token the versions were read with: the one in the credentials.
    let peer = selected.into_peer(&theirs, &ours).expect("one CPO, one eMSP");
    assert!(peer.quirks().send_unencoded_token);
    assert_eq!((peer.version(), peer.default_party()), (&V2_1_1, Some(&test_msp())));
    assert_eq!(peer.acting_as(), Some(&PartyRole::new(test_cpo(), Role::Cpo)));
    let info = client.peer(&peer, test_cpo()).tokens().authorize("012345678", None, None).await;
    assert_eq!(info.expect("a call that is let in").token.uid.as_str(), "012345678");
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

/// `msp`, which serves `version` only, as the CPO of the samples knows it once registered.
fn registered_at(msp: &Running, version: &VersionNumber) -> Peer {
    let base = msp.root.join(version.as_str());
    Peer::builder(version.clone(), CredentialsToken::new("test-token-c").unwrap())
        .endpoint(ModuleId::Sessions, InterfaceRole::Receiver, base.join("receiver/sessions"))
        .endpoint(ModuleId::Cdrs, InterfaceRole::Receiver, base.join("receiver/cdrs"))
        .role(test_msp(), Role::Emsp)
        .acting_as(test_cpo(), Role::Cpo)
        .build()
}

#[tokio::test]
async fn a_session_push_reaches_a_2_1_1_partner_with_and_without_its_location() {
    let msp = start(Role::Emsp, &[V2_1_1]).await;
    let (client, peer) = (client(), registered_at(&msp, &V2_1_1));
    let sessions = client.peer(&peer, test_cpo()).sessions_receiver();
    let location = sample::location("LOC1").unwrap();
    for (id, at) in [("S-1", None), ("S-2", Some(&location))] {
        let session = sample::session(id).unwrap();
        match at {
            None => sessions.put_session(&test_cpo(), &session).await,
            Some(at) => sessions.put_session_at(&test_cpo(), &session, at).await,
        }
        .expect("a 2.1.1 partner accepts the Session");
        let stored = msp.peer.sessions.get(id).expect("the partner stored it");
        assert_eq!(
            (stored.location_id, stored.evse_uid, stored.connector_id),
            (session.location_id, session.evse_uid, session.connector_id)
        );
    }
}

#[tokio::test]
async fn a_location_the_object_does_not_name_is_refused_before_anything_is_sent() {
    for version in [V2_1_1, V2_3_0] {
        let msp = start(Role::Emsp, std::slice::from_ref(&version)).await;
        let (client, peer) = (client(), registered_at(&msp, &version));
        let elsewhere = sample::location("LOC2").unwrap();
        let ours = client.peer(&peer, test_cpo());
        let session = sample::session("S-1").unwrap();
        let error = ours.sessions_receiver().put_session_at(&test_cpo(), &session, &elsewhere).await;
        let error = error.expect_err("LOC2 is not where the session was");
        assert!(error.to_string().contains("/location_id") && !error.was_answered(), "{error}");
        let error = ours.cdrs().post_at(&sample::cdr("C-1").unwrap(), &elsewhere).await;
        let error = error.expect_err("LOC2 is not where the session was");
        assert!(error.to_string().contains("/cdr_location/id") && !error.was_answered(), "{error}");
        assert!(msp.peer.sessions.get("S-1").is_none() && msp.peer.cdrs.get("C-1").is_none());
    }
}

/// The bodies as they leave the client, recorded by a server that says yes to everything.
#[tokio::test]
async fn only_a_2_1_1_partner_is_sent_the_location() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

    let server = MockServer::start().await;
    let yes = json!({"status_code": 1000, "timestamp": "2024-01-15T10:00:00Z"});
    Mock::given(any()).respond_with(ResponseTemplate::new(200).set_body_json(yes)).mount(&server).await;
    let root = Url::new(server.uri()).unwrap();
    let client = client();
    let (session, cdr) = (sample::session("S-1").unwrap(), sample::cdr("C-1").unwrap());
    let location = sample::location("LOC1").unwrap();
    for version in [V2_1_1, VersionNumber::V2_2_1, V2_3_0] {
        let peer = Peer::builder(version.clone(), CredentialsToken::new("t").unwrap())
            .endpoint(ModuleId::Sessions, InterfaceRole::Receiver, root.join("sessions"))
            .endpoint(ModuleId::Cdrs, InterfaceRole::Receiver, root.join("cdrs"))
            .role(test_msp(), Role::Emsp)
            .acting_as(test_cpo(), Role::Cpo)
            .build();
        let ours = client.peer(&peer, test_cpo());
        ours.sessions_receiver().put_session(&test_cpo(), &session).await.unwrap();
        ours.sessions_receiver().put_session_at(&test_cpo(), &session, &location).await.unwrap();
        ours.cdrs().post(&cdr).await.unwrap();
        ours.cdrs().post_at(&cdr, &location).await.unwrap();
        let sent = server.received_requests().await.expect("recording");
        let sent: Vec<Value> = sent.iter().map(|r| serde_json::from_slice(&r.body).unwrap()).collect();
        let [plain, placed, plain_cdr, placed_cdr] = &sent[sent.len() - 4..] else { unreachable!() };
        if version == V2_1_1 {
            assert_eq!(plain["location"]["address"], "");
            assert_eq!(placed["location"]["address"], location.address.as_str());
            let used = &placed["location"]["evses"];
            assert_eq!(used.as_array().map(Vec::len), Some(1));
            assert_eq!(used[0]["connectors"].as_array().map(Vec::len), Some(1));
            let volts = |cdr: &Value| cdr["location"]["evses"][0]["connectors"][0]["voltage"].clone();
            assert_eq!(volts(plain_cdr), ASSUMED_RATING);
            assert_eq!(volts(placed_cdr), used[0]["connectors"][0]["voltage"]);
            assert_ne!(volts(placed_cdr), ASSUMED_RATING);
        } else {
            assert_eq!((plain, plain_cdr), (placed, placed_cdr), "OCPI {version}");
        }
    }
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
            // Each version is held to its own model.
            let warned: Vec<&str> = report
                .checks
                .iter()
                .filter(|c| c.outcome == Outcome::Warn)
                .map(|c| c.title.as_str())
                .collect();
            assert!(warned.is_empty(), "{role:?} in {version}: {warned:?}\n{report}");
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
