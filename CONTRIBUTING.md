# 貢獻指南（Contributing）

感謝你對 `tku-rollcall-rs` 的關注與貢獻。以下為本專案的開發與提交規範。

## 本機開發環境

1. 確認已安裝 Rust 2021 edition 工具鏈（建議透過 `rustup` 保持穩定版）。
2. 複製 [config.example.toml](./config.example.toml) 為 `config.toml` 進行本機測試。
3. 執行編譯與測試確認環境正常：

```bash
cargo check
cargo test
```

## Pull Request 規範

- **保持變更聚焦**：每個 PR 建議只解決單一問題或新增一項明確功能。
- **程式碼品質**：提交前請確認 `cargo fmt --check` 與 `cargo test` 皆可通過，避免留下未使用的變數或警告。
- **更新文件**：若修改了設定欄位、API 路由或部署流程，請同步更新 [README.md](./README.md) 與 [config.example.toml](./config.example.toml)。

## 敏感資訊檢查

提交前請務必確認 `git status` 或變更清單中**不包含**以下檔案與資訊：

- `config.toml`（含個人學號、密碼、`manual_cookie` 或 `pin`）
- `state/` 目錄下的任何執行期快取或狀態檔
- 任何真實的淡江 SSO Cookie、課程 ID 或個人課表資料
