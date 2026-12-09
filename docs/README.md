# `gbaemu` 文件導覽

本目錄存放 `gbaemu` 的公開技術文件。為避免資訊重複與不同步，每份文件對應單一權威範圍
（Single Source of Truth）：

## 權威分工總表

| 文件 | 權威範圍 | 適合讀者 |
|---|---|---|
| [`../README.md`](../README.md) | 專案簡介、安裝、五分鐘上手 | 初次接觸的使用者 |
| [`API.md`](API.md) | 完整 Python API 簽名、行為契約與範例（`GbaApp`、`Emulator`、`NativeEmulator`、`GBAEnv`、CLI） | 呼叫 `gbaemu` 的使用者與 RL 開發者 |
| [`architecture/ARCHITECTURE.md`](architecture/ARCHITECTURE.md) | 全系統架構（Python 控制面 + Rust native 資料面）、資料流、模組地圖、共通不變量與 Rust 程式碼慣例 | 專案維護者與架構檢視者 |
| [`architecture/NATIVE_CORE.md`](architecture/NATIVE_CORE.md) | Rust 雙 crate 結構（`gbaemu-core` / `gbaemu-python`）、PyO3 FFI 契約、timing／renderer／sound／snapshot 內部實作 | Rust core 維護者 |
| [`spec/SPEC.md`](spec/SPEC.md) | 設計規格、公共型別契約、時序模型與驗收需求 | 規格查閱與相容性核對 |
| [`spec/GBATEK_INDEX.md`](spec/GBATEK_INDEX.md) | GBATEK 章節對照（Python reference ＋ Rust native）與**目前實作狀態／已知近似的唯一來源** | 硬體模擬開發與相容性追蹤 |
| [`guides/DEVELOPMENT.md`](guides/DEVELOPMENT.md) | 開發環境、Rust/Python lint 與格式化檢查、本機測試層次與硬體驗證流程 | 專案貢獻者 |
| [`guides/PACKAGING.md`](guides/PACKAGING.md) | 套件目錄結構、純 Python wheel 與 Rust native wheel 建置與安裝 | 打包與發行維護者 |

## 相關根目錄規範

- [`../AGENTS.md`](../AGENTS.md)：程式碼註解 tag 規範、lint 強制規則與公開 repo 上載邊界。
- [`../clippy.toml`](../clippy.toml)：兩個 Rust crate 共用的 Clippy 禁用型別／方法設定。

## 建議閱讀順序

- **只想使用／接 RL**：`README.md` → `docs/API.md` → `docs/guides/PACKAGING.md`
- **想看懂整個系統**：`docs/architecture/ARCHITECTURE.md` → `docs/architecture/NATIVE_CORE.md` → `docs/spec/GBATEK_INDEX.md`
- **準備修改程式碼**：`AGENTS.md` → `docs/guides/DEVELOPMENT.md` → `docs/architecture/ARCHITECTURE.md`（Rust 程式碼慣例）
