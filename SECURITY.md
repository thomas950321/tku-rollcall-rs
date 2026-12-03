# 安全政策（Security Policy）

## 支援版本

目前僅針對最新主分支與最新版本提供安全修正。

## 漏洞通報方式

若你發現本專案存在安全漏洞（例如身分驗證繞過、Cookie 或帳號憑證外洩風險、Web 控制台權限問題等），請勿直接建立公開 Issue。

請改用以下管道私下回報：

1. 使用 GitHub 儲存庫的 **Security Advisories（Report a vulnerability）** 功能提交私人報告。
2. 於報告中附上重現步驟、受影響版本與潛在影響範圍，我們將在確認後儘速修復並發布更新。

## 使用安全建議

- **公開網路部署**：若將服務暴露於區網以外的網路環境，務必於 `config.toml` 的 `[web]` 區段設定高強度 `pin`，並搭配 Caddy、Nginx 或 Cloudflare Tunnel 啟用 HTTPS。
- **敏感檔案保護**：切勿將包含個人學號、密碼、`manual_cookie` 或執行期狀態的 `config.toml` 與 `state/` 目錄提交至版本控制系統。
