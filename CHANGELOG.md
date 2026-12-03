# 變更紀錄（Changelog）

本專案採用語意化版本管理（Semantic Versioning）。

## [0.1.0] - 2026-12-03

### 新增功能

- 基於 Rust 與 `axum` 的單一執行檔自動點名服務，使用純 Rust TLS（`rustls`）免除 OpenSSL 與 OpenCV 依賴。
- 支援淡江大學 SSO 自動登入、`manual_cookie` 緊急備援與多帳號管理架構。
- 支援數字點名（併發驗證）、雷達點名（支援備援經緯度）與 QR Code 簽到（`rqrr` 圖片解碼與文字解析）。
- 整合淡江 EMIS 課表同步與排程管理。
- 內嵌行動端網頁控制台（`web/index.html`），提供 SSE 即時日誌推播、定時器、PIN 碼保護與區網 IP 自動偵測。
- 提供 Linux `systemd` 服務與 Caddy 反向代理部署範本（`deploy/`）。
