use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use url::Url;

const TEXT_ESCAPE: char = '\x1e';
const TILDE_ESCAPE: char = '\x1f';
const TYPE_PREFIX: char = '\x1a';
const NUMBER_PREFIX: char = '\x10';

const QR_KEYS: &[&str] = &[
    "courseId",
    "activityId",
    "activityType",
    "data",
    "rollcallId",
    "groupSetId",
    "accessCode",
    "action",
    "enableGroupRollcall",
    "createUser",
    "joinCourse",
];

const QR_TYPE_KEYS: &[&str] = &["classroom-exam", "feedback", "vote"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrParsed {
    pub rollcall_id: i64,
    pub data: String,
    pub raw: String,
}

pub fn decode_qr_image_bytes(bytes: &[u8]) -> Result<String> {
    let img = image::load_from_memory(bytes)
        .context("無法讀取圖片格式（支援 PNG / JPEG / WebP）")?
        .to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let grids = prepared.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
    }
    Err(anyhow!("圖片中未偵測到可辨識的 QR Code"))
}

pub fn parse_qr_payload(raw: &str) -> Result<QrParsed> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(anyhow!("QR 內容為空"));
    }

    let fields = if let Ok(url) = Url::parse(text) {
        if url.path() != "/j" && url.path() != "/scanner-jumper" {
            return Err(anyhow!("非 TronClass QR 網址: {}", url.path()));
        }
        extract_query_fields(&url)?
    } else if text.starts_with("/j?") || text.starts_with("/scanner-jumper?") {
        let joined = Url::parse(&format!("https://iclass.tku.edu.tw{text}"))?;
        extract_query_fields(&joined)?
    } else if text.starts_with('?') || text.starts_with("_p=") || text.starts_with("p=") {
        let q = text.trim_start_matches('?');
        let joined = Url::parse(&format!("https://iclass.tku.edu.tw/j?{q}"))?;
        extract_query_fields(&joined)?
    } else if text.starts_with('{') && text.ends_with('}') {
        parse_json_fields(text)?
    } else {
        parse_compact_payload(text)
    };

    let rollcall_id_str = fields
        .get("rollcallId")
        .or_else(|| fields.get("rollcall_id"))
        .or_else(|| fields.get("rollcallID"))
        .and_then(|v| match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
        .ok_or_else(|| anyhow!("QR 內容缺少 rollcallId"))?;

    let rollcall_id: i64 = rollcall_id_str
        .trim()
        .parse()
        .context("rollcallId 不是有效數字")?;

    let data = fields
        .get("data")
        .and_then(|v| match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .ok_or_else(|| anyhow!("QR 內容缺少 data token"))?;

    Ok(QrParsed {
        rollcall_id,
        data,
        raw: text.to_string(),
    })
}

fn extract_query_fields(url: &Url) -> Result<HashMap<String, Value>> {
    for (k, v) in url.query_pairs() {
        if k == "_p" {
            return parse_json_fields(&v);
        }
        if k == "p" {
            return Ok(parse_compact_payload(&v));
        }
    }
    Err(anyhow!("QR 網址缺少 _p 或 p 參數"))
}

fn parse_json_fields(raw: &str) -> Result<HashMap<String, Value>> {
    let val: Value = serde_json::from_str(raw).context("QR JSON 解析失敗")?;
    let obj = val
        .as_object()
        .ok_or_else(|| anyhow!("QR JSON 必須是物件"))?;
    Ok(obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

pub fn parse_compact_payload(payload: &str) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    for part in payload.split('!').filter(|s| !s.is_empty()) {
        let Some((key_code, value)) = part.split_once('~') else {
            continue;
        };
        let key = usize::from_str_radix(key_code, 36)
            .ok()
            .and_then(|idx| QR_KEYS.get(idx).copied())
            .unwrap_or(key_code)
            .to_string();
        map.insert(key, decode_compact_value(value));
    }
    map
}

fn decode_compact_value(value: &str) -> Value {
    if let Some(rest) = value.strip_prefix(TYPE_PREFIX) {
        return match rest {
            "1" => Value::Bool(true),
            "0" => Value::Bool(false),
            other => {
                if let Ok(idx) = usize::from_str_radix(other, 36) {
                    if idx >= 2 {
                        if let Some(t) = QR_TYPE_KEYS.get(idx - 2) {
                            return Value::String((*t).to_string());
                        }
                    }
                }
                Value::String(value.to_string())
            }
        };
    }

    if let Some(rest) = value.strip_prefix(NUMBER_PREFIX) {
        let parts: Vec<&str> = rest.split('.').filter(|s| !s.is_empty()).collect();
        let nums: Option<Vec<i64>> = parts
            .iter()
            .map(|p| i64::from_str_radix(p, 36).ok())
            .collect();
        if let Some(nums) = nums {
            if nums.len() > 1 {
                if let Ok(f) = format!("{}.{}", nums[0], nums[1]).parse::<f64>() {
                    if let Some(num) = serde_json::Number::from_f64(f) {
                        return Value::Number(num);
                    }
                }
            } else if let Some(&n) = nums.first() {
                return Value::Number(n.into());
            }
        }
        return Value::String(value.to_string());
    }

    let decoded = value
        .replace(TILDE_ESCAPE, "~")
        .replace(TEXT_ESCAPE, "!");
    Value::String(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_url_qr_payload() {
        let raw = r#"https://iclass.tku.edu.tw/j?_p={"rollcallId":12345,"data":"abc-token"}"#;
        let parsed = parse_qr_payload(raw).unwrap();
        assert_eq!(parsed.rollcall_id, 12345);
        assert_eq!(parsed.data, "abc-token");
    }

    #[test]
    fn parses_compact_qr_payload() {
        // index 4 = rollcallId, index 3 = data
        // 12345 in base36 = 9ix
        let raw = format!("https://iclass.tku.edu.tw/j?p=4~{}9ix!3~tok123", NUMBER_PREFIX);
        let parsed = parse_qr_payload(&raw).unwrap();
        assert_eq!(parsed.rollcall_id, 12345);
        assert_eq!(parsed.data, "tok123");
    }
}
