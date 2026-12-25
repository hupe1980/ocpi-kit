//! A card uid never reaches this crate's telemetry.
//!
//! A Tokens URL ends in the uid (`tokens/{uid}/authorize`, `tokens/{country}/{party}/{uid}`), and
//! a span field or an error message is copied into log stores that were never meant to hold card
//! numbers. This records everything the crate emits at `trace` while a token is pushed and
//! authorised, and looks for the uid.

#![cfg(all(feature = "client", feature = "server", feature = "testkit"))]

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use ocpi_kit::client::{ClientConfig, OcpiClient, Peer};
use ocpi_kit::testkit::{MockPeer, sample, test_cpo, test_msp, test_token};
use ocpi_kit::transport::OcpiError;
use ocpi_kit::types::Url;
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::{InterfaceRole, ModuleId, VersionNumber};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Everything this crate emits, as `field=value` lines.
struct Recorder {
    log: Arc<Mutex<String>>,
    spans: AtomicU64,
}

struct Lines<'a>(&'a Mutex<String>);

impl Visit for Lines<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = writeln!(self.0.lock().expect("not poisoned"), "{}={value:?}", field.name());
    }
}

impl Subscriber for Recorder {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target().starts_with("ocpi_kit")
    }
    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        attributes.record(&mut Lines(&self.log));
        Id::from_u64(self.spans.fetch_add(1, Ordering::Relaxed) + 1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut Lines(&self.log));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut Lines(&self.log));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// An eMSP that speaks 2.1.1, for a CPO to push to.
#[cfg(feature = "v2_1_1")]
async fn root_of_2_1_1_msp() -> Url {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let app = MockPeer::msp(root.clone()).router(&[VersionNumber::V2_1_1]).build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    root
}

const UID: &str = "04A1B2C3D4E5F6";

#[tokio::test]
async fn a_token_push_and_an_authorisation_log_no_card_uid() {
    let log = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Recorder { log: Arc::clone(&log), spans: AtomicU64::new(0) })
        .expect("the only subscriber in this test binary");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let mock = MockPeer::cpo(root.clone()).seeded();
    let router = mock.router(&[VersionNumber::V2_3_0]);
    let details = router.version_details(&VersionNumber::V2_3_0).expect("2.3.0 is served");
    let app = router.build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = OcpiClient::with_config(ClientConfig::for_testing()).expect("can build a client");
    let peer = Peer::builder(VersionNumber::V2_3_0, test_token("c"))
        .versions_url(root.join("versions"))
        .role(test_cpo(), Role::Cpo)
        .endpoints_from(&details)
        .build();

    let mut token = sample::token(UID).expect("a valid sample");
    token.country_code = test_msp().country_code;
    token.party_id = test_msp().party_id;
    let me = client.peer(&peer, test_msp());
    me.tokens_receiver().put_token(&test_msp(), &token).await.expect("the push is accepted");
    me.tokens_receiver().token(&test_msp(), UID, None).await.expect("the pushed token is read back");
    me.tokens().authorize(UID, None, None).await.expect("the pushed token is known");

    // The errors a caller logs are part of it: a route that is not there, and a host that is not.
    let nowhere = |base: Url| {
        Peer::builder(VersionNumber::V2_3_0, test_token("c"))
            .role(test_cpo(), Role::Cpo)
            .endpoint(ModuleId::Tokens, InterfaceRole::Sender, base.join("tokens"))
            .build()
    };
    let unrouted = nowhere(root.join("nowhere"));
    let not_found = client.peer(&unrouted, test_msp()).tokens().authorize(UID, None, None).await.unwrap_err();
    assert!(matches!(not_found, OcpiError::NotFound(_)), "{not_found}");
    let closed = nowhere(Url::new("http://127.0.0.1:1").expect("valid URL"));
    let unreachable = client.peer(&closed, test_msp()).tokens().authorize(UID, None, None).await.unwrap_err();

    // A 405, and a URL the policy refuses (the default one takes no plain HTTP).
    let read_only = Router::new().fallback(|| async { axum::http::StatusCode::METHOD_NOT_ALLOWED });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let read_only_port = listener.local_addr().expect("has an address").port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, read_only).await;
    });
    let peer_405 = nowhere(Url::new(format!("http://127.0.0.1:{read_only_port}")).expect("valid URL"));
    let not_allowed =
        client.peer(&peer_405, test_msp()).tokens().authorize(UID, None, None).await.unwrap_err();
    assert!(matches!(not_allowed, OcpiError::MethodNotAllowed(_)), "{not_allowed}");
    let strict = OcpiClient::with_config(ClientConfig::default()).expect("can build a client");
    let refused = strict.peer(&unrouted, test_msp()).tokens().authorize(UID, None, None).await.unwrap_err();
    assert!(matches!(refused, OcpiError::UrlRefused { .. }), "{refused}");

    // A 2.1.1 partner's push: what the translation assumed is logged, the uid is not.
    #[cfg(feature = "v2_1_1")]
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
        let port = listener.local_addr().expect("has an address").port();
        let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
        let app = MockPeer::cpo(root.clone()).router(&[VersionNumber::V2_1_1]).build();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let peer = Peer::builder(VersionNumber::V2_1_1, test_token("c"))
            .role(test_cpo(), Role::Cpo)
            .acting_as(test_msp(), Role::Emsp)
            .endpoint(ModuleId::Tokens, InterfaceRole::Receiver, root.join("2.1.1/receiver/tokens"))
            .build();
        // The same uid again, now translated on both sides.
        client
            .peer(&peer, test_msp())
            .tokens_receiver()
            .put_token(&test_msp(), &token)
            .await
            .expect("the push is accepted");
        let mut location = serde_json::to_value(sample::v2_1_1::location("LOC9").unwrap()).unwrap();
        location.as_object_mut().expect("an object").remove("time_zone");
        let msp_root = root_of_2_1_1_msp().await;
        let response = reqwest::Client::new()
            .put(msp_root.join("2.1.1/receiver/locations/NL/TNM/LOC9").as_str())
            .header("Authorization", "Token test-token-c")
            .json(&location)
            .send()
            .await
            .expect("the server answers");
        assert_eq!(response.status().as_u16(), 201);
        assert!(
            log.lock().expect("not poisoned").contains("/time_zone: assumed UTC"),
            "the account is logged"
        );
    }

    let log = log.lock().expect("not poisoned").clone();
    for (what, text) in [
        ("the telemetry", log.as_str()),
        ("the 404", &format!("{not_found} {not_found:?}")),
        ("the 405", &format!("{not_allowed} {not_allowed:?}")),
        ("the refused URL", &format!("{refused} {refused:?}")),
        ("the transport error", &format!("{unreachable} {unreachable:?}")),
    ] {
        assert!(!text.contains(UID), "{what} carries the card uid:\n{text}");
    }
    // What a request is found by is still there.
    assert!(log.contains("ocpi.request_id="), "{log}");
    assert!(log.contains(&format!("url.full=\"http://127.0.0.1:{port}/2.3.0/tokens/…\"")), "{log}");
    assert!(log.contains(&format!("url.full=\"http://127.0.0.1:{port}/2.3.0/receiver/tokens/…\"")), "{log}");
}
