//! Drives the complete web application without opening a socket.

use std::path::PathBuf;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use edgepredict_core::RawSample;
use edgepredict_server::{Engine, Options, router};
use edgepredict_sim::{Incident, Population, Rng, Simulator, sample_setup};
use serde_json::{Value, json};
use tower::ServiceExt;

const HOUR: u32 = 3600;
const START: u32 = 1_700_006_400;

/// Two normal days and five hours without power.
fn samples() -> Vec<RawSample> {
    let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(5, 0));
    let mut simulator = Simulator::new(spec, shop, START, 5);
    simulator.add_incident(Incident::PowerCut { from: 48 * HOUR, until: u32::MAX });
    std::iter::repeat_with(|| simulator.next_sample().0)
        .take_while(|sample| sample.at <= START + 53 * HOUR)
        .collect()
}

async fn send(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 10_000_000).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn register(app: &Router) {
    let settings = json!({ "name": "Test", "limit_c": 8.0 });
    assert_eq!(send(app, "PUT", "/api/v1/fridges/a", Some(settings)).await.0, StatusCode::OK);
}

async fn upload(app: &Router, samples: &[RawSample]) -> Value {
    let body = json!({ "samples": samples });
    let (status, reply) = send(app, "POST", "/api/v1/fridges/a/samples", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply
}

fn app() -> Router {
    router(Engine::in_memory().unwrap(), Options::default())
}

#[tokio::test]
async fn a_power_cut_reaches_the_dashboard() {
    let app = app();
    register(&app).await;
    for batch in samples().chunks(500) {
        upload(&app, batch).await;
    }
    let (_, fridges) = send(&app, "GET", "/api/v1/fridges", None).await;
    assert_eq!(fridges[0]["status"]["condition"], "power_cut");
    assert_eq!(fridges[0]["status"]["learned"], true);

    let (_, events) = send(&app, "GET", "/api/v1/fridges/a/events", None).await;
    let kinds: Vec<&str> =
        events.as_array().unwrap().iter().map(|event| event["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"power_cut"), "{kinds:?}");
    let cut = events.as_array().unwrap().iter().find(|e| e["kind"] == "power_cut").unwrap();
    assert_eq!(cut["severity"], "warning");

    let (_, history) = send(&app, "GET", "/api/v1/fridges/a/history?hours=4", None).await;
    let history = history.as_array().unwrap();
    assert!(history.iter().all(|point| point["mains"] == false));
    assert!(history.len() > 400, "one point per sample at this zoom level");
}

#[tokio::test]
async fn repeated_and_shuffled_uploads_change_nothing() {
    let app = app();
    register(&app).await;
    let samples = &samples()[..100];
    assert_eq!(upload(&app, samples).await["stored"], 100);
    let mut shuffled = samples.to_vec();
    Rng::new(1, 0).shuffle(&mut shuffled);
    let reply = upload(&app, &shuffled).await;
    assert_eq!(reply["stored"], 0);
    assert_eq!(reply["repeated"], 100);
    assert_eq!(reply["acknowledged"], samples[99].at);
}

/// Deletes its database at the end of the test.
struct TempDb(PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

#[tokio::test]
async fn a_restart_in_the_middle_of_a_power_cut_is_invisible() {
    let db = TempDb(std::env::temp_dir().join(format!("edgepredict-{}.db", std::process::id())));
    let samples = samples();
    let (before, after) = samples.split_at(samples.len() - 300);

    let uninterrupted = Engine::in_memory().unwrap();
    let settings: edgepredict_server::FridgeSettings =
        serde_json::from_value(json!({ "name": "Test", "limit_c": 8.0 })).unwrap();
    uninterrupted.register("a".into(), settings.clone()).await.unwrap();
    uninterrupted.upload("a".into(), samples.clone()).await.unwrap();

    let first = Engine::open(&db.0).unwrap();
    first.register("a".into(), settings).await.unwrap();
    first.upload("a".into(), before.to_vec()).await.unwrap();
    let status = first.list().await.unwrap();
    drop(first);

    let second = Engine::open(&db.0).unwrap();
    assert_eq!(second.list().await.unwrap(), status);
    second.upload("a".into(), after.to_vec()).await.unwrap();
    assert_eq!(second.list().await.unwrap(), uninterrupted.list().await.unwrap());
    assert_eq!(
        second.events("a".into(), 1000).await.unwrap(),
        uninterrupted.events("a".into(), 1000).await.unwrap()
    );
}

#[tokio::test]
async fn refuses_what_would_corrupt_the_history() {
    let app = app();
    let path = "/api/v1/fridges/a/samples";
    let one = json!({ "samples": &samples()[..1] });
    assert_eq!(send(&app, "POST", path, Some(one.clone())).await.0, StatusCode::NOT_FOUND);
    register(&app).await;

    let mut future = one.clone();
    future["samples"][0]["at"] = json!(4_000_000_000_u32);
    let (status, reply) = send(&app, "POST", path, Some(future)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(reply["error"].as_str().unwrap().contains("clock"));

    let mut broken = one.clone();
    broken["samples"][0]["air"] = json!(1e9);
    assert_eq!(send(&app, "POST", path, Some(broken)).await.0, StatusCode::UNPROCESSABLE_ENTITY);

    assert_eq!(send(&app, "POST", path, Some(one)).await.0, StatusCode::OK);
    let stricter = json!({ "name": "Test", "limit_c": 5.0 });
    assert_eq!(
        send(&app, "PUT", "/api/v1/fridges/a", Some(stricter)).await.0,
        StatusCode::CONFLICT
    );
    let bad_id = json!({ "name": "Test", "limit_c": 5.0 });
    assert_eq!(
        send(&app, "PUT", "/api/v1/fridges/A_b", Some(bad_id)).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn writing_needs_the_token_but_reading_does_not() {
    let options = Options { token: Some("a-long-enough-secret".into()), allow_future: false };
    let app = router(Engine::in_memory().unwrap(), options);
    let attempt = async |authorization: Option<&str>| {
        let mut request = Request::builder()
            .method("PUT")
            .uri("/api/v1/fridges/a")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        let body = json!({ "name": "Test", "limit_c": 8.0 }).to_string();
        app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap().status()
    };
    assert_eq!(attempt(None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(attempt(Some("Bearer a-long-enough-secreT")).await, StatusCode::UNAUTHORIZED);
    assert_eq!(attempt(Some("Bearer a-long-enough-secret")).await, StatusCode::OK);
    assert_eq!(send(&app, "GET", "/api/v1/fridges", None).await.0, StatusCode::OK);
}
