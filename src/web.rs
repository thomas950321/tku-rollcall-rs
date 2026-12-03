use axum::{
    extract::{Multipart, Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse,
    },
    routing::{get, post},
    Json, Router,
};
use futures::stream::Stream;
use serde::{Deserialize, Serialize};
use std::{convert::Infallible, time::Duration};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

use crate::state::SharedState;

const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Debug, Deserialize)]
pub struct AppQuery {
    pub pin: Option<String>,
    pub account: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AccountRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct DeleteAccountRequest {
    pub username: String,
}

#[derive(Debug, Deserialize)]
pub struct ToggleTimerRequest {
    pub minutes: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleSaveRequest {
    pub enabled_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct QrTextRequest {
    pub raw: String,
}

#[derive(Debug, Serialize)]
struct TimerResponse {
    auto_stop_remaining_secs: Option<i64>,
}

#[derive(Debug, Serialize)]
struct ToggleResponse {
    monitor_enabled: bool,
}

#[derive(Debug, Serialize)]
struct OkResponse {
    ok: bool,
    message: String,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: &'static str,
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/", get(index_handler))
        .route("/api/status", get(status_handler))
        .route("/api/monitor/toggle", post(toggle_monitor_handler))
        .route("/api/monitor/timer", post(timer_handler))
        .route("/api/account", post(account_handler))
        .route("/api/accounts/delete", post(delete_account_handler))
        .route("/api/refresh", post(refresh_handler))
        .route("/api/courses/:id", get(course_detail_handler))
        .route("/api/courses/:id/rollcalls", get(course_rollcalls_handler))
        .route("/api/courses/:id/ongoing-rollcalls", get(course_ongoing_rollcalls_handler))
        .route("/api/rollcalls/:id", get(rollcall_detail_handler))
        .route("/api/schedule/sync-emis", post(schedule_sync_emis_handler))
        .route("/api/schedule/save", post(schedule_save_handler))
        .route("/api/rollcall/qr", post(qr_text_handler))
        .route("/api/rollcall/qr-image", post(qr_image_handler))
        .route("/api/events", get(events_handler))
        .with_state(state)
}

async fn check_pin(state: &SharedState, headers: &HeaderMap, query: &AppQuery) -> Result<(), StatusCode> {
    let expected = state.web_pin().await;
    if expected.is_empty() {
        return Ok(());
    }
    if let Some(header_pin) = headers.get("x-access-pin").and_then(|v| v.to_str().ok()) {
        if header_pin == expected {
            return Ok(());
        }
    }
    if let Some(q_pin) = query.pin.as_deref() {
        if q_pin == expected {
            return Ok(());
        }
    }
    Err(StatusCode::UNAUTHORIZED)
}

fn no_account_response() -> axum::response::Response {
    Json(OkResponse {
        ok: false,
        message: "尚未設定任何帳號，請先至「設定」新增帳號".to_string(),
    })
    .into_response()
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn status_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    Json(state.snapshot(query.account.as_deref()).await).into_response()
}

async fn toggle_monitor_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    let monitor_enabled = acc.toggle_monitor().await;
    let _ = state.persist_config().await;
    Json(ToggleResponse { monitor_enabled }).into_response()
}

async fn account_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    Json(body): Json<AccountRequest>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    match state
        .upsert_account_and_sync(&body.username, &body.password)
        .await
    {
        Ok(message) => Json(OkResponse { ok: true, message }).into_response(),
        Err(message) => Json(OkResponse { ok: false, message }).into_response(),
    }
}

async fn delete_account_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    Json(body): Json<DeleteAccountRequest>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    match state.remove_account(&body.username).await {
        Ok(message) => Json(OkResponse { ok: true, message }).into_response(),
        Err(message) => Json(OkResponse { ok: false, message }).into_response(),
    }
}

async fn timer_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    Json(body): Json<ToggleTimerRequest>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    let auto_stop_remaining_secs = acc.set_auto_stop_minutes(body.minutes).await;
    Json(TimerResponse {
        auto_stop_remaining_secs,
    })
    .into_response()
}

async fn refresh_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    if !acc.ensure_login().await {
        return Json(OkResponse {
            ok: false,
            message: "尚未登入或帳號密碼未設定".to_string(),
        })
        .into_response();
    }
    match acc.sync_profile_and_courses().await {
        Ok(()) => {
            let _ = acc.poll_rollcalls_once().await;
            Json(OkResponse {
                ok: true,
                message: "已同步學期、課程與點名狀態".to_string(),
            })
            .into_response()
        }
        Err(err) => {
            acc.push_event("error", format!("同步失敗: {err}")).await;
            Json(OkResponse {
                ok: false,
                message: err.to_string(),
            })
            .into_response()
        }
    }
}

async fn course_detail_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    AxumPath(course_id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    match acc.api.fetch_course_detail(course_id).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(OkResponse {
                ok: false,
                message: err.to_string(),
            }),
        )
            .into_response(),
    }
}

async fn course_rollcalls_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    AxumPath(course_id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    match acc.api.fetch_course_rollcalls(course_id).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(OkResponse {
                ok: false,
                message: err.to_string(),
            }),
        )
            .into_response(),
    }
}

async fn course_ongoing_rollcalls_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    AxumPath(course_id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    match acc.api.fetch_course_ongoing_rollcalls(course_id).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(OkResponse {
                ok: false,
                message: err.to_string(),
            }),
        )
            .into_response(),
    }
}

async fn rollcall_detail_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    AxumPath(rollcall_id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    match acc.api.fetch_rollcall_detail(rollcall_id).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(OkResponse {
                ok: false,
                message: err.to_string(),
            }),
        )
            .into_response(),
    }
}

async fn schedule_sync_emis_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    match acc.sync_emis_timetable().await {
        Ok(message) => {
            let _ = state.persist_config().await;
            Json(OkResponse { ok: true, message }).into_response()
        }
        Err(message) => Json(OkResponse { ok: false, message }).into_response(),
    }
}

async fn schedule_save_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    Json(body): Json<ScheduleSaveRequest>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    let message = acc.save_schedule_selection(&body.enabled_ids).await;
    match state.persist_config().await {
        Ok(()) => Json(OkResponse { ok: true, message }).into_response(),
        Err(e) => Json(OkResponse { ok: false, message: e }).into_response(),
    }
}

async fn qr_text_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    Json(body): Json<QrTextRequest>,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    let device_id = state.device_id().await;
    match acc.submit_qr_raw(&body.raw, &device_id).await {
        Ok(message) => Json(OkResponse { ok: true, message }).into_response(),
        Err(message) => Json(OkResponse { ok: false, message }).into_response(),
    }
}

async fn qr_image_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    if let Err(code) = check_pin(&state, &headers, &query).await {
        return (code, Json(ErrorResponse { error: "invalid_pin" })).into_response();
    }
    let Some(acc) = state.get_account(query.account.as_deref()).await else {
        return no_account_response();
    };
    let device_id = state.device_id().await;
    while let Ok(Some(field)) = multipart.next_field().await {
        if let Ok(bytes) = field.bytes().await {
            if bytes.is_empty() {
                continue;
            }
            return match acc.submit_qr_image(&bytes, &device_id).await {
                Ok(message) => Json(OkResponse { ok: true, message }).into_response(),
                Err(message) => Json(OkResponse { ok: false, message }).into_response(),
            };
        }
    }
    Json(OkResponse {
        ok: false,
        message: "未收到圖片檔案".to_string(),
    })
    .into_response()
}

async fn events_handler(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_pin(&state, &headers, &query).await?;

    let rx = state.subscribe();
    let filter_acc = query.account.filter(|s| !s.trim().is_empty());
    let stream = BroadcastStream::new(rx).filter_map(move |item| match item {
        Ok(evt) => {
            if let Some(ref target) = filter_acc {
                if &evt.account != target {
                    return None;
                }
            }
            let payload = serde_json::to_string(&evt).unwrap_or_else(|_| "{}".to_string());
            Some(Ok(Event::default().event("log").data(payload)))
        }
        Err(_) => None,
    });

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, StoredAccount};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn sample_config() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.accounts.push(StoredAccount {
            username: "413410001".to_string(),
            ..Default::default()
        });
        cfg.accounts.push(StoredAccount {
            username: "413410002".to_string(),
            ..Default::default()
        });
        cfg
    }

    #[tokio::test]
    async fn status_and_toggle_work_per_account() {
        let state = SharedState::new_in_memory(sample_config());
        let app = router(state);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status?account=413410002")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let toggle = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/monitor/toggle?account=413410002")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(toggle.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn pin_protects_status_when_configured() {
        let mut cfg = sample_config();
        cfg.web.pin = "1234".to_string();
        let state = SharedState::new_in_memory(cfg);
        let app = router(state);

        let unauth = app
            .clone()
            .oneshot(Request::builder().uri("/api/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let ok = app
            .oneshot(
                Request::builder()
                    .uri("/api/status?pin=1234")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
    }
}
