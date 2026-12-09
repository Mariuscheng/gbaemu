# 開發、Lint 與硬體驗證流程

本專案是 clean-room GBA 模擬器（Python reference + Rust native core）：行為以 GBATEK
與公開硬體測試 ROM 為依據，不重製 Nintendo BIOS 或商業 ROM。本文件說明日常開發、
建置、品質檢查與硬體驗證的工作流程。

> **公開 repo 範圍**：原始碼、公開文件、packaging 與 `tools/build_wheel.py`。`rom/`、
> `test-rom/`、`tests/`、Rust `src/bin/` 與 `*_tests.rs`、GBATEK 本地鏡像與內部工程記錄
> 皆保留在本機開發樹，不上傳公開 repo（詳見 [`AGENTS.md`](../../AGENTS.md)）。

## 依據優先序

1. **[`SPEC.md`](../spec/SPEC.md)**：API、型別契約、時序模型與驗收條件。
2. **[`GBATEK_INDEX.md`](../spec/GBATEK_INDEX.md)**：GBATEK 章節對照與**目前實作狀態的唯一來源**。
3. **硬體測試 ROM**（本機 `test-rom/`）：實機／測試 ROM 實測結果高於 GBATEK 文字。
4. **Python reference**：作為 Rust core 的 differential oracle；若發現差異，以規格與硬體測試為準。

## 開發環境設定

- **Python**：3.11+；安裝開發依賴與選配依賴：

  ```powershell
  .\venv\Scripts\python.exe -m pip install -e ".[dev,rl,ui]"
  ```

- **Rust**：stable toolchain（MSRV 1.100.1，edition 2024，含 `rustfmt` 與 `clippy`），加上 `maturin` 供建置
  PyO3 extension：

  ```powershell
  .\venv\Scripts\python.exe -m pip install maturin
  .\venv\Scripts\python.exe tools\build_wheel.py
  ```

  `tools/build_wheel.py` 會編譯 `crates/gbaemu-python` 並把 `_native.pyd`（或 `.so`／`.dylib`）
  放到專案根目錄，讓開發樹可直接 `import gbaemu._native`。完整打包細節見
  [`PACKAGING.md`](PACKAGING.md)。

## 提交前強制檢查（與 CI 一致）

程式碼品質與註解規範詳見 [`AGENTS.md`](../../AGENTS.md) 與
[`ARCHITECTURE.md`](../architecture/ARCHITECTURE.md)「Rust 程式碼慣例」。

### Rust 變更（`.github/workflows/rust.yml`）

```powershell
cargo fmt --manifest-path crates/gbaemu-core/Cargo.toml --check
cargo fmt --manifest-path crates/gbaemu-python/Cargo.toml --check
cargo clippy --manifest-path crates/gbaemu-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path crates/gbaemu-python/Cargo.toml --all-targets -- -D warnings
```

- 更改 Rust 註解時，另須符合 `.github/workflows/rust.yml` 的 **`Code comment policy`**
  （只允許 `///`、`//!` 與指定 tag：`GBATEK`、`mGBA`、`suite`、`Python`、`HARDWARE`、
  `SAFETY`、`TODO(<owner>)`，且禁止 `allow(`／`expect(`）。

### Python 變更（`.github/workflows/python.yml`）

```powershell
.\venv\Scripts\python.exe -m ruff check .
.\venv\Scripts\python.exe -m ruff format --check .
.\venv\Scripts\python.exe -m mypy .
```

### 本機測試（不在 CI 執行）

公開 repo 不包含測試檔，CI 不會跑 tests；本機開發樹具備 `tests/` 與 Rust `*_tests.rs`
時，提交前仍須全數通過：

```powershell
.\venv\Scripts\python.exe -m pytest tests -q
cargo test --manifest-path crates/gbaemu-core/Cargo.toml
```

## 新增／修改硬體行為的工作流

1. 在 [`GBATEK_INDEX.md`](../spec/GBATEK_INDEX.md) 確認對應的 GBATEK 章節、Python 與 Rust 模組。
2. 在原始碼加上對應 tag，例如 `// GBATEK: <章節名>` 或 `# GBATEK: <章節名>`。
3. 先寫最小 state 的單元測試（本機 `tests/` 或 Rust unit test），並確認 Python reference 與
   Rust core 語意一致（differential）。
4. 執行相關硬體測試 ROM（本機 `test-rom/`）；通過後補上回歸測試或更新 golden。
5. 同步更新 [`GBATEK_INDEX.md`](../spec/GBATEK_INDEX.md) 的實作狀態與已知近似表（不在其他文件重複記錄）。
6. 跑完上述所有本機測試、lint 與格式化檢查。

## 本機測試資產與測試層次

| 路徑（本機限定） | 內容 | 用途 |
|---|---|---|
| `tests/` | pytest 單元、differential 與 golden 測試 | 本機回歸驗證（不進公開 repo） |
| `crates/gbaemu-core/src/*_tests.rs` | Rust core unit tests | `cargo test` 驗證（不進公開 repo） |
| `test-rom/` | 公開硬體測試 ROM 與原始碼 | 週期／暫存器／PPU 實測校準 |
| `rom/` | 使用者自備 GBA ROM | 真遊戲 smoke、畫面與相容性檢查 |

測試分為四層：

1. **單元測試**：不依賴外部 ROM，驗證單一指令、暫存器、DMA／timer／PPU／snapshot 行為。
2. **Differential 測試**：比對 Python reference 與 Rust core 在同 ROM／輸入／timing mode 下的 state hash 與 framebuffer。
3. **硬體 test ROM**：以 `test-rom/` 驗證實際硬體數值（cycle、waitstate、IRQ、PPU raster）。
4. **真 ROM smoke**：以 `GbaApp`／`GBAEnv` 執行有限幀數的 smoke 與畫面檢查。

ROM、BIOS、存檔、測試檔與除錯證據皆不得提交至公開版控；HLE 為正式啟動路徑。

> 目前所有子系統的實作狀態與已知近似，統一維護於
> [`GBATEK_INDEX.md`](../spec/GBATEK_INDEX.md#目前實作狀態與已知近似)。
