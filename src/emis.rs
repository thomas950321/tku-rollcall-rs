use anyhow::{anyhow, Context, Result};
use regex::Regex;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use reqwest::Client;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

const NEAI_LOGIN_URL: &str =
    "https://sso.tku.edu.tw/NEAI/logineb.jsp?myurl=https://sso.tku.edu.tw/aissinfo/emis/";
const NEAI_VALIDATE_URL: &str = "https://sso.tku.edu.tw/NEAI/ImageValidate";
const EMIS_INIT_URL: &str = "https://sso.tku.edu.tw/aissinfo/emis/";
const EMIS_STATUS_INIT_URL: &str = "https://sso.tku.edu.tw/aissinfo/emis/tmw0011.aspx";
const EMIS_STATUS_URL: &str = "https://sso.tku.edu.tw/aissinfo/emis/TMW_Status.aspx";
const EMIS_MENU_URL: &str = "https://sso.tku.edu.tw/aissinfo/emis/TMW0040.aspx";
const EMIS_TIMETABLE_URL: &str = "https://sso.tku.edu.tw/aissinfo/emis/TMWC090.aspx";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleSlot {
    pub id: String,
    pub course_name: String,
    pub weekday: u8, // 1 = Mon .. 7 = Sun
    pub start_time: String,
    pub end_time: String,
    pub period_label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
struct ViewStateForm {
    fields: HashMap<String, String>,
    semester_options: Vec<String>,
}

pub async fn fetch_tku_emis_timetable(username: &str, password: &str) -> Result<(String, Vec<ScheduleSlot>)> {
    if username.trim().is_empty() || password.is_empty() {
        return Err(anyhow!("請先設定淡江學號與密碼"));
    }

    let jar = Arc::new(Jar::default());
    let mut default_headers = HeaderMap::new();
    default_headers.insert(USER_AGENT, HeaderValue::from_static(UA));
    let client = Client::builder()
        .cookie_provider(jar.clone())
        .default_headers(default_headers)
        .build()
        .context("failed to build EMIS HTTP client")?;

    // Stage 1: NEAI SSO Login
    let _ = client.get(NEAI_LOGIN_URL).send().await?.text().await?;
    let jsessionid = extract_neai_jsessionid(&jar)
        .ok_or_else(|| anyhow!("無法取得 NEAI JSESSIONID Cookie"))?;

    let mut img_headers = HeaderMap::new();
    img_headers.insert(REFERER, HeaderValue::from_static(NEAI_LOGIN_URL));
    let _ = client
        .get(NEAI_VALIDATE_URL)
        .headers(img_headers)
        .send()
        .await?
        .bytes()
        .await?;

    let mut ajax_headers = HeaderMap::new();
    ajax_headers.insert(ORIGIN, HeaderValue::from_static("https://sso.tku.edu.tw"));
    ajax_headers.insert(REFERER, HeaderValue::from_static(NEAI_LOGIN_URL));
    let vidcode = client
        .post(NEAI_VALIDATE_URL)
        .headers(ajax_headers)
        .form(&[("outType", "2")])
        .send()
        .await?
        .text()
        .await?
        .trim()
        .to_string();
    if vidcode.is_empty() {
        return Err(anyhow!("ImageValidate 未回傳驗證碼"));
    }

    let login_post_url = format!(
        "https://sso.tku.edu.tw/NEAI/login2.do;jsessionid={}?action=EAI",
        jsessionid
    );
    let _ = client
        .post(&login_post_url)
        .form(&[
            ("myurl", "https://sso.tku.edu.tw/aissinfo/emis/"),
            ("ln", "zh_TW"),
            ("embed", "No"),
            ("vkb", "No"),
            ("logintype", "logineb"),
            ("username", username.trim()),
            ("password", password),
            ("vidcode", &vidcode),
            ("loginbtn", "登入"),
        ])
        .send()
        .await?
        .text()
        .await?;

    let eaido_url = format!(
        "https://sso.tku.edu.tw/NEAI/eaido.jsp?am-eai-user-id={}&am-eai-redir-url=https://sso.tku.edu.tw/aissinfo/emis/",
        username.trim()
    );
    let _ = client.get(&eaido_url).send().await?.text().await?;

    // Stage 2: EMIS ASP.NET Session Init
    let _ = client.get(EMIS_INIT_URL).send().await?.text().await?;
    let _ = client.get(EMIS_STATUS_INIT_URL).send().await?.text().await?;

    let mut menu_headers = HeaderMap::new();
    menu_headers.insert(REFERER, HeaderValue::from_static(EMIS_STATUS_URL));
    let menu_resp = client.get(EMIS_MENU_URL).headers(menu_headers).send().await?;
    if !menu_resp.status().is_success() {
        return Err(anyhow!("EMIS 選單初始化失敗 (HTTP {})", menu_resp.status()));
    }
    let menu_html = menu_resp.text().await?;
    if menu_html.contains("TMW_overtime") {
        return Err(anyhow!("EMIS Session 初始化逾時或帳密錯誤"));
    }

    // Stage 3: TMWC090.aspx GET -> ViewState -> POST
    let mut tt_get_headers = HeaderMap::new();
    tt_get_headers.insert(REFERER, HeaderValue::from_static(EMIS_MENU_URL));
    let tt_get_html = client
        .get(EMIS_TIMETABLE_URL)
        .headers(tt_get_headers)
        .send()
        .await?
        .text()
        .await?;

    let vs_form = extract_viewstate_form(&tt_get_html)?;
    let semester = vs_form
        .semester_options
        .iter()
        .max_by_key(|s| s.parse::<u32>().unwrap_or(0))
        .cloned()
        .unwrap_or_else(|| "1151".to_string());

    let mut post_fields = vs_form.fields;
    post_fields.insert("DropDownList1".to_string(), semester.clone());
    post_fields.insert("Button1".to_string(), "開始查詢".to_string());

    let mut tt_post_headers = HeaderMap::new();
    tt_post_headers.insert(REFERER, HeaderValue::from_static(EMIS_TIMETABLE_URL));
    tt_post_headers.insert(ORIGIN, HeaderValue::from_static("https://sso.tku.edu.tw"));
    let tt_post_html = client
        .post(EMIS_TIMETABLE_URL)
        .headers(tt_post_headers)
        .form(&post_fields)
        .send()
        .await?
        .text()
        .await?;

    if tt_post_html.contains("TMW_overtime") {
        return Err(anyhow!("EMIS 查詢課表時被導向逾時頁"));
    }

    let slots = parse_tmwc090_timetable(&tt_post_html);
    if slots.is_empty() {
        let doc = Html::parse_document(&tt_post_html);
        let tr_sel = Selector::parse("tr").expect("valid tr");
        let td_sel = Selector::parse("th, td").expect("valid td");
        let sample_rows: Vec<String> = doc
            .select(&tr_sel)
            .take(12)
            .map(|r| {
                r.select(&td_sel)
                    .map(|c| normalize_cell_text(&c.text().collect::<Vec<_>>().join(" ")))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect();
        tracing::warn!("TMWC090 parsed 0 slots (html len={}). Sample rows: {:#?}", tt_post_html.len(), sample_rows);
    }
    Ok((semester, slots))
}

fn extract_neai_jsessionid(jar: &Jar) -> Option<String> {
    let url = Url::parse("https://sso.tku.edu.tw/NEAI/").ok()?;
    let cookies = jar.cookies(&url)?;
    let cookie_str = cookies.to_str().ok()?;
    for part in cookie_str.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.contains("JSESSIONID") && !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn extract_viewstate_form(html_text: &str) -> Result<ViewStateForm> {
    let doc = Html::parse_document(html_text);
    let input_sel = Selector::parse("input").expect("valid input selector");
    let option_sel = Selector::parse("select[name='DropDownList1'] option, select#DropDownList1 option")
        .expect("valid option selector");

    let mut fields = HashMap::new();
    for input in doc.select(&input_sel) {
        if let Some(name) = input.value().attr("name") {
            if matches!(
                name,
                "__VIEWSTATE" | "__VIEWSTATEGENERATOR" | "__EVENTVALIDATION"
            ) {
                let value = input.value().attr("value").unwrap_or("").to_string();
                fields.insert(name.to_string(), value);
            }
        }
    }

    if !fields.contains_key("__VIEWSTATE") {
        return Err(anyhow!("TMWC090.aspx 未找到 __VIEWSTATE，可能登入失敗"));
    }

    let mut semester_options = Vec::new();
    for opt in doc.select(&option_sel) {
        if let Some(val) = opt.value().attr("value") {
            let trimmed = val.trim();
            if trimmed.len() >= 3 && trimmed.chars().all(|c| c.is_ascii_digit()) {
                semester_options.push(trimmed.to_string());
            }
        }
    }

    Ok(ViewStateForm {
        fields,
        semester_options,
    })
}

pub fn parse_tmwc090_timetable(html_text: &str) -> Vec<ScheduleSlot> {
    let doc = Html::parse_document(html_text);
    let table_sel = Selector::parse("table").expect("valid table selector");
    let tr_sel = Selector::parse("tr").expect("valid tr selector");
    let cell_sel = Selector::parse("th, td").expect("valid cell selector");
    let time_re = Regex::new(r"(\d{1,2}:\d{2})\s*[~\-－]\s*(\d{1,2}:\d{2})").expect("valid regex");
    let period_re = Regex::new(r"(\d{1,2})").expect("valid regex");

    let mut raw_entries: Vec<(u8, u8, String, String, String)> = Vec::new();

    for table in doc.select(&table_sel) {
        let mut day_cols: Vec<(usize, u8)> = Vec::new();
        let mut period_col: Option<usize> = None;
        let mut time_col: Option<usize> = None;

        let rows: Vec<_> = table.select(&tr_sel).collect();
        if rows.len() < 2 {
            continue;
        }

        // Detect header row with weekdays
        let mut header_row_idx = None;
        for (r_idx, row) in rows.iter().enumerate() {
            let cells: Vec<String> = row
                .select(&cell_sel)
                .map(|c| normalize_cell_text(&c.text().collect::<Vec<_>>().join(" ")))
                .collect();
            let mut found_days = Vec::new();
            for (c_idx, text) in cells.iter().enumerate() {
                if let Some(d) = parse_weekday_header(text) {
                    found_days.push((c_idx, d));
                } else if period_col.is_none() && text.contains("節") {
                    period_col = Some(c_idx);
                } else if time_col.is_none() && text.contains("時間") {
                    time_col = Some(c_idx);
                }
            }
            if found_days.len() >= 5 {
                day_cols = found_days;
                header_row_idx = Some(r_idx);
                break;
            }
        }

        let Some(h_idx) = header_row_idx else {
            continue;
        };

        for row in rows.iter().skip(h_idx + 1) {
            let cells: Vec<String> = row
                .select(&cell_sel)
                .map(|c| normalize_cell_text(&c.text().collect::<Vec<_>>().join("\n")))
                .collect();
            if cells.is_empty() {
                continue;
            }

            let p_idx = period_col.unwrap_or(0);
            let p_text = cells.get(p_idx).map(String::as_str).unwrap_or("");
            let Some(period_num) = parse_period_number(p_text, &period_re) else {
                continue;
            };

            let (mut start_t, mut end_t) = default_period_times(period_num);
            if let Some(tc) = time_col.and_then(|idx| cells.get(idx)) {
                if let Some(caps) = time_re.captures(tc) {
                    start_t = pad_hhmm(&caps[1]);
                    end_t = pad_hhmm(&caps[2]);
                }
            } else if let Some(caps) = time_re.captures(p_text) {
                start_t = pad_hhmm(&caps[1]);
                end_t = pad_hhmm(&caps[2]);
            }

            // TKU TMWC090 data rows have 8 cells: [period, Mon..Sun] (header has a nested table in cell 0)
            if cells.len() == 8 && p_idx == 0 && time_col.is_none() {
                for weekday in 1u8..=7u8 {
                    if let Some(cell_text) = cells.get(weekday as usize) {
                        let cleaned = normalize_course_cell(cell_text);
                        if !cleaned.is_empty() {
                            raw_entries.push((weekday, period_num, start_t.clone(), end_t.clone(), cleaned));
                        }
                    }
                }
            } else {
                for &(c_idx, weekday) in &day_cols {
                    let Some(cell_text) = cells.get(c_idx) else {
                        continue;
                    };
                    let cleaned = normalize_course_cell(cell_text);
                    if cleaned.is_empty() {
                        continue;
                    }
                    raw_entries.push((weekday, period_num, start_t.clone(), end_t.clone(), cleaned));
                }
            }
        }

        if !raw_entries.is_empty() {
            break;
        }
    }

    // Sort by weekday, then period, and merge consecutive periods of the same course
    raw_entries.sort_by_key(|e| (e.0, e.1));
    let mut merged: Vec<(u8, u8, u8, String, String, String)> = Vec::new();
    for (wd, p, st, et, name) in raw_entries {
        if let Some(last) = merged.last_mut() {
            if last.0 == wd && last.2 + 1 == p && last.5 == name {
                last.2 = p;
                last.4 = et;
                continue;
            }
        }
        merged.push((wd, p, p, st, et, name));
    }

    merged
        .into_iter()
        .map(|(weekday, p_start, p_end, start_time, end_time, course_name)| {
            let period_label = if p_start == p_end {
                format!("第{p_start}節")
            } else {
                format!("第{p_start}-{p_end}節")
            };
            let id = format!("{weekday}-{p_start}-{p_end}-{course_name}");
            ScheduleSlot {
                id,
                course_name,
                weekday,
                start_time,
                end_time,
                period_label,
                enabled: false,
            }
        })
        .collect()
}

fn parse_period_number(text: &str, period_re: &Regex) -> Option<u8> {
    let trimmed = text.trim();
    match trimmed {
        "一" => return Some(1),
        "二" => return Some(2),
        "三" => return Some(3),
        "四" => return Some(4),
        "五" => return Some(5),
        "六" => return Some(6),
        "七" => return Some(7),
        "八" => return Some(8),
        "九" => return Some(9),
        "十" => return Some(10),
        "十一" => return Some(11),
        "十二" => return Some(12),
        "十三" => return Some(13),
        "十四" => return Some(14),
        _ => {}
    }
    period_re
        .captures(trimmed)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u8>().ok())
        .filter(|&p| (1..=14).contains(&p))
}

fn parse_weekday_header(text: &str) -> Option<u8> {
    let t = text.trim();
    if t.contains("星期一") || t == "一" || t == "週一" {
        Some(1)
    } else if t.contains("星期二") || t == "二" || t == "週二" {
        Some(2)
    } else if t.contains("星期三") || t == "三" || t == "週三" {
        Some(3)
    } else if t.contains("星期四") || t == "四" || t == "週四" {
        Some(4)
    } else if t.contains("星期五") || t == "五" || t == "週五" {
        Some(5)
    } else if t.contains("星期六") || t == "六" || t == "週六" {
        Some(6)
    } else if t.contains("星期日") || t == "日" || t == "週日" {
        Some(7)
    } else {
        None
    }
}

fn normalize_cell_text(s: &str) -> String {
    s.replace('\u{a0}', " ")
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn normalize_course_cell(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "-" || trimmed == "—" {
        return String::new();
    }
    trimmed.to_string()
}

fn pad_hhmm(s: &str) -> String {
    if let Some((h, m)) = s.split_once(':') {
        format!("{:02}:{}", h.trim().parse::<u8>().unwrap_or(0), m.trim())
    } else {
        s.to_string()
    }
}

fn default_period_times(period: u8) -> (String, String) {
    let start_h = 7 + period;
    (format!("{start_h:02}:10"), format!("{:02}:00", start_h + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tmwc090_and_merges_consecutive_periods() {
        let html = r#"
        <html><body>
          <form>
            <input type="hidden" name="__VIEWSTATE" value="abc" />
            <select name="DropDownList1"><option value="1151">1151</option></select>
          </form>
          <table>
            <tr><th>節次</th><th>時間</th><th>星期一</th><th>星期二</th><th>星期三</th><th>星期四</th><th>星期五</th></tr>
            <tr><td>1</td><td>08:10~09:00</td><td>計算機概論<br>E301</td><td></td><td></td><td></td><td></td></tr>
            <tr><td>2</td><td>09:10~10:00</td><td>計算機概論<br>E301</td><td></td><td></td><td>工程數學<br>B702</td><td></td></tr>
          </table>
        </body></html>
        "#;

        let vs = extract_viewstate_form(html).unwrap();
        assert_eq!(vs.semester_options, vec!["1151"]);

        let slots = parse_tmwc090_timetable(html);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].weekday, 1);
        assert_eq!(slots[0].start_time, "08:10");
        assert_eq!(slots[0].end_time, "10:00");
        assert_eq!(slots[0].period_label, "第1-2節");
        assert_eq!(slots[1].weekday, 4);
        assert_eq!(slots[1].start_time, "09:10");
        assert_eq!(slots[1].end_time, "10:00");
    }

    #[test]
    fn parses_real_tku_tmwc090_nested_header_and_chinese_periods() {
        let html = r#"
        <table>
          <tr>
            <th><table><tr><th>星 期</th><th>節次</th></tr></table></th>
            <th>一</th><th>二</th><th>三</th><th>四</th><th>五</th><th>六</th><th>日</th>
          </tr>
          <tr><td>一</td><td></td><td>資工一 計算機概論 陳映濃_E 231</td><td></td><td></td><td></td><td></td><td></td></tr>
          <tr><td>二</td><td></td><td>資工一 計算機概論 陳映濃_E 231</td><td>資工三 作業系統 陳映濃_E 509</td><td></td><td></td><td></td><td></td></tr>
        </table>
        "#;
        let slots = parse_tmwc090_timetable(html);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].weekday, 2);
        assert_eq!(slots[0].period_label, "第1-2節");
        assert_eq!(slots[0].start_time, "08:10");
        assert_eq!(slots[0].end_time, "10:00");
        assert_eq!(slots[1].weekday, 3);
        assert_eq!(slots[1].period_label, "第2節");
    }
}
