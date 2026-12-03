use serde_json::Value;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::Semaphore;

use crate::tron_api::{ApiError, TronClient};

#[derive(Debug, Clone)]
pub struct NumberRollcallOutcome {
    pub rollcall_id: i64,
    pub code: String,
    pub method: &'static str,
}

#[derive(Debug, Clone)]
pub struct RadarRollcallOutcome {
    pub rollcall_id: i64,
    pub strategy: &'static str,
}

pub fn coerce_number_code(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => {
            let num = n.as_i64()?;
            if (0..=9999).contains(&num) {
                Some(format!("{num:04}"))
            } else {
                None
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                Some(trimmed.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn parse_number_code_from_student_rollcalls(payload: &Value) -> Option<String> {
    if let Some(obj) = payload.as_object() {
        if let Some(code) = obj.get("number_code").and_then(coerce_number_code) {
            return Some(code);
        }
        if let Some(data_obj) = obj.get("data").and_then(|v| v.as_object()) {
            if let Some(code) = data_obj.get("number_code").and_then(coerce_number_code) {
                return Some(code);
            }
        }
        for key in ["student_rollcalls", "data"] {
            if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(code) = item.get("number_code").and_then(coerce_number_code) {
                        return Some(code);
                    }
                }
            }
        }
    } else if let Some(arr) = payload.as_array() {
        for item in arr {
            if let Some(code) = item.get("number_code").and_then(coerce_number_code) {
                return Some(code);
            }
        }
    }
    None
}

pub async fn execute_number_rollcall(
    api: &TronClient,
    rollcall_id: i64,
    device_id: &str,
    concurrency: usize,
) -> Result<Option<NumberRollcallOutcome>, ApiError> {
    if let Ok(payload) = api.fetch_student_rollcalls(rollcall_id).await {
        if let Some(code) = parse_number_code_from_student_rollcalls(&payload) {
            let outcome = api
                .answer_number_rollcall(rollcall_id, device_id, &code)
                .await?;
            if outcome.accepted {
                return Ok(Some(NumberRollcallOutcome {
                    rollcall_id,
                    code,
                    method: "direct_read",
                }));
            }
        }
    }

    let found = Arc::new(AtomicBool::new(false));
    let sem = Arc::new(Semaphore::new(concurrency.clamp(1, 64)));
    let mut handles = Vec::with_capacity(100);

    for batch_start in (0..10_000).step_by(100) {
        if found.load(Ordering::Relaxed) {
            break;
        }
        handles.clear();
        for n in batch_start..(batch_start + 100).min(10_000) {
            if found.load(Ordering::Relaxed) {
                break;
            }
            let permit = sem.clone().acquire_owned().await.expect("semaphore open");
            let api = api.clone();
            let device = device_id.to_string();
            let found_flag = found.clone();
            handles.push(tokio::spawn(async move {
                let _permit = permit;
                if found_flag.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                let code = format!("{n:04}");
                for attempt in 0..3u8 {
                    if found_flag.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    match api.answer_number_rollcall(rollcall_id, &device, &code).await {
                        Ok(res) if res.accepted => {
                            found_flag.store(true, Ordering::Relaxed);
                            return Ok(Some(code));
                        }
                        Ok(res) if (res.status_code == 429 || res.status_code >= 500) && attempt < 2 => {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        }
                        Ok(_) => return Ok(None),
                        Err(ApiError::Transport(_)) if attempt < 2 => {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(None)
            }));
        }

        for h in handles.drain(..) {
            match h.await {
                Ok(Ok(Some(code))) => {
                    return Ok(Some(NumberRollcallOutcome {
                        rollcall_id,
                        code,
                        method: "brute_force",
                    }));
                }
                Ok(Err(ApiError::Unauthorized(m))) => return Err(ApiError::Unauthorized(m)),
                _ => {}
            }
        }
    }

    Ok(None)
}

pub async fn execute_radar_rollcall(
    api: &TronClient,
    rollcall_id: i64,
    device_id: &str,
    fallback_lat: Option<f64>,
    fallback_lon: Option<f64>,
) -> Result<Option<RadarRollcallOutcome>, ApiError> {
    let empty_res = api.answer_radar_empty(rollcall_id).await?;
    if empty_res.accepted {
        return Ok(Some(RadarRollcallOutcome {
            rollcall_id,
            strategy: "empty_answer",
        }));
    }

    if let Ok(Some(pos)) = api.fetch_rollcall_position(rollcall_id).await {
        let pos_res = api
            .answer_radar_coords(rollcall_id, device_id, pos.latitude, pos.longitude)
            .await?;
        if pos_res.accepted {
            return Ok(Some(RadarRollcallOutcome {
                rollcall_id,
                strategy: "teacher_position",
            }));
        }
    }

    if let (Some(lat), Some(lon)) = (fallback_lat, fallback_lon) {
        let coord_res = api
            .answer_radar_coords(rollcall_id, device_id, lat, lon)
            .await?;
        if coord_res.accepted {
            return Ok(Some(RadarRollcallOutcome {
                rollcall_id,
                strategy: "fallback_coords",
            }));
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::StatusCode,
        routing::{get, put},
        Json, Router,
    };
    use reqwest::Client;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn parses_all_number_code_shapes() {
        assert_eq!(
            parse_number_code_from_student_rollcalls(&json!({ "number_code": "0420" })).as_deref(),
            Some("0420")
        );
        assert_eq!(
            parse_number_code_from_student_rollcalls(&json!({ "data": { "number_code": 7 } })).as_deref(),
            Some("0007")
        );
        assert_eq!(
            parse_number_code_from_student_rollcalls(&json!({
                "student_rollcalls": [{ "number_code": "9876" }]
            }))
            .as_deref(),
            Some("9876")
        );
    }

    #[tokio::test]
    async fn direct_read_and_empty_radar_and_qr_succeed_against_mock() {
        let app = Router::new()
            .route(
                "/api/rollcall/10/student_rollcalls",
                get(|| async { Json(json!({ "number_code": "0321" })) }),
            )
            .route(
                "/api/rollcall/10/answer_number_rollcall",
                put(|Json(body): Json<Value>| async move {
                    if body["numberCode"] == "0321" {
                        (StatusCode::OK, Json(json!({ "status": "on_call_fine" })))
                    } else {
                        (StatusCode::BAD_REQUEST, Json(json!({ "message": "wrong" })))
                    }
                }),
            )
            .route(
                "/api/rollcall/20/answer",
                put(|| async { (StatusCode::OK, Json(json!({ "status": "on_call_fine" }))) }),
            )
            .route(
                "/api/rollcall/30/answer_qr_rollcall",
                put(|Json(body): Json<Value>| async move {
                    if body["data"] == "qr-secret" {
                        (StatusCode::OK, Json(json!({ "status": "on_call_fine" })))
                    } else {
                        (StatusCode::BAD_REQUEST, Json(json!({ "message": "bad_qr" })))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = TronClient::new(Client::new(), format!("http://{addr}"));

        let num_res = execute_number_rollcall(&api, 10, "dev-1", 8)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(num_res.code, "0321");
        assert_eq!(num_res.method, "direct_read");

        let radar_res = execute_radar_rollcall(&api, 20, "dev-1", None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(radar_res.strategy, "empty_answer");

        let qr_res = api
            .answer_qr_rollcall(30, "dev-1", "qr-secret")
            .await
            .unwrap();
        assert!(qr_res.accepted);
    }

    #[tokio::test]
    async fn radar_uses_teacher_position_when_empty_answer_fails() {
        let app = Router::new()
            .route(
                "/api/rollcall/55/position",
                get(|| async { Json(json!({ "latitude": 25.1755, "longitude": 121.4501 })) }),
            )
            .route(
                "/api/rollcall/55/answer",
                put(|Json(body): Json<Value>| async move {
                    if body.get("latitude").is_some() {
                        (StatusCode::OK, Json(json!({ "status": "on_call_fine" })))
                    } else {
                        (StatusCode::BAD_REQUEST, Json(json!({ "message": "need_coords" })))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = TronClient::new(Client::new(), format!("http://{addr}"));
        let res = execute_radar_rollcall(&api, 55, "dev-1", None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(res.strategy, "teacher_position");
    }
}
