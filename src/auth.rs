use anyhow::{anyhow, Context, Result};
use regex::Regex;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, ORIGIN, REFERER, USER_AGENT};
use reqwest::{redirect::Policy, Client};
use scraper::{Html, Selector};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use url::Url;

pub const TKU_BASE_URL: &str = "https://iclass.tku.edu.tw";
pub const TKU_LOGIN_URL: &str = "https://iclass.tku.edu.tw/login?next=/iportal&locale=zh_TW";
pub const TKU_SSO_HOST: &str = "sso.tku.edu.tw";
const TKU_SSO_LOGIN_FORM_PREFIX: &str = "https://sso.tku.edu.tw/NEAI/logineb.jsp?myurl=";
const HTML_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const LANG_ACCEPT: &str = "zh-TW,zh;q=0.9,en-US;q=0.8,en;q=0.7";
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct LoginForm {
    pub action_url: String,
    pub fields: HashMap<String, String>,
    pub username_field: String,
    pub password_field: String,
}

#[derive(Clone)]
pub struct TkuSession {
    pub jar: Arc<Jar>,
    pub client: Client,
    pub no_redirect_client: Client,
    pub base_url: String,
}

impl TkuSession {
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        let jar = Arc::new(Jar::default());
        let mut default_headers = HeaderMap::new();
        default_headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = Client::builder()
            .cookie_provider(jar.clone())
            .default_headers(default_headers.clone())
            .build()
            .context("failed to build reqwest client")?;
        let no_redirect_client = Client::builder()
            .cookie_provider(jar.clone())
            .default_headers(default_headers)
            .redirect(Policy::none())
            .build()
            .context("failed to build reqwest no-redirect client")?;

        Ok(Self {
            jar,
            client,
            no_redirect_client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        })
    }

    pub fn apply_manual_cookie(&self, cookie_header: &str) -> Result<bool> {
        let url = Url::parse(&self.base_url).context("invalid base_url")?;
        let mut applied = false;
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() || !trimmed.contains('=') {
                continue;
            }
            self.jar.add_cookie_str(trimmed, &url);
            applied = true;
        }
        Ok(applied && self.has_session_cookie())
    }

    pub fn has_session_cookie(&self) -> bool {
        self.export_cookie_header()
            .map(|s| {
                s.split(';').any(|kv| {
                    let trimmed = kv.trim();
                    trimmed.starts_with("session=") && trimmed != "session="
                })
            })
            .unwrap_or(false)
    }

    pub fn invalidate_session_cookie(&self) {
        if let Ok(url) = Url::parse(&self.base_url) {
            self.jar
                .add_cookie_str("session=; Path=/; Max-Age=0", &url);
        }
    }

    pub fn export_cookie_header(&self) -> Option<String> {
        let url = Url::parse(&self.base_url).ok()?;
        let cookies = self.jar.cookies(&url)?;
        let cookie_str = cookies.to_str().ok()?;
        let trimmed = cookie_str.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    pub async fn login_tku_sso(&self, username: &str, password: &str) -> Result<()> {
        if username.trim().is_empty() || password.is_empty() {
            return Err(anyhow!("帳號或密碼為空"));
        }

        let resp = self
            .client
            .get(TKU_LOGIN_URL)
            .send()
            .await
            .context("GET TKU login page failed")?;
        let current_url = resp.url().to_string();
        let html_text = resp.text().await.unwrap_or_default();

        let form = match extract_login_form(&html_text, &current_url) {
            Ok(f) => f,
            Err(err) => {
                if !html_text.contains("redirectLoginPage") && !html_text.contains("logineb.jsp") {
                    return Err(err);
                }
                let sso_root = Url::parse("https://sso.tku.edu.tw/")?;
                self.jar.add_cookie_str("IV_JCT=%2FNEAI; Path=/", &sso_root);

                let form_url = format!("{TKU_SSO_LOGIN_FORM_PREFIX}{current_url}");
                let mut form_html = self.get_with_headers(&form_url, sso_form_headers()).await?;
                let mut extracted = extract_login_form(&form_html, &form_url)?;
                if extracted.action_url.contains(";jsessionid=") {
                    form_html = self.get_with_headers(&form_url, sso_form_headers()).await?;
                    extracted = extract_login_form(&form_html, &form_url)?;
                }
                extracted
            }
        };

        let mut fields = form.fields.clone();
        if fields.get("vidcode").map(|v| v.is_empty()).unwrap_or(false) {
            let code = self.fetch_tku_image_validate_code(&form.action_url).await?;
            fields.insert("vidcode".to_string(), code);
        }
        fields.insert(form.username_field, username.to_string());
        fields.insert(form.password_field, password.to_string());

        let action_host = Url::parse(&form.action_url)
            .ok()
            .and_then(|u| u.host_str().map(|s| s.to_string()));
        let is_tku_sso_action = action_host.as_deref() == Some(TKU_SSO_HOST);

        let (post_html, post_url) = if is_tku_sso_action {
            let resp = self
                .no_redirect_client
                .post(&form.action_url)
                .headers(sso_submit_headers())
                .form(&fields)
                .send()
                .await
                .context("POST TKU SSO submit failed")?;
            let status = resp.status();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let mut url = resp.url().to_string();
            let mut body = resp.text().await.unwrap_or_default();

            if status.is_redirection() {
                if let Some(loc) = location {
                    let next = Url::parse(&url)
                        .and_then(|u| u.join(&loc))
                        .map(|u| u.to_string())
                        .unwrap_or(loc);
                    (body, url) = self.follow_http_redirects(&next, &url).await?;
                }
            }
            let final_url = self.follow_html_redirects(&body, &url, 10).await?;
            (body, final_url)
        } else {
            let resp = self
                .client
                .post(&form.action_url)
                .form(&fields)
                .send()
                .await
                .context("POST login submit failed")?;
            let url = resp.url().to_string();
            let body = resp.text().await.unwrap_or_default();
            (body, url)
        };

        let _ = post_html;
        if !self.has_session_cookie() {
            if post_url.to_lowercase().contains("login") {
                return Err(anyhow!("TKU 登入失敗，請檢查帳號密碼或驗證流程"));
            }
            return Err(anyhow!("TKU Fast SSO 未取得有效的 iClass session cookie"));
        }

        Ok(())
    }

    async fn get_with_headers(&self, url: &str, headers: HeaderMap) -> Result<String> {
        let resp = self
            .client
            .get(url)
            .headers(headers)
            .send()
            .await
            .with_context(|| format!("GET {url} failed"))?;
        Ok(resp.text().await.unwrap_or_default())
    }

    async fn fetch_tku_image_validate_code(&self, form_url: &str) -> Result<String> {
        let base = Url::parse(form_url).context("invalid form action URL")?;
        let validate_url = base
            .join("ImageValidate")
            .context("failed to join ImageValidate")?
            .to_string();

        let _ = self
            .client
            .get(&validate_url)
            .headers(sso_image_headers())
            .send()
            .await?;

        let _ = self
            .client
            .post(&validate_url)
            .headers(sso_ajax_headers())
            .form(&[("outType", "1")])
            .send()
            .await?;

        let resp = self
            .client
            .post(&validate_url)
            .headers(sso_ajax_headers())
            .form(&[("outType", "2")])
            .send()
            .await
            .context("POST ImageValidate outType=2 failed")?;

        if !resp.status().is_success() {
            return Err(anyhow!("TKU SSO ImageValidate HTTP {}", resp.status()));
        }
        let code = resp.text().await.unwrap_or_default().trim().to_string();
        if code.is_empty() {
            return Err(anyhow!("TKU SSO ImageValidate 未回傳驗證碼"));
        }
        Ok(code)
    }

    async fn follow_http_redirects(&self, initial_url: &str, initial_referer: &str) -> Result<(String, String)> {
        let mut target = initial_url.to_string();
        let mut referer = initial_referer.to_string();
        for _ in 0..10 {
            let mut headers = navigation_headers();
            if let Ok(val) = HeaderValue::from_str(&referer) {
                headers.insert(REFERER, val);
            }
            let resp = self
                .no_redirect_client
                .get(&target)
                .headers(headers)
                .send()
                .await?;
            let status = resp.status();
            let resp_url = resp.url().to_string();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = resp.text().await.unwrap_or_default();

            if status.is_redirection() {
                if let Some(loc) = location {
                    referer = resp_url.clone();
                    target = Url::parse(&resp_url)
                        .and_then(|u| u.join(&loc))
                        .map(|u| u.to_string())
                        .unwrap_or(loc);
                    continue;
                }
            }
            return Ok((body, resp_url));
        }
        Ok((String::new(), target))
    }

    async fn follow_html_redirects(&self, initial_html: &str, base_url: &str, max_hops: usize) -> Result<String> {
        let mut html = initial_html.to_string();
        let mut current = base_url.to_string();
        for _ in 0..max_hops {
            let Some(next_url) = extract_html_redirect(&html, &current) else {
                break;
            };
            let (next_html, next_final) = self.follow_http_redirects(&next_url, &current).await?;
            html = next_html;
            current = next_final;
        }
        Ok(current)
    }
}

pub fn extract_login_form(html_text: &str, base_url: &str) -> Result<LoginForm> {
    let doc = Html::parse_document(html_text);
    let form_sel = Selector::parse("form").expect("valid form selector");
    let input_sel = Selector::parse("input").expect("valid input selector");
    let base = Url::parse(base_url).context("invalid base URL for form extraction")?;

    let mut candidate_forms: Vec<_> = doc.select(&form_sel).collect();
    candidate_forms.sort_by_key(|f| {
        let is_horizontal = f
            .value()
            .attr("class")
            .map(|c| c.contains("form-horizontal"))
            .unwrap_or(false);
        !is_horizontal
    });

    for form in candidate_forms {
        let Some(action) = form.value().attr("action") else {
            continue;
        };
        let action_url = base
            .join(action)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| action.to_string());
        let mut fields = HashMap::new();
        for input in form.select(&input_sel) {
            if let Some(name) = input.value().attr("name") {
                let value = input.value().attr("value").unwrap_or("").to_string();
                fields.insert(name.to_string(), value);
            }
        }
        return Ok(LoginForm {
            action_url,
            fields,
            username_field: "username".to_string(),
            password_field: "password".to_string(),
        });
    }

    Err(anyhow!("找不到登入表單的 action URL，可能網站結構已更改"))
}

pub fn extract_html_redirect(html_text: &str, base_url: &str) -> Option<String> {
    static RE_LOC: OnceLock<Regex> = OnceLock::new();
    static RE_REPLACE: OnceLock<Regex> = OnceLock::new();
    static RE_META: OnceLock<Regex> = OnceLock::new();

    let re_loc = RE_LOC.get_or_init(|| {
        Regex::new(r#"(?is)(?:window|document)\.location(?:\.href)?\s*=\s*['"]([^'"]+)['"]"#)
            .expect("valid regex")
    });
    let re_replace = RE_REPLACE.get_or_init(|| {
        Regex::new(r#"(?is)(?:window|document)\.location\.replace\(\s*['"]([^'"]+)['"]\s*\)"#)
            .expect("valid regex")
    });
    let re_meta = RE_META.get_or_init(|| {
        Regex::new(r#"(?is)<meta\b[^>]*http-equiv\s*=\s*['"]refresh['"][^>]*content\s*=\s*['"][^'"]*url=([^'"]+)['"]"#)
            .expect("valid regex")
    });

    let base = Url::parse(base_url).ok()?;
    for re in [re_loc, re_replace, re_meta] {
        if let Some(caps) = re.captures(html_text) {
            if let Some(m) = caps.get(1) {
                let raw = m.as_str().trim().replace("&amp;", "&");
                if let Ok(joined) = base.join(&raw) {
                    return Some(joined.to_string());
                }
            }
        }
    }
    None
}

fn sso_form_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(ACCEPT, HeaderValue::from_static(HTML_ACCEPT));
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(LANG_ACCEPT));
    h.insert(REFERER, HeaderValue::from_static(TKU_LOGIN_URL));
    h
}

fn sso_image_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        ACCEPT,
        HeaderValue::from_static("image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"),
    );
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(LANG_ACCEPT));
    if let Ok(v) = HeaderValue::from_str(&format!("{TKU_SSO_LOGIN_FORM_PREFIX}{TKU_LOGIN_URL}")) {
        h.insert(REFERER, v);
    }
    h
}

fn sso_ajax_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(ACCEPT, HeaderValue::from_static("text/plain, */*; q=0.01"));
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(LANG_ACCEPT));
    h.insert(ORIGIN, HeaderValue::from_static("https://sso.tku.edu.tw"));
    h.insert("X-Requested-With", HeaderValue::from_static("XMLHttpRequest"));
    if let Ok(v) = HeaderValue::from_str(&format!("{TKU_SSO_LOGIN_FORM_PREFIX}{TKU_LOGIN_URL}")) {
        h.insert(REFERER, v);
    }
    h
}

fn sso_submit_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(ACCEPT, HeaderValue::from_static(HTML_ACCEPT));
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(LANG_ACCEPT));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=0"));
    h.insert(ORIGIN, HeaderValue::from_static("https://sso.tku.edu.tw"));
    if let Ok(v) = HeaderValue::from_str(&format!("{TKU_SSO_LOGIN_FORM_PREFIX}{TKU_LOGIN_URL}")) {
        h.insert(REFERER, v);
    }
    h
}

fn navigation_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(ACCEPT, HeaderValue::from_static(HTML_ACCEPT));
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(LANG_ACCEPT));
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_form_and_hidden_fields() {
        let html = r#"
            <html><body>
              <form class="form-horizontal" action="/NEAI/login.do" method="post">
                <input type="hidden" name="vidcode" value="" />
                <input type="hidden" name="myurl" value="https://iclass.tku.edu.tw/iportal" />
              </form>
            </body></html>
        "#;
        let form = extract_login_form(html, "https://sso.tku.edu.tw/NEAI/logineb.jsp").unwrap();
        assert_eq!(form.action_url, "https://sso.tku.edu.tw/NEAI/login.do");
        assert_eq!(form.fields.get("vidcode").map(String::as_str), Some(""));
        assert_eq!(
            form.fields.get("myurl").map(String::as_str),
            Some("https://iclass.tku.edu.tw/iportal")
        );
    }

    #[test]
    fn extracts_script_and_meta_redirects() {
        let js_html = r#"<script>window.location.href = "https://iclass.tku.edu.tw/iportal?ticket=123";</script>"#;
        assert_eq!(
            extract_html_redirect(js_html, "https://sso.tku.edu.tw/").as_deref(),
            Some("https://iclass.tku.edu.tw/iportal?ticket=123")
        );

        let meta_html = r#"<meta http-equiv="refresh" content="0;url=/login?next=/iportal&amp;ok=1">"#;
        assert_eq!(
            extract_html_redirect(meta_html, "https://iclass.tku.edu.tw/").as_deref(),
            Some("https://iclass.tku.edu.tw/login?next=/iportal&ok=1")
        );
    }

    #[test]
    fn invalidates_expired_session_cookie() {
        let sess = TkuSession::new(TKU_BASE_URL).unwrap();
        assert!(sess.apply_manual_cookie("session=abc123; Path=/").unwrap());
        assert!(sess.has_session_cookie());
        sess.invalidate_session_cookie();
        assert!(!sess.has_session_cookie());
    }
}
