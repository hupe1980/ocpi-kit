//! The reference peer, driven by this crate's own client and conformance runner.
//!
//! [`MockPeer`](ocpi_kit::testkit::MockPeer) is what `ocpi serve-mock` runs and what an
//! integrator points a half-written client at. That only means anything if it is *conformant*, so
//! this file holds it to the same standard the crate holds a partner to: the conformance runner
//! must find nothing, and every typed client call must round-trip against it.
//!
//! It is also the widest end-to-end path in the suite. `tests/end_to_end.rs` mounts two modules
//! by hand; this mounts all six object modules on both interfaces at once, which is the
//! arrangement where the Sender and Receiver URL shapes actually collide.

#![cfg(all(feature = "client", feature = "server", feature = "testkit"))]

use ocpi_kit::VersionNumber;
use ocpi_kit::client::{ClientConfig, Conformance, OcpiClient, Outcome, Peer};
use ocpi_kit::server::OcpiRouter;
use ocpi_kit::testkit::{MockPeer, sample, test_cpo, test_msp, test_token};
use ocpi_kit::transport::{PageQuery, Patch};
use ocpi_kit::types::{DateTime, Url};
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::v2_3_0::versions::VersionDetails;

struct Running {
    root: Url,
    base: Url,
    details: VersionDetails,
    peer: MockPeer,
    _handle: tokio::task::JoinHandle<()>,
}

/// Starts a seeded mock CPO with `extra` further Locations, so pagination has something to do.
async fn start(version: VersionNumber, extra: usize) -> Running {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let base = root.join(version.as_str());

    let peer = MockPeer::cpo(root.clone()).seeded();
    for i in 0..extra {
        let mut location = sample::location(&format!("LOC{}", i + 2)).expect("valid sample");
        location.last_updated =
            DateTime::from_unix_timestamp(1_705_312_800 + i64::try_from(i).expect("small") * 60)
                .expect("in range");
        peer.locations.put(location);
    }
    let router = peer.router(std::slice::from_ref(&version));
    let details = router.version_details(&version).expect("the version is served");
    let app = router.build();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Running { root, base, details, peer, _handle: handle }
}

fn client() -> OcpiClient {
    OcpiClient::with_config(ClientConfig::for_testing()).expect("can build a client")
}

/// A client peer pointed at the mock, with the endpoints its version details advertise.
fn peer_at(server: &Running, version: VersionNumber) -> Peer {
    Peer::builder(version, test_token("c"))
        .versions_url(server.root.join("versions"))
        .role(test_cpo(), Role::Cpo)
        .endpoints_from(&server.details)
        .build()
}

/// A CDR pushed to the Receiver interface is answered with a `Location` a partner can `GET` —
/// built from the endpoint the request arrived at, receiver prefix included.
#[tokio::test]
async fn the_location_of_a_pushed_cdr_answers_a_get() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let mut cdr = sample::cdr("PUSHED1").expect("valid sample");
    cdr.country_code = test_msp().country_code;
    cdr.party_id = test_msp().party_id;
    let location = client()
        .peer(&peer, test_msp())
        .cdrs()
        .post(&cdr)
        .await
        .expect("the CDR is accepted")
        .expect("the eMSP returns the URL of the created CDR");
    assert!(location.as_str().contains("/receiver/cdrs/"), "{location}");
    let answer = raw(reqwest::Method::GET, &location, &serde_json::Value::Null).await;
    assert_eq!(answer["status_code"], 1000, "{answer}");
    assert_eq!(answer["data"]["id"], "PUSHED1");
}

#[tokio::test]
async fn the_reference_peer_passes_this_crates_own_conformance_run() {
    // Two Locations at least, so `module.offset` has something to distinguish and does not skip.
    let server = start(VersionNumber::V2_3_0, 4).await;
    let report =
        Conformance::new(server.root.join("versions"), test_token("c")).run(client().transport()).await;

    assert!(!report.has_failures(), "the peer a partner integrates against must be clean:\n{report}");
    for id in ["module.offset", "module.date_from", "module.link", "module.objects"] {
        let check = report
            .checks
            .iter()
            .find(|c| c.id == id && c.outcome != Outcome::Skipped)
            .unwrap_or_else(|| panic!("{id} never ran against any module:\n{report}"));
        assert_eq!(check.outcome, Outcome::Pass, "{id}: {}", check.detail);
    }
    // The records the peer issued are pulled and validated like any other object.
    assert!(
        report.checks.iter().any(|c| c.id == "module.objects"
            && c.title.starts_with("invoicereconciliation")
            && c.outcome == Outcome::Pass),
        "Invoice Reconciliation was not pulled:\n{report}"
    );
}

#[tokio::test]
async fn every_seeded_module_answers_its_typed_client() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let me = test_msp();

    let location = c.peer(&peer, me.clone()).locations().location("LOC1").await.expect("seeded");
    assert_eq!(location.id.as_str(), "LOC1");
    let evse = c.peer(&peer, me.clone()).locations().evse("LOC1", "3256").await.expect("seeded");
    assert_eq!(evse.uid.as_str(), "3256");
    c.peer(&peer, me.clone()).locations().connector("LOC1", "3256", "1").await.expect("seeded");

    let sessions =
        c.peer(&peer, me.clone()).sessions().list(PageQuery::new()).expect("mounted").collect_all();
    assert_eq!(sessions.await.expect("a page").len(), 1);
    let cdrs = c.peer(&peer, me.clone()).cdrs().list(PageQuery::new()).expect("mounted").collect_all();
    assert_eq!(cdrs.await.expect("a page").len(), 1);
    let tariffs = c.peer(&peer, me.clone()).tariffs().list(PageQuery::new()).expect("mounted").collect_all();
    assert_eq!(tariffs.await.expect("a page").len(), 1);

    // The real-time authorization, both answers the specification names.
    let allowed =
        c.peer(&peer, me.clone()).tokens().authorize("012345678", None, None).await.expect("a known token");
    assert_eq!(allowed.allowed, ocpi_kit::v2_3_0::tokens::AllowedType::Allowed);
    let unknown = c.peer(&peer, me).tokens().authorize("not-a-token", None, None).await.expect_err("2004");
    assert_eq!(unknown.status_code(), ocpi_kit::transport::StatusCode::UNKNOWN_TOKEN);
}

#[tokio::test]
async fn a_partner_can_push_and_the_peer_keeps_it() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let me = test_msp();

    let mut token = sample::token("push-1").expect("valid sample");
    token.country_code = me.country_code.clone();
    token.party_id = me.party_id.clone();
    c.peer(&peer, me.clone())
        .tokens_receiver()
        .put_token(&me, &token)
        .await
        .expect("a partner may write under its own party");
    assert_eq!(server.peer.tokens.len(), 2, "the seeded one and the pushed one");

    // And the PATCH rule end to end: a patch carrying `last_updated` is applied to the stored
    // object, and one without it never reaches the handler.
    let patch: Patch<ocpi_kit::v2_3_0::tokens::Token> = Patch::from_value(serde_json::json!({
        "valid": false,
        "last_updated": "2024-06-01T00:00:00Z",
    }));
    c.peer(&peer, me.clone())
        .tokens_receiver()
        .patch(&me, "push-1", None, &patch)
        .await
        .expect("a well-formed patch");
    assert!(!server.peer.tokens.get("push-1").expect("still there").valid);

    let bad: Patch<ocpi_kit::v2_3_0::tokens::Token> = Patch::from_value(serde_json::json!({ "valid": true }));
    c.peer(&peer, me)
        .tokens_receiver()
        .patch(&test_msp(), "push-1", None, &bad)
        .await
        .expect_err("a PATCH without last_updated is a 2001");
    assert!(!server.peer.tokens.get("push-1").expect("unchanged").valid);
}

#[tokio::test]
async fn writing_under_a_party_that_is_not_yours_is_refused() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);

    // The mock's token store says this partner speaks for DE/ABC. Writing under NL/TNM is
    // "blocking client access to objects that do not belong to them", which is a 404.
    let token = sample::token("push-2").expect("valid sample");
    c.peer(&peer, test_msp())
        .tokens_receiver()
        .put_token(&test_cpo(), &token)
        .await
        .expect_err("not this partner's party");
    assert_eq!(server.peer.tokens.len(), 1, "nothing was stored");
}

#[tokio::test]
async fn the_reference_peer_serves_2_2_1_from_the_same_handlers() {
    // The mock is written once, against the canonical model. A partner still on 2.2.1 gets 2.2.1.
    let server = start(VersionNumber::V2_2_1, 4).await;
    let report =
        Conformance::new(server.root.join("versions"), test_token("c")).run(client().transport()).await;
    assert!(!report.has_failures(), "a 2.2.1 mock must be as clean as a 2.3.0 one:\n{report}");
    assert_eq!(report.version.as_ref(), Some(&VersionNumber::V2_2_1));
    // Invoice Reconciliation is mounted, and is not a module of 2.2.1: advertising it would warn.
    assert_eq!(report.count(Outcome::Warn), 0, "{report}");

    // And the bytes really are 2.2.1: a 2.2.1 Tariff has no `tax_included`.
    let body: serde_json::Value = reqwest::Client::new()
        .get(server.base.join("tariffs").as_str())
        .header("Authorization", test_token("c").to_header_value())
        .send()
        .await
        .expect("the mock answers")
        .json()
        .await
        .expect("an envelope");
    assert!(body["data"][0].get("tax_included").is_none(), "{body}");
}

// ---------------------------------------------------------------------------------------------
// Writes a partner makes, and the ones the router must refuse before a handler sees them
// ---------------------------------------------------------------------------------------------

/// A raw request with the partner's token, for the shapes the typed client will not produce.
async fn raw(method: reqwest::Method, url: &Url, body: &serde_json::Value) -> serde_json::Value {
    reqwest::Client::new()
        .request(method, url.as_str())
        .header("Authorization", test_token("c").to_header_value())
        .json(body)
        .send()
        .await
        .expect("the mock answers")
        .json()
        .await
        .expect("an envelope")
}

/// The JSON pointer a `2001` refusal names: `cannot decode /id: …` gives `/id`.
fn pointer_of(answer: &serde_json::Value) -> String {
    let message = answer["status_message"].as_str().unwrap_or_default();
    message.strip_prefix("cannot decode ").unwrap_or(message).split(':').next().unwrap_or_default().to_owned()
}

/// A sample object re-owned by the partner the mock's token speaks for.
fn owned_by_partner(mut value: serde_json::Value) -> serde_json::Value {
    value["country_code"] = "DE".into();
    value["party_id"] = "ABC".into();
    value
}

#[tokio::test]
async fn a_tariff_pushed_by_a_partner_can_be_deleted_by_its_client() {
    // The DELETE used to be mounted at a path this crate's own client never calls.
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let me = test_msp();

    let mut tariff = sample::tariff("T-PUSH", "0.30").expect("valid sample");
    tariff.country_code = me.country_code.clone();
    tariff.party_id = me.party_id.clone();
    let tariffs = c.peer(&peer, me.clone()).tariffs_receiver();
    tariffs.put_tariff(&me, &tariff).await.expect("a partner may write under its own party");
    assert_eq!(server.peer.tariffs.len(), 2);

    tariffs.delete_tariff(&me, "T-PUSH").await.expect("the DELETE reaches the handler");
    assert_eq!(server.peer.tariffs.len(), 1, "only the seeded tariff is left");
    tariffs.delete_tariff(&me, "T-PUSH").await.expect_err("a second DELETE finds nothing");
}

#[tokio::test]
async fn a_put_whose_body_names_another_object_than_its_path_is_a_2001() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let receiver = server.base.join("receiver");
    let tariff =
        owned_by_partner(serde_json::to_value(sample::tariff("T9", "0.30").expect("valid")).expect("json"));

    // A Tariff whose body id differs from the path id.
    let mut other = tariff.clone();
    other["id"] = "T8".into();
    let answer = raw(reqwest::Method::PUT, &receiver.join("tariffs/DE/ABC/T9"), &other).await;
    assert_eq!(answer["status_code"], 2001, "{answer}");
    assert_eq!(pointer_of(&answer), "/id", "the refusal names the field: {answer}");

    // A Token whose body owner differs from the path owner, though the path owner is ours.
    let token = serde_json::to_value(sample::token("TOK9").expect("valid")).expect("json");
    let answer = raw(reqwest::Method::PUT, &receiver.join("tokens/DE/ABC/TOK9"), &token).await;
    assert_eq!(answer["status_code"], 2001, "a body owned by NL/TNM under a DE/ABC path: {answer}");
    // The sample Token is DE/TNM, so the owner differs in `party_id`.
    assert_eq!(pointer_of(&answer), "/party_id", "the refusal names the field: {answer}");
    assert!(server.peer.tariffs.get("T8").is_none() && server.peer.tokens.get("TOK9").is_none());

    // Identifiers are case-insensitive, so a difference in case alone is the same object.
    let answer = raw(reqwest::Method::PUT, &receiver.join("tariffs/de/abc/t9"), &tariff).await;
    assert_eq!(answer["status_code"], 1000, "{answer}");
    assert!(server.peer.tariffs.get("T9").is_some());
}

#[tokio::test]
async fn evse_and_connector_updates_reach_the_handler() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let me = test_msp();
    let locations = c.peer(&peer, me.clone()).locations_receiver();

    let connector = sample::connector("2").expect("valid sample");
    locations.put_connector(&me, "LOC1", "3256", &connector).await.expect("a connector PUT is routed");
    let stored = server.peer.locations.get("LOC1").expect("seeded");
    assert!(stored.evse("3256").and_then(|e| e.connector("2")).is_some());

    // The everyday message of the Locations module: an EVSE changes status.
    let status: Patch<ocpi_kit::v2_3_0::locations::Evse> = Patch::from_value(serde_json::json!({
        "status": "CHARGING",
        "last_updated": "2024-06-01T00:00:00Z",
    }));
    locations.patch(&me, "LOC1", Some("3256"), None, &status).await.expect("an EVSE PATCH is routed");
    let stored = server.peer.locations.get("LOC1").expect("seeded");
    assert_eq!(
        stored.evse("3256").map(|e| e.status.clone()),
        Some(ocpi_kit::v2_3_0::locations::Status::Charging)
    );

    let power: Patch<ocpi_kit::v2_3_0::locations::Connector> = Patch::from_value(serde_json::json!({
        "max_electric_power": 11000,
        "last_updated": "2024-06-01T00:00:00Z",
    }));
    locations.patch(&me, "LOC1", Some("3256"), Some("2"), &power).await.expect("a connector PATCH is routed");
    let stored = server.peer.locations.get("LOC1").expect("seeded");
    assert_eq!(
        stored.evse("3256").and_then(|e| e.connector("2")).and_then(|c| c.max_electric_power),
        Some(11000)
    );
}

#[tokio::test]
async fn invoice_reconciliation_round_trips_all_five_operations() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let me = test_msp();
    let records = c.peer(&peer, me.clone()).invoice_reconciliation_receiver();

    let mut record =
        sample::invoice_reconciliation_record("IR-P1", "INV-77", &["CDR1", "CDR2"]).expect("valid");
    record.country_code = me.country_code.clone();
    record.party_id = me.party_id.clone();

    records.post_record(&record).await.expect("POST creates");
    let fetched = records.record(&me, "IR-P1").await.expect("GET finds it");
    assert_eq!(fetched.cdrs.len(), 2);

    record.cdrs.push("CDR3".parse().expect("valid id"));
    records.put_record(&record).await.expect("PUT corrects it");
    assert_eq!(records.record(&me, "ir-p1").await.expect("still there").cdrs.len(), 3);

    // The Sender lists what the peer issued, never what another partner pushed to it.
    let listed = c
        .peer(&peer, me.clone())
        .invoice_reconciliation()
        .list(PageQuery::new())
        .expect("mounted")
        .collect_all()
        .await
        .expect("a page");
    let ids: Vec<&str> = listed.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["IR1"], "only the peer's own seeded record");

    records.delete_record(&me, "IR-P1").await.expect("DELETE reaches the handler");
    records.record(&me, "IR-P1").await.expect_err("gone");
}

#[tokio::test]
async fn a_record_posted_under_another_party_is_refused() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);

    // The POST URL names no owner, so the router must take it from the record itself.
    let record = sample::invoice_reconciliation_record("IR-X", "INV-1", &["CDR1"]).expect("valid");
    c.peer(&peer, test_msp())
        .invoice_reconciliation_receiver()
        .post_record(&record)
        .await
        .expect_err("NL/TNM is not this partner's party");
    assert_eq!(server.peer.invoice_reconciliation.len(), 1, "only the seeded record");
}

#[tokio::test]
async fn a_month_of_records_is_listed_across_pages() {
    let server = start(VersionNumber::V2_3_0, 0).await;
    for i in 0..119 {
        let mut record =
            sample::invoice_reconciliation_record(&format!("IR{}", i + 2), "INV", &["CDR1"]).expect("valid");
        record.last_updated =
            DateTime::from_unix_timestamp(1_705_312_800 + i64::from(i) * 60).expect("in range");
        server.peer.invoice_reconciliation.put(record);
    }
    let c = client();
    let peer = peer_at(&server, VersionNumber::V2_3_0);
    let all = c
        .peer(&peer, test_msp())
        .invoice_reconciliation()
        .list(PageQuery::new().with_limit(50))
        .expect("mounted")
        .collect_all()
        .await
        .expect("every page");
    assert_eq!(all.len(), 120, "three pages of at most 50");
}

#[tokio::test]
async fn a_record_under_a_party_the_partner_does_not_hold_never_reaches_the_handler() {
    // The partner speaks for DE/ABC; the seeded record IR1 is owned by NL/TNM, the mock itself.
    let server = start(VersionNumber::V2_3_0, 0).await;
    let base = server.base.join("receiver").join("invoicereconciliation");
    let foreign = base.join("NL/TNM/IR1");
    let record = serde_json::to_value(
        sample::invoice_reconciliation_record("IR1", "FORGED", &["CDR9"]).expect("valid"),
    )
    .expect("json");

    let put = raw(reqwest::Method::PUT, &foreign, &record).await;
    assert_ne!(put["status_code"], 1000, "a PUT under NL/TNM: {put}");
    let get = raw(reqwest::Method::GET, &foreign, &serde_json::Value::Null).await;
    assert_ne!(get["status_code"], 1000, "a GET under NL/TNM: {get}");
    let delete = raw(reqwest::Method::DELETE, &foreign, &serde_json::Value::Null).await;
    assert_ne!(delete["status_code"], 1000, "a DELETE under NL/TNM: {delete}");

    let kept = server.peer.invoice_reconciliation.all();
    assert_eq!(kept.len(), 1, "nothing was added or removed");
    assert_eq!(kept[0].invoice_id.as_str(), "INV-2024-001", "the seeded record is untouched");
}

#[tokio::test]
async fn each_requester_reaches_the_invoice_reconciliation_sender_as_itself() {
    use std::sync::{Arc, Mutex};

    use ocpi_kit::server::{Handled, InMemoryTokenStore, InvoiceReconciliationSender, RequestContext};
    use ocpi_kit::testkit::{InMemoryInvoiceReconciliation, registered_peer};
    use ocpi_kit::transport::Page;
    use ocpi_kit::types::PartyRef;
    use ocpi_kit::v2_3_0::credentials::PartyRole;
    use ocpi_kit::v2_3_0::invoice_reconciliation::InvoiceReconciliationRecord;

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Vec<String>>>);
    impl InvoiceReconciliationSender for Seen {
        async fn list(
            &self,
            query: PageQuery,
            context: RequestContext,
        ) -> Handled<Page<InvoiceReconciliationRecord>> {
            self.0.lock().expect("lock").push(context.peer.peer_id.clone());
            let base = Url::new("http://127.0.0.1/invoicereconciliation").expect("valid");
            Ok(InMemoryInvoiceReconciliation::new().page(&query, &base))
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let root =
        Url::new(format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port())).expect("valid");
    let base = root.join("2.3.0");
    let tokens = Arc::new(InMemoryTokenStore::new());
    let other = PartyRef::new("DE", "XYZ").expect("valid party");
    tokens.insert(test_token("c"), registered_peer("emsp-a", vec![PartyRole::new(test_msp(), Role::Emsp)]));
    tokens.insert(test_token("x"), registered_peer("emsp-b", vec![PartyRole::new(other, Role::Emsp)]));
    let seen = Seen::default();
    let app = OcpiRouter::new(root, tokens).invoice_reconciliation_sender(seen.clone()).build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    for token in [test_token("c"), test_token("x")] {
        let answer: serde_json::Value = reqwest::Client::new()
            .get(base.join("invoicereconciliation").as_str())
            .header("Authorization", token.to_header_value())
            .send()
            .await
            .expect("the router answers")
            .json()
            .await
            .expect("an envelope");
        assert_eq!(answer["status_code"], 1000, "{answer}");
    }
    assert_eq!(*seen.0.lock().expect("lock"), ["emsp-a", "emsp-b"], "each request carries its own peer");
}

/// A Session's running cost is what a CPO patches most, and the one field of it the versions
/// write differently: `{excl_vat}` in 2.2.1, `{before_taxes}` in 2.3.0. It translates on its own,
/// so the patch crosses instead of being refused.
#[tokio::test]
async fn a_2_2_1_session_patch_of_the_cost_crosses_field_by_field() {
    let server = start(VersionNumber::V2_2_1, 0).await;
    let session = owned_by_partner(serde_json::to_value(sample::v2_2_1::session("S9").unwrap()).unwrap());
    let url = server.base.join("receiver/sessions/DE/ABC/S9");
    let put = raw(reqwest::Method::PUT, &url, &session).await;
    assert_eq!(put["status_code"], 1000, "{put}");

    let patch = serde_json::json!({
        "kwh": 14.5,
        "total_cost": {"excl_vat": 4.25, "incl_vat": 5.06},
        "last_updated": "2024-03-01T10:00:00Z",
    });
    let answer = raw(reqwest::Method::PATCH, &url, &patch).await;
    assert_eq!(answer["status_code"], 1000, "{answer}");
    let stored = serde_json::to_value(server.peer.sessions.get("S9").expect("stored")).unwrap();
    assert_eq!(stored["total_cost"]["before_taxes"].to_string(), "4.25", "{stored}");
    assert!(stored["total_cost"].get("excl_vat").is_none(), "{stored}");
}
