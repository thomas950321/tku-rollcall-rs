<div align="center">

# tku-rollcall-rs

**淡江大學 iClass（TKU TronClass）自動點名服務：單一 Rust 執行檔與手機網頁控制台**

![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
![Version](https://img.shields.io/badge/Version-0.1.0-informational.svg)
![TLS](https://img.shields.io/badge/TLS-rustls-blue.svg)

</div>

---

## 專案簡介

`tku-rollcall-rs` 是專為淡江大學 iClass（TronClass）設計的輕量級自動點名服務。它將背景輪詢監控、數字／雷達／QR Code 簽到、EMIS 課表同步與行動端網頁控制台打包為單一執行檔，無須依賴 Python 環境、瀏覽器外掛、OpenSSL 或 OpenCV，即可在本機或 Linux 伺服器長期穩定運行。

## 核心能力

- **背景自動監控與多模式簽到**：依設定週期輪詢進行中的點名任務，支援數字點名（併發驗證）、雷達點名（支援備援座標）與 QR Code 簽到（圖片上傳解碼或文字貼上），並內建防誤開延遲（`confirm_delay_secs`）。
- **行動端網頁控制台與即時日誌**：透過 `axum` 內嵌網頁介面，啟動後自動偵測區網 IP；手機連線即可切換監控狀態、檢視 SSE 即時推播日誌、設定定時器、同步 EMIS 課表與手動上傳 QR Code。
- **多帳號管理與備援機制**：支援透過設定檔或網頁控制台管理多組淡江學號與獨立排程；若遇學校 SSO 改版導致自動登入失效，可透過 `manual_cookie` 緊急更新連線狀態。

## 系統架構

```mermaid
flowchart LR
    Mobile["手機 / 瀏覽器控制台"] <-->|"HTTP / SSE 即時日誌"| Web["Axum Web Server (0.0.0.0:8787)"]
    Web <--> State["SharedState 多帳號與排程狀態"]
    Loop["背景監控迴圈 (Monitor Loop)"] <--> State
    State -->|"TKU SSO / Cookie"| Auth["身分驗證與 EMIS 課表同步"]
    State -->|"數字 / 雷達 / QR 解碼"| Rollcall["TronClass 點名執行引擎"]
    Auth --> TKU["淡江 SSO / EMIS / iClass"]
    Rollcall --> TKU
```

## 方案對比與取捨

| 維度 | tku-rollcall-rs | 傳統 Python 腳本 | 瀏覽器擴充套件 |
|------|-----------------|------------------|----------------|
| 部署依賴 | 單一執行檔，純 Rust TLS（rustls） | 需維護 Python 與第三方套件環境 | 需桌面瀏覽器常駐開啟 |
| 遠端與行動支援 | 內建手機網頁控制台與 PIN 碼保護 | 多數僅限本機終端機操作 | 無法直接從手機控制 |
| 伺服器常駐 | 支援 `systemd` 背景服務與低記憶體佔用 | 需額外設定虛擬環境與程序管理 | 不適合無頭伺服器運行 |
| SSO 異常備援 | 支援網頁即時貼上 `manual_cookie` | 需手動修改程式碼或設定檔重啟 | 依賴瀏覽器當前登入狀態 |

## 快速開始

### 前置需求

- Rust 工具鏈（2021 edition，建議使用 `rustup` 安裝最新穩定版）
- 淡江大學 SSO 帳號密碼（或有效的 `iclass.tku.edu.tw` Cookie）

### 安裝與啟動

```bash
# 1. 建立設定檔並填入帳號資訊（可先留空，啟動後再於網頁設定）
cp config.example.toml config.toml

# 2. 編譯並以 Release 模式啟動
cargo run --release
```

啟動後，終端機將輸出本機與區網存取網址（預設連接埠 `8787`）：

```text
Local web console: http://127.0.0.1:8787
Mobile LAN URL:    http://192.168.x.x:8787
```

使用同一區網內的手機瀏覽器開啟 `Mobile LAN URL`，即可進行監控開關、QR Code 拍照上傳簽到、EMIS 課表同步與 Cookie 更新。

## 核心設定參考

完整範本請見 [config.example.toml](./config.example.toml)。常用欄位說明如下：

| 區段 | 欄位 | 預設值 | 說明 |
|------|------|--------|------|
| `[account]` | `username` / `password` | `""` | 淡江學號與密碼（啟動時自動遷移至多帳號結構） |
| `[account]` | `manual_cookie` | `""` | SSO 無法自動登入時使用的備援 Cookie 字串 |
| `[monitor]` | `enabled` | `false` | 是否於啟動時自動開啟背景監控 |
| `[monitor]` | `poll_interval_secs` | `5` | 輪詢點名狀態的間隔秒數 |
| `[monitor]` | `confirm_delay_secs` | `3` | 偵測到點名後的防誤開等待秒數 |
| `[monitor]` | `number_concurrency` | `16` | 數字點名時的併發請求數 |
| `[monitor]` | `fallback_latitude` / `fallback_longitude` | 未設定 | 雷達點名空座標失敗時的備援經緯度 |
| `[web]` | `bind` | `"0.0.0.0:8787"` | Web 控制台監聽位址與連接埠 |
| `[web]` | `pin` | `""` | 網頁控制台存取 PIN 碼（對外開放時建議設定） |

## 伺服器部署（Linux systemd 與 HTTPS）

1. 在目標 Linux 主機編譯並複製執行檔與設定檔（純 Rust TLS，無須安裝 OpenSSL 或 OpenCV）：

```bash
cargo build --release
sudo mkdir -p /opt/tku-rollcall-rs
sudo cp target/release/tku-rollcall-rs config.toml /opt/tku-rollcall-rs/
```

2. 於 `config.toml` 的 `[web]` 區段設定 `pin`，避免公開網路未授權存取。
3. 安裝並啟用 [tku-rollcall.service](./deploy/tku-rollcall.service)：

```bash
sudo cp deploy/tku-rollcall.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now tku-rollcall
```

4. 若需透過網域提供 HTTPS 存取，可搭配 Caddy（範本見 [Caddyfile.example](./deploy/Caddyfile.example)）、Nginx、Cloudflare Tunnel 或 Tailscale 反向代理至 `127.0.0.1:8787`。

## 專案結構

| 路徑 | 說明 |
|------|------|
| `src/main.rs` | 程式進入點、設定載入、背景監控迴圈與 Web 服務啟動 |
| `src/auth.rs` | 淡江 SSO 自動登入與 Cookie 狀態管理 |
| `src/emis.rs` | 淡江 EMIS 課表擷取與時段解析 |
| `src/rollcall.rs` | 數字與雷達點名執行邏輯 |
| `src/qr.rs` | QR Code 圖片解碼（`rqrr`）與簽到 Payload 解析 |
| `src/tron_api.rs` | TronClass API 用戶端封裝 |
| `src/state.rs` | 多帳號狀態管理與排程協調 |
| `src/web.rs` | Axum HTTP API 路由與 SSE 事件推播 |
| `web/index.html` | 內嵌行動端網頁控制台介面 |
| `deploy/` | Linux `systemd` 服務與 Caddy 反向代理設定範本 |

## 社群與貢獻

- 開發與提交規範請參閱 [CONTRIBUTING.md](./CONTRIBUTING.md)。
- 安全漏洞回報請參閱 [SECURITY.md](./SECURITY.md)。
- 版本變更紀錄請參閱 [CHANGELOG.md](./CHANGELOG.md)。

## 授權條款

本專案採用 [MIT 授權條款](./LICENSE)。
