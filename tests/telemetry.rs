//! What one request leaves in the logs, and that a hub hop can be put together from them.

#![cfg(all(feature = "hub", feature = "testkit"))]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use http::Method;
use ocpi_kit::client::{ClientConfig, OcpiClient, Peer};
use ocpi_kit::hub::{ConnectedPlatform, Forwardable, Forwarder, RoutingTable};
use ocpi_kit::server::{Handled, HubClientInfoSender, InMemoryTokenStore, OcpiRouter, RequestContext};
use ocpi_kit::testkit::{MockPeer, registered_peer, test_cpo, test_msp, test_token};
use ocpi_kit::transport::{Page, PageQuery, RequestIds, RoutingHeaders};
use ocpi_kit::types::{PartyRef, Url};
use ocpi_kit::v2_3_0::credentials::PartyRole;
use ocpi_kit::v2_3_0::hub_client_info::{ClientInfo, ConnectionStatus};
use ocpi_kit::v2_3_0::types::Role;
use ocpi_kit::{InterfaceRole, ModuleId, VersionNumber};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// One span: its name, its parent's index, and its fields.
#[derive(Clone, Debug, Default)]
struct Span {
    name: &'static str,
    parent: Option<usize>,
    fields: HashMap<&'static str, String>,
}

impl Span {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }
}

impl Visit for Span {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.fields.insert(field.name(), format!("{value:?}").trim_matches('"').to_owned());
    }
}

/// The spans of one test, on its one thread.
#[derive(Clone, Default)]
struct Recorder {
    spans: Arc<Mutex<Vec<Span>>>,
    entered: Arc<Mutex<Vec<usize>>>,
}

impl Recorder {
    fn spans(&self) -> Vec<Span> {
        self.spans.lock().expect("not poisoned").clone()
    }
    /// The only server span.
    fn served(&self) -> Span {
        let served: Vec<_> =
            self.spans().into_iter().filter(|s| s.field("otel.kind") == Some("server")).collect();
        assert_eq!(served.len(), 1, "{served:#?}");
        served[0].clone()
    }
}

fn index(id: &Id) -> usize {
    usize::try_from(id.into_u64()).expect("a small id") - 1
}

impl Subscriber for Recorder {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_span() && metadata.target().starts_with("ocpi_kit")
    }
    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let parent = self.entered.lock().expect("not poisoned").last().copied();
        let mut span = Span { name: attributes.metadata().name(), parent, ..Span::default() };
        attributes.record(&mut span);
        let mut spans = self.spans.lock().expect("not poisoned");
        spans.push(span);
        Id::from_u64(spans.len() as u64)
    }
    fn record(&self, id: &Id, values: &Record<'_>) {
        values.record(&mut self.spans.lock().expect("not poisoned")[index(id)]);
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &Id) {
        self.entered.lock().expect("not poisoned").push(index(id));
    }
    fn exit(&self, _: &Id) {
        self.entered.lock().expect("not poisoned").pop();
    }
}

/// A CPO serving 2.3.0, with samples in its store.
async fn cpo() -> Url {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let app = MockPeer::cpo(root.clone()).seeded().router(&[VersionNumber::V2_3_0]).build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    root
}

async fn get(url: &Url, token: &str, headers: &[(&str, &str)]) -> reqwest::Response {
    let mut request = reqwest::Client::new().get(url.as_str()).header("Authorization", token);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request.send().await.expect("the server answers")
}

/// `test-token-c`, Base64-encoded as 2.2.1 and later send it.
const TOKEN: &str = "Token dGVzdC10b2tlbi1j";

#[tokio::test]
async fn a_served_request_is_one_span_with_its_parties_and_its_outcome() {
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let root = cpo().await;

    let headers = [
        ("X-Request-ID", "req-1"),
        ("X-Correlation-ID", "corr-1"),
        ("OCPI-from-country-code", "DE"),
        ("OCPI-from-party-id", "MSP"),
    ];
    let response = get(&root.join("2.3.0/locations"), TOKEN, &headers).await;
    assert_eq!(response.headers()["X-Request-ID"], "req-1");

    let span = recorder.served();
    assert_eq!(span.name, "ocpi.request");
    for (field, expected) in [
        ("http.request.method", "GET"),
        ("ocpi.version", "2.3.0"),
        ("ocpi.module", "locations"),
        ("ocpi.request_id", "req-1"),
        ("ocpi.correlation_id", "corr-1"),
        ("http.response.status_code", "200"),
        ("ocpi.status_code", "1000"),
    ] {
        assert_eq!(span.field(field), Some(expected), "{field}: {span:#?}");
    }
    assert!(span.field("ocpi.interface").is_some_and(|i| i.eq_ignore_ascii_case("sender")), "{span:#?}");
    assert!(span.field("ocpi.from").is_some_and(|f| f.contains("MSP")), "{span:#?}");
    assert!(span.field("ocpi.peer").is_some(), "{span:#?}");
}

/// A handler that keeps the ids it was given.
struct KeepsIds(Arc<Mutex<Option<RequestIds>>>);

impl HubClientInfoSender for KeepsIds {
    async fn list(&self, _: PageQuery, context: RequestContext) -> Handled<Page<ClientInfo>> {
        *self.0.lock().expect("not poisoned") = Some(context.ids);
        Ok(Page::single(Vec::new()))
    }
}

#[tokio::test]
async fn ids_the_caller_left_out_are_the_same_in_the_span_the_handler_and_the_answer() {
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let tokens = InMemoryTokenStore::new();
    tokens.insert(test_token("c"), registered_peer("msp", vec![PartyRole::new(test_msp(), Role::Emsp)]));
    let given = Arc::new(Mutex::new(None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("can bind");
    let port = listener.local_addr().expect("has an address").port();
    let root = Url::new(format!("http://127.0.0.1:{port}")).expect("valid URL");
    let app = OcpiRouter::new(root.clone(), Arc::new(tokens))
        .hub_client_info_sender(KeepsIds(Arc::clone(&given)))
        .build();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let response = get(&root.join("2.3.0/hubclientinfo"), TOKEN, &[]).await;
    let given = given.lock().expect("not poisoned").clone().expect("the handler ran");
    let span = recorder.served();
    for (header, field, given) in [
        ("X-Request-ID", "ocpi.request_id", given.request_id),
        ("X-Correlation-ID", "ocpi.correlation_id", given.correlation_id),
    ] {
        assert_eq!(response.headers()[header], given.as_str(), "{header}");
        assert_eq!(span.field(field), Some(given.as_str()), "{field}");
    }
}

#[tokio::test]
async fn an_unknown_token_is_recorded_without_a_platform_and_without_the_token() {
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let root = cpo().await;

    let response = get(&root.join("2.3.0/locations"), "Token c29tZW9uZS1lbHNl", &[]).await;
    assert_eq!(response.status().as_u16(), 401);
    let span = recorder.served();
    assert_eq!(span.field("http.response.status_code"), Some("401"));
    assert_eq!(span.field("ocpi.peer"), None);
    let everything = format!("{:?}", recorder.spans());
    assert!(!everything.contains("c29tZW9uZS1lbHNl") && !everything.contains("someone-else"), "{everything}");
}

#[tokio::test]
async fn a_path_that_names_nothing_mounted_is_not_recorded_but_its_answer_has_ids() {
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let root = cpo().await;

    let response = get(&root.join("2.3.0/04A1B2C3D4E5F6/x"), TOKEN, &[]).await;
    assert_eq!(response.status().as_u16(), 404);
    assert!(response.headers().contains_key("X-Request-ID"), "every answer carries its ids");
    let span = recorder.served();
    assert_eq!(span.field("ocpi.module"), None);
    assert_eq!(span.field("http.response.status_code"), Some("404"));
    assert!(span.field("ocpi.status_code").is_some(), "the 404 is an OCPI answer: {span:#?}");
    assert!(!format!("{span:?}").contains("04A1B2C3D4E5F6"), "{span:#?}");
}

#[tokio::test]
async fn discovery_and_a_wrong_method_are_recorded_too() {
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let root = cpo().await;

    assert_eq!(get(&root.join("versions"), TOKEN, &[]).await.status().as_u16(), 200);
    let span = recorder.served();
    assert_eq!(span.field("ocpi.module"), Some("versions"));
    assert_eq!(span.field("ocpi.version"), None, "no version is agreed on yet");
    assert!(span.field("ocpi.peer").is_some());

    let url = root.join("2.3.0/locations");
    let refused = reqwest::Client::new()
        .delete(url.as_str())
        .header("Authorization", TOKEN)
        .send()
        .await
        .expect("the server answers");
    assert_eq!(refused.status().as_u16(), 405);
    assert!(refused.headers().contains_key("allow"), "{:?}", refused.headers());
    let body: serde_json::Value =
        serde_json::from_slice(&refused.bytes().await.expect("a body")).expect("an OCPI envelope");
    assert!(body["status_code"].as_u64().is_some_and(|code| code >= 2000), "{body}");
    let spans = recorder.spans();
    assert_eq!(spans.last().and_then(|s| s.field("http.response.status_code")), Some("405"));
}

#[tokio::test]
async fn a_hub_hop_is_put_together_from_the_spans_alone() {
    const UID: &str = "04A1B2C3D4E5F6";
    let recorder = Recorder::default();
    let _guard = tracing::subscriber::set_default(recorder.clone());
    let root = cpo().await;

    let table = RoutingTable::new();
    table.upsert(ConnectedPlatform {
        platform_id: "cpo".to_owned(),
        status: ConnectionStatus::Connected,
        peer: Peer::builder(VersionNumber::V2_3_0, test_token("c"))
            .endpoint(ModuleId::Tokens, InterfaceRole::Receiver, root.join("2.3.0/receiver/tokens"))
            .role(test_cpo(), Role::Cpo)
            .build(),
    });
    let client = OcpiClient::with_config(ClientConfig::for_testing()).expect("can build a client");
    let hub = PartyRef::new("NL", "HUB").expect("a valid party");
    let forwarder = Forwarder::new(client.transport(), &table, hub);
    let request = Forwardable {
        method: Method::GET,
        module: ModuleId::Tokens,
        interface: InterfaceRole::Receiver,
        path: format!("{}/{}/{UID}", test_msp().country_code, test_msp().party_id),
        query: None,
        routing: RoutingHeaders::new(test_msp(), test_cpo()),
        ids: RequestIds::generate(),
        body: None,
        version: VersionNumber::V2_3_0,
    };
    let relayed = forwarder.relay(&request, &test_cpo(), RoutingHeaders::new(test_msp(), test_cpo())).await;

    let spans = recorder.spans();
    let relay = spans.iter().position(|s| s.name == "ocpi.relay").expect("the hop has a span");
    assert_eq!(spans[relay].field("ocpi.request_id"), Some(request.ids.request_id.as_str()));
    let outgoing = spans.iter().find(|s| s.parent == Some(relay)).expect("the call is its child");
    let served = recorder.served();
    assert_eq!(outgoing.field("otel.kind"), Some("client"));
    assert_ne!(outgoing.field("ocpi.request_id"), spans[relay].field("ocpi.request_id"));
    assert_eq!(served.field("ocpi.request_id"), outgoing.field("ocpi.request_id"));
    assert_eq!(served.field("ocpi.correlation_id"), Some(request.ids.correlation_id.as_str()));
    // The outcome the hub reports is on the hop, and no span carries the uid.
    let outcome = match &relayed.outcome {
        Ok(response) => response.status_code,
        Err(error) => error.status_code(),
    };
    assert_eq!(spans[relay].field("ocpi.status_code"), Some(outcome.get().to_string().as_str()));
    assert!(!format!("{spans:?}").contains(UID), "{spans:#?}");
}
