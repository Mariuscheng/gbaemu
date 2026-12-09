# 工程品質與信任金字塔規範（AGENTS.md）

本專案採用由下而上的五層 **信任金字塔（Trust Pyramid）** 約束 AI 與人類開發。
核心原則：**能下沉到程式碼結構（L1）與靜態分析（L2）的規則，就不只靠文字（L4）提醒；
禁止用註解、suppression 或放寬測試來繞過任何一層防線。**

```text
  L5 人工決策（Human Gate）    ─ 架構／規則／相容性變更、公開邊界判定
  L4 文字契約（AGENTS.md）     ─ 機器尚無法表達的紅線、流程與上載邊界
  L3 執行驗證（Verification）  ─ 單元測試、differential hash、硬體 test ROM
  L2 靜態門禁（Static Gates）  ─ rustfmt/clippy/comment policy、ruff/mypy
  L1 程式設計（Codebase）      ─ 單一 owner、型別系統、固定寬度、無反模式範例
```

優先次序：**直接 user 指示 > 本文件 > repo docs**。

---

## L1. 程式碼庫設計（讓正確寫法成為最短路徑）

AI 會模仿它看到的程式碼，因此不允許反模式進主線：

- **所有權與架構**：Rust `Core` 單一持有 `Bus`／`Cpu` 並傳 `&mut`；禁止用 `.clone()` 繞過 borrow checker（只在語意需要複製時用）。
- **型別取代註解**：硬體限制與狀態不變量用型別系統、資料結構或 `Result` 表達，不用註解合理化「暫時妥協」。
- **精簡邊界**：函式短小單一；禁止無故 wrapper、未使用 interface、speculative abstraction 與重複複製貼上。
- **公開展示純淨度**：只保留公開展示資產，避免測試／實驗腳本污染程式碼庫範例（見 L4 公開邊界）。

---

## L2. 靜態分析與硬門禁（提交前必過）

### Rust（兩個 crate 皆須零 warning、零 error）

```text
cargo fmt --manifest-path crates/gbaemu-core/Cargo.toml --check
cargo fmt --manifest-path crates/gbaemu-python/Cargo.toml --check
cargo clippy --manifest-path crates/gbaemu-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path crates/gbaemu-python/Cargo.toml --all-targets -- -D warnings
```

- **已由編譯器／Clippy 強制**：`unsafe_code = "forbid"`、`unwrap_used`／`expect_used`／`panic`／`todo`／`unimplemented`／`unreachable`、`print_stdout`／`print_stderr`／`dbg_macro`（診斷 bin 用 explicit I/O 與錯誤傳播）、`Rc`/`RefCell`、`Instant::now`/`SystemTime::now`/`process::exit`、`unreachable_pub`、`allow_attributes`。
- **Code comment policy**（`.github/workflows/rust.yml` 掃 tracked `*.rs`）：
  - `///`、`//!`、Python docstring、`docs/` 不受限。
  - `.rs`（及規範上 `.py`）的 code comment 只准以下 tag 開頭：`GBATEK:`、`mGBA:`、`suite:`、`Python:`、`HARDWARE:`、`SAFETY:`、`TODO(<owner>):`。
  - 其他 `//`、`/* */`、inline trailing comment、`// ----` 分隔線一律禁止；同一縮排的連續 `//` 屬於同一個 tag block，直到空行或非註解行。
  - `HARDWARE:` 只描述可觀測硬體／指令行為，禁止用來重述程式碼步驟或為妥協辯護。

### Python（`.github/workflows/python.yml` 跑同一組）

```text
python -m ruff check .
python -m ruff format --check .
python -m mypy .
```

- 所有函式參數與回傳值須具完整 type hints，禁止 `Any`。
- 禁止 bare `except:` 與 `except Exception: pass`／靜默吞例外；須 log 並 re-raise／`from`。

### 待下沉項目（目前停在 L4，後續須補成 L2 機器檢查）

- Python `ruff` 開啟 `ANN`、`mypy` 開啟 `strict`（未補齊前不可視為已完成）。
- Python `#` comment policy checker 接入 CI（現階段 CI 僅掃 tracked `*.rs`）。
- 新增 lint 一律寫在 `.github/workflows/*.yml` 的 inline step（不新增獨立 lint script 上傳公開 repo）。

---

## L3. 執行階段與閉環驗證

- **零假綠燈**：未實際跑過檢查不准聲稱通過；回覆結尾須貼實際執行的 command 與結果。
- **本機必跑測試**：公開 repo 不含 `tests/`、`crates/gbaemu-core/src/bin/`、`*_tests.rs`，CI 不跑測試；本機具備測試資產時，提交前須跑 `cargo test --manifest-path crates/gbaemu-core/Cargo.toml` 與 `pytest` 並全數通過。
- **雙 backend 等價**：改動硬體行為須確認 Python reference 與 Rust core 在同設定下的 state hash／framebuffer 一致，並以硬體 test ROM 校準。

---

## L4. 文字契約、反作弊紅線與公開邊界

### 嚴禁繞過底層防線

- 禁止 `#[allow]`、`#[expect]`、`cfg_attr(..., allow)`、`# noqa`、`# type: ignore`、`pyright: ignore`。
- 禁止 baseline、allowlist、`--cap-lints`，以及在**品質／lint CI** 使用 `continue-on-error`（非品質門禁的實驗性打包 matrix 例外，如 `wheels.yml` 的 `3.14t`）。
- 禁止修改 tests、expected values、CI、lint config 或本文件來讓檢查通過。

### Agent 工作紀律

- 禁止假成功、placeholder、silent fallback、為「暫時」加註解或 TODO。
- 改動保持最小範圍，不順手重構無關程式碼。
- 若一句註解刪掉仍不影響理解，就不應存在。

### GitHub 公開上載邊界（`https://github.com/Mariuscheng/gbaemu`）

- **原則**：公開展示用；新檔若不確定，預設視為 private 加入 `.gitignore`，禁止 `git add -f`。
- **可上載**：
  - Python／Rust 原始碼與 Cargo／Python 建置檔（`pyproject.toml`、`setup.py`、`crates/*/Cargo.toml`、`crates/*/Cargo.lock`、`crates/gbaemu-python/pyproject.toml`）。
  - 專案根檔：`LICENSE`、`README.md`、`.gitignore`、`.gitattributes`、`clippy.toml`、`AGENTS.md`、`rom/README.md`。
  - 公開文件：`docs/README.md`、`docs/API.md`、`docs/architecture/ARCHITECTURE.md`、`docs/architecture/NATIVE_CORE.md`、`docs/spec/SPEC.md`、`docs/spec/GBATEK_INDEX.md`、`docs/guides/PACKAGING.md`、`docs/guides/DEVELOPMENT.md`。
  - 自動化與打包：`.github/workflows/*.yml`、`tools/build_wheel.py`。
- **一律不上載**：
  - tests、test ROM、test generator、probe／bench／differential／suite tools。
  - 內部工程記錄：`TODO.md`、`docs/architecture/MIGRATION.md`、`docs/architecture/PERFORMANCE.md`、`docs/architecture/TIMING.md`、`docs/guides/REVERSE_ENGINEERING.md`。
  - GBATEK 本地鏡像、遊戲截圖、ROM／BIOS／save、build output、cache、本機設定。

---

## L5. 人工決策閘口（遇到下列情況先停下問人）

以下變更**不得**由 Agent 自行拍板，必須暫停並向維護者確認：

1. 欲放寬或修改 lint 規則、CI workflow、測試預期值或本文件。
2. 規則互相衝突，或無法在不妥協設計的前提下滿足 L1–L3。
3. 引入新的 Rust／Python dependency，或改動公開 API／snapshot 格式版本。
4. 新增檔案是否屬於公開展示範圍尚不明確。
