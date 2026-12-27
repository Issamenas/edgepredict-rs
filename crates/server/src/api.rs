//! HTTP interface. See `docs/api.md`.

use std::convert::Infallible;
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{self, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use edgepredict_core::{RawSample, RawTemp, Severity};
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};

use crate::engine::{Engine, EngineError, Fridge, FridgeSettings, Upload};
use crate::store::HistoryPoint;

const MAX_BATCH: usize = 1000;
const MAX_BODY: usize = 256 * 1024;
const MAX_HOURS: u32 = 31 * 24;

/// How the API behaves.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Token that devices must present to write. Without one, anybody who can connect can write.
    pub token: Option<String>,
    /// Accept samples from the future. Only for accelerated simulations: a single sample with a
    /// wrong date would otherwise block every correct one after it.
    pub allow_future: bool,
}

#[derive(Clone)]
struct App {
    engine: Engine,
    options: Arc<Options>,
}

struct ApiError(StatusCode, String);

impl From<EngineError> for ApiError {
    fn from(error: EngineError) -> Self {
        let status = match &error {
            EngineError::UnknownFridge => StatusCode::NOT_FOUND,
            EngineError::InvalidSettings(_) => StatusCode::UNPROCESSABLE_ENTITY,
            EngineError::LimitIsFixed => StatusCode::CONFLICT,
            EngineError::Busy | EngineError::Stopped => StatusCode::SERVICE_UNAVAILABLE,
            EngineError::Store(cause) => {
                tracing::error!(%cause, "storage failure");
                return Self(StatusCode::INTERNAL_SERVER_ERROR, "storage failure".into());
            }
        };
        Self(status, error.to_string())
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self(rejection.status(), rejection.body_text())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

/// Builds the complete web application.
pub fn router(engine: Engine, options: Options) -> Router {
    let app = App { engine, options: Arc::new(options) };
    let writes = Router::new()
        .route("/api/v1/fridges/{id}", put(register))
        .route("/api/v1/fridges/{id}/samples", post(upload))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .route_layer(middleware::from_fn_with_state(app.clone(), require_token));
    Router::new()
        .route("/", get(dashboard))
        .route("/healthz", get(health))
        .route("/api/v1/fridges", get(list))
        .route("/api/v1/fridges/{id}/history", get(history))
        .route("/api/v1/fridges/{id}/events", get(events))
        .route("/api/v1/fridges/{id}/samples.csv", get(samples_csv))
        .route("/api/v1/stream", get(stream))
        .merge(writes)
        .with_state(app)
}

async fn require_token(
    State(app): State<App>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if let Some(expected) = &app.options.token {
        let given = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if !given.is_some_and(|given| same_secret(given, expected)) {
            return Err(ApiError(StatusCode::UNAUTHORIZED, "missing or wrong token".into()));
        }
    }
    Ok(next.run(request).await)
}

/// Compares without revealing through timing where the first difference is.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

async fn dashboard() -> impl IntoResponse {
    // Everything is inline, so nothing needs to be loaded from elsewhere, even by mistake.
    const POLICY: HeaderValue = HeaderValue::from_static(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
         connect-src 'self'; img-src data:; base-uri 'none'; frame-ancestors 'none'",
    );
    ([(header::CONTENT_SECURITY_POLICY, POLICY)], Html(include_str!("dashboard.html")))
}

async fn health(State(app): State<App>) -> Result<&'static str, ApiError> {
    app.engine.list().await?;
    Ok("ok")
}

async fn list(State(app): State<App>) -> Result<Json<Vec<Fridge>>, ApiError> {
    Ok(Json(app.engine.list().await?))
}

async fn register(
    State(app): State<App>,
    Path(id): Path<String>,
    settings: Result<Json<FridgeSettings>, JsonRejection>,
) -> Result<Json<Fridge>, ApiError> {
    let Json(settings) = settings?;
    Ok(Json(app.engine.register(id, settings).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    samples: Vec<RawSample>,
}

async fn upload(
    State(app): State<App>,
    Path(id): Path<String>,
    batch: Result<Json<Batch>, JsonRejection>,
) -> Result<Json<Upload>, ApiError> {
    let Json(Batch { samples }) = batch?;
    if samples.len() > MAX_BATCH {
        let message = format!("at most {MAX_BATCH} samples per upload");
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, message));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if !app.options.allow_future && samples.iter().any(|s| u64::from(s.at) > now + 600) {
        let message = "sample from the future; check the clock of the device".to_owned();
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, message));
    }
    Ok(Json(app.engine.upload(id, samples).await?))
}

#[derive(Deserialize)]
struct Window {
    #[serde(default = "one_day")]
    hours: u32,
}

fn one_day() -> u32 {
    24
}

async fn history(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Result<Json<Vec<HistoryPoint>>, ApiError> {
    Ok(Json(app.engine.history(id, window.hours.clamp(1, MAX_HOURS)).await?))
}

async fn samples_csv(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Result<impl IntoResponse, ApiError> {
    let samples = app.engine.samples(id, window.hours.clamp(1, MAX_HOURS)).await?;
    let mut csv = String::from("unix_seconds,air_c,probe_c,room_c,mains\n");
    let text = |temp: Option<RawTemp>| temp.map_or(String::new(), |t| t.celsius().to_string());
    for s in samples {
        let (air, probe, room) = (text(s.air), text(s.probe), text(s.room));
        writeln!(csv, "{},{air},{probe},{room},{}", s.at, u8::from(s.mains))
            .expect("writing to a string cannot fail");
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"samples.csv\""),
        ],
        csv,
    ))
}

#[derive(Serialize)]
struct EventView {
    #[serde(flatten)]
    event: edgepredict_core::Event,
    severity: Severity,
}

async fn events(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<Vec<EventView>>, ApiError> {
    let events = app.engine.events(id, 100).await?;
    let view =
        |event: edgepredict_core::Event| EventView { severity: event.kind.severity(), event };
    Ok(Json(events.into_iter().map(view).collect()))
}

async fn stream(State(app): State<App>) -> Sse<impl Stream<Item = Result<sse::Event, Infallible>>> {
    let updates = BroadcastStream::new(app.engine.subscribe()).filter_map(|update| {
        // A lagging browser skips updates; the next one carries the complete status anyway.
        let data = serde_json::to_string(&update.ok()?).ok()?;
        Some(Ok(sse::Event::default().data(data)))
    });
    Sse::new(updates).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
