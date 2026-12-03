use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

#[derive(Debug)]
pub enum ApiError {
    Unauthorized(String),
    UnexpectedResponse(String),
    Transport(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Unauthorized(m) => write!(f, "Unauthorized: {m}"),
            ApiError::UnexpectedResponse(m) => write!(f, "UnexpectedResponse: {m}"),
            ApiError::Transport(m) => write!(f, "Transport: {m}"),
        }
    }
}

impl std::error::Error for ApiError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CourseSummary {
    pub id: i64,
    pub name: String,
    pub course_code: String,
    pub instructors: String,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollcallSummary {
    pub rollcall_id: i64,
    pub course_id: i64,
    pub course_title: String,
    pub title: String,
    pub source: String,
    pub status: String,
    pub is_radar: bool,
    pub is_number: bool,
    pub is_qr: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: i64,
    pub name: String,
    pub user_no: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollcallPosition {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone)]
pub struct AnswerOutcome {
    pub accepted: bool,
    pub status_code: u16,
    pub body: String,
}

#[derive(Clone)]
pub struct TronClient {
    client: Client,
    base_url: String,
}

impl TronClient {
    pub fn new(client: Client, base_url: impl Into<String>) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub async fn fetch_current_semester(&self) -> Result<Value, ApiError> {
        let url = format!("{}/api/current-semester-info", self.base_url);
        self.get_json(&url).await
    }

    pub async fn fetch_my_courses(&self) -> Result<Vec<CourseSummary>, ApiError> {
        let conditions = serde_json::json!({
            "status": ["ongoing"],
            "keyword": "",
            "classify_type": "recently_started",
            "display_studio_list": false
        });
        let fields = "id,name,course_code,department(id,name),grade(id,name),klass(id,name),course_type,cover,start_date,end_date,is_started,is_closed,academic_year_id,semester_id,credit,compulsory,instructors(id,name,email),course_attributes(teaching_class_name,passing_score)";
        let url = reqwest::Url::parse_with_params(
            &format!("{}/api/my-courses", self.base_url),
            &[
                ("conditions", conditions.to_string().as_str()),
                ("fields", fields),
                ("page", "1"),
                ("page_size", "50"),
                ("showScorePassedStatus", "true"),
            ],
        )
        .map_err(|e| ApiError::Transport(e.to_string()))?;

        let payload = self.get_json(url.as_str()).await?;
        let items = payload
            .get("courses")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or_default();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("(未命名課程)")
                .to_string();
            let course_code = item
                .get("course_code")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let instructors = item
                .get("instructors")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|i| i.get("name").and_then(|n| n.as_str()))
                        .collect::<Vec<_>>()
                        .join("、")
                })
                .unwrap_or_default();
            let start_date = item
                .get("start_date")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let end_date = item
                .get("end_date")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id != 0 {
                out.push(CourseSummary {
                    id,
                    name,
                    course_code,
                    instructors,
                    start_date,
                    end_date,
                });
            }
        }
        Ok(out)
    }

    pub async fn fetch_course_detail(&self, course_id: i64) -> Result<Value, ApiError> {
        let url = format!("{}/api/courses/{course_id}", self.base_url);
        self.get_json(&url).await
    }

    pub async fn fetch_course_rollcalls(&self, course_id: i64) -> Result<Value, ApiError> {
        let url = format!("{}/api/courses/{course_id}/rollcalls", self.base_url);
        self.get_json(&url).await
    }

    pub async fn fetch_course_ongoing_rollcalls(&self, course_id: i64) -> Result<Value, ApiError> {
        let url = format!(
            "{}/api/course/{course_id}/student-onprogress-rollcalls",
            self.base_url
        );
        self.get_json(&url).await
    }

    pub async fn fetch_rollcall_detail(&self, rollcall_id: i64) -> Result<Value, ApiError> {
        let url = format!("{}/api/rollcall/{rollcall_id}", self.base_url);
        self.get_json(&url).await
    }

    pub async fn fetch_rollcall_position(&self, rollcall_id: i64) -> Result<Option<RollcallPosition>, ApiError> {
        let url = format!("{}/api/rollcall/{rollcall_id}/position", self.base_url);
        let val = self.get_json(&url).await?;
        Ok(extract_position(&val))
    }

    pub async fn fetch_user_profile(&self) -> Result<UserProfile, ApiError> {
        let me_url = format!("{}/api/users/me", self.base_url);
        let val = match self.get_json(&me_url).await {
            Ok(v) => v,
            Err(ApiError::Unauthorized(m)) => return Err(ApiError::Unauthorized(m)),
            Err(_) => {
                let profile_url = format!("{}/api/profile", self.base_url);
                self.get_json(&profile_url).await?
            }
        };
        let obj = val.get("user").unwrap_or(&val);
        let id = obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let name = obj
            .get("name")
            .or_else(|| obj.get("nickname"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let user_no = obj
            .get("user_no")
            .or_else(|| obj.get("username"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok(UserProfile { id, name, user_no })
    }

    pub async fn fetch_rollcalls(&self) -> Result<Vec<RollcallSummary>, ApiError> {
        let url = format!("{}/api/radar/rollcalls?api_version=1.1.0", self.base_url);
        let payload = self.get_json(&url).await?;
        let items = payload
            .get("rollcalls")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let rollcall_id = item
                .get("rollcall_id")
                .or_else(|| item.get("id"))
                .and_then(|v| v.as_i64())
                .unwrap_or_default();
            if rollcall_id == 0 {
                continue;
            }
            let course_id = item.get("course_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let course_title = item
                .get("course_title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let source = item
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let status = item
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let is_radar = item.get("is_radar").and_then(|v| v.as_bool()).unwrap_or(false)
                || source == "radar";
            let is_number = item.get("is_number").and_then(|v| v.as_bool()).unwrap_or(false)
                || source == "number";
            let is_qr = item.get("is_qr").and_then(|v| v.as_bool()).unwrap_or(false)
                || source == "qr";

            out.push(RollcallSummary {
                rollcall_id,
                course_id,
                course_title,
                title,
                source,
                status,
                is_radar,
                is_number,
                is_qr,
            });
        }
        Ok(out)
    }

    pub async fn fetch_student_rollcalls(&self, rollcall_id: i64) -> Result<Value, ApiError> {
        let url = format!("{}/api/rollcall/{rollcall_id}/student_rollcalls", self.base_url);
        self.get_json(&url).await
    }

    pub async fn answer_number_rollcall(
        &self,
        rollcall_id: i64,
        device_id: &str,
        number_code: &str,
    ) -> Result<AnswerOutcome, ApiError> {
        let url = format!(
            "{}/api/rollcall/{rollcall_id}/answer_number_rollcall",
            self.base_url
        );
        let body = serde_json::json!({
            "deviceId": device_id,
            "numberCode": number_code,
        });
        self.put_json(&url, &body).await
    }

    pub async fn answer_radar_empty(&self, rollcall_id: i64) -> Result<AnswerOutcome, ApiError> {
        let url = format!("{}/api/rollcall/{rollcall_id}/answer", self.base_url);
        self.put_json(&url, &serde_json::json!({})).await
    }

    pub async fn answer_radar_coords(
        &self,
        rollcall_id: i64,
        device_id: &str,
        latitude: f64,
        longitude: f64,
    ) -> Result<AnswerOutcome, ApiError> {
        let url = format!(
            "{}/api/rollcall/{rollcall_id}/answer?api_version=1.76",
            self.base_url
        );
        let body = serde_json::json!({
            "deviceId": device_id,
            "latitude": latitude,
            "longitude": longitude,
            "accuracy": 60,
            "speed": null,
            "heading": null,
            "altitude": 0,
            "altitudeAccuracy": null,
        });
        self.put_json(&url, &body).await
    }

    pub async fn answer_qr_rollcall(
        &self,
        rollcall_id: i64,
        device_id: &str,
        data: &str,
    ) -> Result<AnswerOutcome, ApiError> {
        let url = format!(
            "{}/api/rollcall/{rollcall_id}/answer_qr_rollcall",
            self.base_url
        );
        let body = serde_json::json!({
            "data": data,
            "deviceId": device_id,
        });
        self.put_json(&url, &body).await
    }

    async fn put_json(&self, url: &str, payload: &Value) -> Result<AnswerOutcome, ApiError> {
        let resp = self
            .client
            .put(url)
            .json(payload)
            .send()
            .await
            .map_err(|e| ApiError::Transport(e.to_string()))?;

        let final_url = resp.url().to_string();
        let status = resp.status();
        let code = status.as_u16();
        if code == 401 || code == 403 || final_url.to_lowercase().contains("login") {
            return Err(ApiError::Unauthorized(
                "Cookie 已過期或導向登入頁".to_string(),
            ));
        }

        let body = resp
            .text()
            .await
            .map_err(|e| ApiError::Transport(e.to_string()))?;

        Ok(AnswerOutcome {
            accepted: status.is_success(),
            status_code: code,
            body,
        })
    }

    async fn get_json(&self, url: &str) -> Result<Value, ApiError> {
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| ApiError::Transport(e.to_string()))?;

        let final_url = resp.url().to_string();
        let status = resp.status();
        if status.as_u16() == 401 || final_url.to_lowercase().contains("login") {
            return Err(ApiError::Unauthorized(
                "Cookie 已過期或導向登入頁".to_string(),
            ));
        }

        let body = resp
            .text()
            .await
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        if !status.is_success() {
            let preview: String = body.chars().take(200).collect();
            return Err(ApiError::UnexpectedResponse(format!(
                "HTTP {}: {}",
                status.as_u16(),
                preview
            )));
        }

        serde_json::from_str::<Value>(&body).map_err(|e| {
            let preview: String = body.chars().take(200).collect();
            ApiError::UnexpectedResponse(format!("Invalid JSON ({e}): {preview}"))
        })
    }
}

fn extract_position(val: &Value) -> Option<RollcallPosition> {
    let candidates = [Some(val), val.get("position"), val.get("data")];
    for cand in candidates.into_iter().flatten() {
        let lat = cand
            .get("latitude")
            .or_else(|| cand.get("lat"))
            .and_then(value_to_f64);
        let lon = cand
            .get("longitude")
            .or_else(|| cand.get("lon"))
            .or_else(|| cand.get("lng"))
            .and_then(value_to_f64);
        if let (Some(latitude), Some(longitude)) = (lat, lon) {
            return Some(RollcallPosition {
                latitude,
                longitude,
            });
        }
    }
    None
}

fn value_to_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::get, Json, Router};
    use serde_json::json;
    use tokio::net::TcpListener;

    async fn spawn_mock_server() -> String {
        let app = Router::new()
            .route(
                "/api/current-semester-info",
                get(|| async { Json(json!({ "current_semester": { "name": "114-1" } })) }),
            )
            .route(
                "/api/my-courses",
                get(|| async {
                    Json(json!({
                        "courses": [
                            { "id": 101, "name": "演算法", "course_code": "CS301" }
                        ]
                    }))
                }),
            )
            .route(
                "/api/radar/rollcalls",
                get(|| async {
                    Json(json!({
                        "rollcalls": [
                            {
                                "rollcall_id": 999,
                                "course_id": 101,
                                "course_title": "演算法",
                                "title": "第3週點名",
                                "source": "number",
                                "status": "in_progress",
                                "is_number": true
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/unauth/api/radar/rollcalls",
                get(|| async { StatusCode::UNAUTHORIZED }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn parses_semester_courses_and_rollcalls() {
        let base = spawn_mock_server().await;
        let client = TronClient::new(Client::new(), &base);

        let sem = client.fetch_current_semester().await.unwrap();
        assert_eq!(sem["current_semester"]["name"], "114-1");

        let courses = client.fetch_my_courses().await.unwrap();
        assert_eq!(courses.len(), 1);
        assert_eq!(courses[0].name, "演算法");

        let rollcalls = client.fetch_rollcalls().await.unwrap();
        assert_eq!(rollcalls.len(), 1);
        assert_eq!(rollcalls[0].rollcall_id, 999);
        assert!(rollcalls[0].is_number);
    }

    #[tokio::test]
    async fn detects_401_unauthorized() {
        let base = spawn_mock_server().await;
        let client = TronClient::new(Client::new(), format!("{base}/unauth"));
        let err = client.fetch_rollcalls().await.unwrap_err();
        assert!(matches!(err, ApiError::Unauthorized(_)));
    }
}
