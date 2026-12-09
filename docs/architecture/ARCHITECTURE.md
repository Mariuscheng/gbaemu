# 架構與資料流（Rust native + Python host）

本文件描述 `gbaemu` 的架構：**Python 控制面 + Rust native 資料面**。
Python 實作完整可用，保留為 reference／test oracle，以及未編譯 native extension 時的
fallback；production 的 CPU／bus／PPU／DMA／timer／sound 熱路徑由 Rust core
（`crates/gbaemu-core`）實作，透過 PyO3（`crates/gbaemu-python`，匯出為
`gbaemu._native`）在 frame 邊界被呼叫。Cython（`cpu/core.pyx`）只保留作 legacy／
歷史對照，不再是 production core。

完整 Rust 設計細節見 [`NATIVE_CORE.md`](NATIVE_CORE.md)；程式碼品質與 lint 強制規範見
[`AGENTS.md`](../../AGENTS.md)；權威需求以 [`SPEC.md`](../spec/SPEC.md) 為準。

## 設計原則

1. **Python 不在 hot loop**：正常 frame 執行期間不得逐 instruction／逐 cycle 回
   Python；Python 只在 frame 或 cycle 預算邊界介入（現況例外：啟用 breakpoint 或
   `NativeEmulator.run_until()` 時為單步路徑，詳見下文）。
2. **一致的公開 API**：`Emulator`、`NativeEmulator`、`GbaApp`、`GBAEnv` 維持一致的
   操作介面，透過 `GBAEMU_BACKEND` 切換 `python`／`rust` backend。
3. **確定性**：整數 cycle、固定狀態 layout、穩定事件排序；在相同 ROM／輸入／seed 與
   相同 timing mode 下，Rust 與 Python backend 必須產生一致的狀態與 state hash。
4. **Python 是 oracle**：現有 Python 引擎不刪除，作為 differential reference；Rust
   native core 只追求相同語意，不重新定義規格。
5. **邊界交換資料**：framebuffer、PCM、snapshot 在 frame 邊界整批取得，避免逐
   pixel／逐事件 Python 物件配置（目前 `framebuffer()` 回傳複製後的 `bytes`，零拷貝
   buffer view 為後續優化目標）。

## 系統架構與分工（Rust core + Python host）

先釐清名詞：

- **CPython**：執行 Python 的 runtime。所有 facade、UI、RL、CLI 與 Python reference
  都跑在 CPython。
- **Rust**：native core 的實作語言；透過 PyO3／`maturin` 編譯成 CPython extension
  （`gbaemu._native`）。
- **Cython**：過渡期的 legacy 工具（`cpu/core.pyx`）；**不再用於 production core**。
- **numpy**：host-side 陣列庫；只用在 RL observation、測試與影像比對，不進
  deterministic 硬體核心。

### 責任分工

| 層 | 語言 | 內容 |
|---|---|---|
| 公開 API／RL | Python（CPython） | `Emulator`、`NativeEmulator`、`GbaApp`、`GBAEnv`、`MemoryView`、`VideoView`、`rl/rollout.py`、CLI、config |
| 檔案 IO／外層驗證 | Python | ROM／BIOS／`.sav` 檔案讀寫、`NativeEmulator.load_state()` 的 ROM／config SHA-256 驗證 |
| UI／音訊輸出 | Python | `pygame-ce` 視窗、鍵盤事件、32.768 kHz mixer 音訊播放 |
| 硬體核心與 Snapshot | Rust（`crates/gbaemu-core`） | CPU ARM/THUMB、bus／memory map／WAITCNT／prefetch／contention、PPU timing＋逐 scanline renderer、DMA0–3、timers、IRQ、PSG＋DMA Sound 32.768 kHz 混音、90-byte snapshot header＋9 段 payload |
| BIOS／HLE | Rust（production）＋Python（reference） | post-boot 狀態、SWI 0x00–0x2A、IRQ stub、BIOS 讀取保護；**不以真實 BIOS 為前提**，另支援選配載入 16 KiB 真實 BIOS 供應讀值 |
| PyO3 綁定 | Rust（`crates/gbaemu-python`） | 將 `gbaemu_core::Core` 封裝為 `gbaemu._native::NativeCore` |
| Reference／測試／legacy | Python（含既有 `cpu/core.pyx`） | Python reference 引擎、differential 基準、opt-in Cython legacy（不再擴充） |

### 資料流：Rust native 路徑

```text
Python 控制面（CPython）
  cli.py / main.py / GbaApp / GBAEnv / NativeEmulator
        │  PyO3（gbaemu._native::NativeCore）：
        │    run_frame(render=True)（py.detach 釋放 GIL）、framebuffer()（PyBytes）、take_audio()
        │    set_keyinput(mask)、set_render_enabled(bool)、set_sound_enabled(bool)
        │    read8/16/32()、write8/16/32()、region(name)
        │    save_state()、load_state(data)、save_ram()、load_save_ram(data)
        ▼
Rust core（crates/gbaemu-core::Core，單一 native boundary）
  Cpu ──(&mut Bus)── Bus（memory map / IO / WAITCNT / DMA / timers / IRQ）
                      ├── Ppu（scanline timing → HBlank 逐線 render）
                      └── Sound（PSG + FIFO A/B → 32.768 kHz PCM）
```

現況與目標差異：

- **Backend 切換（現況）**：`Emulator`（`emulator.py`）仍是純 Python 實作；
  `Emulator.from_rom()` 預設回傳 Python `Emulator`（`GBAEMU_BACKEND=rust` 時改回傳
  `NativeEmulator`）；`GbaApp`（`rl/wrappers.py`）預設 `GBAEMU_BACKEND=auto`，有
  `gbaemu._native` 時優先使用 `NativeEmulator`，缺少或初始化失敗時退回 Python。
- **GIL 釋放（已實作）**：`NativeCore::run_frame(render=True)` 透過 PyO3
  `py.detach(|| self.core.run_frame())` 釋放 GIL，支援多執行緒與 free-threaded
  CPython 3.14t 並行執行；多行程平行亦可經 `rl/rollout.py` 達成。
- **Framebuffer／Bytes 傳輸**：`framebuffer()`、`take_audio()`、`save_state()`、
  `region()`、`save_ram()` 直接回傳 `PyBytes`（單次記憶體拷貝，不配置 Python `list[int]`）；
  零拷貝 buffer protocol／memoryview 為後續優化目標。
- **Debug／Event（現況 vs 目標）**：Rust core 目前沒有對外 `event ring`（`GbaApp.events`
  在 Rust backend 會拋出 `AttributeError`）。啟用 breakpoint 或呼叫
  `NativeEmulator.run_until()` 時，目前在 Python 層逐 instruction 呼叫
  `NativeCore::step()`；目標是改由 Rust ring buffer／核心端監控在邊界一次回報。
- **渲染開關（已實作）**：`NativeEmulator.step_frame(render=...)` 依
  `render and config.video is VideoMode.FRAMEBUFFER` 透傳至 Rust `CoreConfig.render`，
  RL `frame_skip` 期間可略過中間影格繪製。

### 資料流：Python reference 路徑

```text
                 main.py / cli.py / 使用者程式
                          │
       ┌──────────────────┴──────────────────┐
       │                                     │
  gbaemu.GbaApp（PyBoy 風格）          gbaemu.rl.GBAEnv（Gymnasium）
       │                                     │
       └───────────────┬─────────────────────┘
                       ▼
                 gbaemu.Emulator
        step_cycles / step_frame / run_frames / reset / snapshot
                       │
     ┌─────────────────┼──────────────────────────┐
     ▼                 ▼                          ▼
  Arm7Tdmi         AddressBus                  EventStream
  （週期模型）    （記憶體路由＋I/O）          （非遞減、同 cycle 依 emit 順序）
     │                 │
     │      ┌──────────┼───────────┬─────────────┬──────────────┐
     ▼      ▼          ▼           ▼             ▼              ▼
  cpu/   memory/    devices/    video/        audio/         hle/
         cartridge  dma/timers  ppu+renderer  sound          postboot/swi
```

Python reference 路徑每條 instruction 會經過 `cpu.step()` → `bus.tick()` →
`ppu.advance()`／`timers.tick()`，因此速度遠慢於 Rust core（headless 約 30 fps；
render 經 frame-level cache 優化後約 23 fps），其定位是規格對照與 fallback。

### Build、封裝與 Fallback

- **純 Python wheel（預設）**：直接執行 `pip wheel .`（見 `setup.py` 與
  `.github/workflows/wheels.yml` 的 `pure` job）會產生 `py3-none-any` wheel，不含
  `_native` 動態函式庫，在任何 Python 3.11+ 環境皆可安裝並使用 Python reference。
- **Platform native wheel**：執行 `python tools/build_wheel.py` 會以 `maturin build --release`
  編譯 `crates/gbaemu-python`，將 `_native.pyd`／`.so`／`.dylib` 複製至套件根目錄，並以
  `GBAEMU_NATIVE_WHEEL=1` 打包出含 platform tag 的 wheel。
- **無 extension 時的行為**：`GbaApp` 預設（`GBAEMU_BACKEND=auto`）自動退回 Python
  reference；只有顯式指定 `GBAEMU_BACKEND=rust` 或直接匯入使用 `NativeEmulator` 且缺少
  `gbaemu._native` 時才會明確報錯（`ImportError`）。

## Rust 程式碼慣例（人類可維護性）

這一節是給「下一個維護者」看的，不是 Rust 語言教學。目標是讓我們在讀一個
function 時，可以快速回答三個問題：

1. 誰擁有這份資料？
2. 什麼時候可以可變借用？
3. cycle／side effect 在哪裡發生？

### 0. 規則用 lint 強制，不靠註解提醒

以下規則已寫入 `crates/gbaemu-core/Cargo.toml`、`crates/gbaemu-python/Cargo.toml`
的 `[lints]`、repo root 的 `clippy.toml`，並由 `.github/workflows/rust.yml`
的 fmt／clippy／`Code comment policy` step 執行。違反規則會令 CI 直接失敗：

| 規則 | 機器強制方式 |
|---|---|
| code comment 只准 doc 或具名 tag | CI `Code comment policy`（inline checker） |
| 全面禁止 `unsafe` | `unsafe_code = "forbid"`、`clippy::multiple_unsafe_ops_per_block`、`clippy::undocumented_unsafe_blocks` |
| production 不 panic | `clippy::unwrap_used`／`expect_used`／`panic` |
| 不留未完成程式碼 | `clippy::todo`／`unimplemented` |
| 不用 `unreachable!` | `clippy::unreachable`；decode 未窮盡就回傳 typed error |
| 不吞 `Result`／`#[must_use]` | `clippy::let_underscore_must_use` |
| 不留 debug 輸出 | `clippy::dbg_macro`／`print_stdout`／`print_stderr` |
| 不用 `Rc<RefCell<_>>` 回避 borrow checker | `clippy::disallowed_types`（`clippy.toml`） |
| timing 不用 wall clock；library 不直接 exit | `clippy::disallowed_methods`（`Instant::now`／`SystemTime::now`／`std::process::exit`） |
| `pub` 最小化、型別可 Debug、無多餘 cast／路徑 | `unreachable_pub`、`missing_debug_implementations`、`trivial_numeric_casts`、`unused_qualifications` |
| 禁止 `#[allow]`／`#[expect]`／`cfg_attr(..., allow)` | `clippy::allow_attributes`、`clippy::allow_attributes_without_reason` + CI checker |
| 新 warning 當 error | CI：`cargo clippy --all-targets -- -D warnings` |

lint 表達不到的規則（function 長度、snapshot 欄位順序、每個 `as` cast 是否有理由）
仍靠下面的 checklist。**不准用 suppression 做例外**：做不到就改設計或由團隊討論改規則，
不要在程式碼內私下加 `#[allow]`／`#[expect]`。

code comment 的 tag grammar 見 [`AGENTS.md`](../../AGENTS.md)；`///`、`//!`、
Python docstring、`docs/` 不算 code comment。

### 1. 所有權：單一 owner，用 `&mut` 傳遞

Rust core 的資料流是 **`Core` 擁有 `Bus` 和 `Cpu`，每一步把 `&mut Bus` 借給 CPU**：

```rust
pub struct Core {
    pub bus: Bus,
    pub cpu: Cpu,
    // ...
}

let cost = self.cpu.step(&mut self.bus)?;
```

規則：

- 預設用 owned field；不要在 struct 內放 `Rc<RefCell<T>>` 來回避 borrow checker。
- 需要可變存取就傳 `&mut T`；只需要讀就傳 `&T`。
- 需要「多個獨立 emulator」就開多個 `Core`，不要共享同一個 `Bus`。
- callback／debug hook 需要在 step 中途存取 bus，優先用 event queue，step 完再處理，
  不要持有 `RefCell` borrow 跨越 CPU step。
- `Rc<RefCell<Bus>>` 已由 `clippy.toml` 禁用；它會帶來 runtime borrow check、重入
  panic、`!Send`（影響 PyO3／thread）與熱路徑成本。
- 真的需要跨 thread 共享狀態才考慮 `Arc<Mutex<_>>`；但 RL 應每個 worker／process 獨立
  持有自己的 `Core`，不要靠 lock 共享。

所有權決策表：

| 情境 | 建議 |
|---|---|
| 單一 emulator 的 CPU／PPU／DMA | `Core` 擁有，傳 `&mut Bus` |
| 唯讀 debug／render 查詢 | `&Bus` |
| 多個 worker 各自模擬 | 每個 worker 一個 `Core` |
| step 中的事件需要外部觀測 | 記錄在 queue／buffer，step 完 drain |
| 真共享可變狀態 | 先重構 ownership；最後才考慮跨執行緒同步 |

### 2. 公開邊界最小化

- `pub` 只留給三種東西：PyO3 會呼叫的 API、跨 crate 的型別、公開的穩定介面。
- 同 crate 其他 module 用 `pub(crate)`；module 內部用 private。
- `lib.rs` 只做對外介面與 re-export，不要把內部實作細節變成公開 API。
- 新增 `pub` 前先問：Python 層需不需要？測試需不需要？如果只在同一 module 使用，就不要
  `pub`。
- snapshot／state struct 的欄位順序是格式的一部分；不要為方便而隨意增減欄位。

### 3. 命名跟 Rust 慣例，硬體縮寫例外

- function／variable／module：`snake_case`
- type／trait／enum：`CamelCase`
- constant／static：`SCREAMING_SNAKE_CASE`
- boolean：`is_*`、`has_*`、`should_*`、`can_*`
- 轉換：`as_*`（便宜、borrowed）、`to_*`（可能配置）、`into_*`（consuming）
- 硬體慣用縮寫可以保留：`pc`、`cpsr`、`spsr`、`io`、`dma`、`irq`、`hle`、`swi`、
  `ppu`、`vram`、`oam`、`ewram`、`iwram`。除此以外不要用無意義縮寫。
- function 用動詞開頭：`step_*`、`read_*`、`write_*`、`tick_*`、`render_*`、
  `snapshot_*`、`restore_*`。

### 4. 數字、寬度與硬體語意要寫清楚

- 優先用固定寬度：`u8`／`u16`／`u32`／`i32`／`u64`；不要靠 `usize` 表達硬體寬度。
- wrapping 語意要明寫：`wrapping_add`／`wrapping_sub`／`wrapping_mul`；不要依賴
  debug／release 溢位行為差異。
- mask 用有名 constant 或清楚的 bit 表達式；避免魔術數字重複出現。
- 每個硬體 quirk 的註解要指向來源，例如：

  ```rust
  // GBATEK: GBA Memory Map - VRAM 128 KiB 鏡像
  ```

- 不要無理由 `as` 轉換；在邊界一次轉清楚，內部保持同一種寬度。
- 可以用 `debug_assert!` 檢查不變量（例如 count > 0、address 對齊），但 production
  行為不應該依賴 `debug_assert!`。

### 5. 錯誤處理：production 不 panic

- 用 `Result<T, CpuError>`／`Result<T, BusError>`；production 的 `panic!` 由
  `clippy::panic` 擋下。
- `unwrap()`／`expect()` 由 `clippy::unwrap_used`／`expect_used` 擋下；不准用
  suppression，不變量已成立就用型別或 `Result` 表達。
- `unreachable!()` 全面禁止；decode 已經窮盡就回傳 typed error，不要假設輸入一定合法。
- 用 `?` 傳播錯誤；需要加 context 時在邊界轉換成 `CoreError`。
- `let _ = ...` 只可用於**故意忽略非 `#[must_use]` 值**的地方；
  `clippy::let_underscore_must_use` 會擋住吞掉 `Result`／`#[must_use]` 的寫法。

### 6. 熱路徑：不要為了「好看」犧牲可預測性

- 每個 instruction 的路徑內不要 allocate；需要 buffer 就用 `Vec::with_capacity` 或
  重用既有 buffer。
- 大型資料（ROM、VRAM、framebuffer、PCM）用 slice／borrow 傳遞，不要在熱路徑 clone。
- `#[inline]` 只加在**量測過**、真的很小的 helper；不要全檔加。
- 將「decode」「execute」「cycle accounting」分開；cycle 只在一個地方加總。
- 改熱路徑前先用本機 benchmark 量 baseline，改完再量（bench 工具不在 public repo）。

### 7. function 大小與註解

- 一個 function 只負責一個硬體行為；過長的 decode 可拆成 `step_arm`／
  `step_thumb`／`*_cycles`。
- 早 return 取代深層 nesting。
- code comment 只准 doc 或 [`AGENTS.md`](../../AGENTS.md) 允許的 tag；`HARDWARE:` 只
  描述可觀測的硬體／指令行為，不要逐行解釋 what。
- 註解不准用來合理化暫時妥協；做不到就改設計／型別，不要加 `// NOTE:` 之類的無名 tag。
- 不要留大段 commented-out code；git 已經有歷史，直接刪。
- `TODO` 用 `// TODO(<owner>): ...`，owner 要真的有人跟進。
- `pub` item 用 `///` 文件註解；內部 function 用改名、拆細、測試表達意圖，不要加 `//` 說明。

### 8. `unsafe` 與 FFI

- 專案全面禁止 `unsafe`（`unsafe_code = "forbid"` 已寫入兩個 crate 的 Cargo lints），
  PyO3 邊界由 `gbaemu-python` 隔開。
- 若未來經專案決策修改政策而不得不使用 `unsafe`，必須縮小範圍並加上 `// SAFETY:` 說明
  （`clippy::undocumented_unsafe_blocks`、`clippy::multiple_unsafe_ops_per_block` 已啟用），
  且禁止用 raw pointer 迴避 borrow checker 或製造 aliasing mutable reference。
- PyO3 的 `#[pyclass]`／`#[pymethods]` 是邊界層，不要把 Rust 內部狀態直接暴露成
  Python mutable object。

### 9. 測試與驗收

- 每個新指令／I/O 行為至少有一個 table-driven unit test；硬體行為用 test ROM／suite 做
  integration。
- 確定性測試用 state hash；native 改動要和 Python reference 對照。
- 修 bug 先寫 failing test，再修；不要為了讓 test 過而放寬 assert。
- 提交前至少跑完（與 `.github/workflows/rust.yml` 一致）：

  ```text
  cargo fmt --manifest-path crates/gbaemu-core/Cargo.toml --check
  cargo fmt --manifest-path crates/gbaemu-python/Cargo.toml --check
  cargo clippy --manifest-path crates/gbaemu-core/Cargo.toml --all-targets -- -D warnings
  cargo clippy --manifest-path crates/gbaemu-python/Cargo.toml --all-targets -- -D warnings
  ```

  本機有 tests 時另外跑 `cargo test --manifest-path crates/gbaemu-core/Cargo.toml`；
  公開 repo 不含 tests，CI 不會跑。CI 另外會跑 `Code comment policy`，改完註解要自己用
  同一段 checker 驗證。CI 用 stable toolchain；新 stable 版本帶入新 lint 而令 CI 失敗時
  要即場修正，不得加 suppression。

### 10. 格式、import 與相依

- 用 `cargo fmt` 的預設格式；不要手動排版對齊。
- import 分三組：`std`、external crate、`crate::`；每組之間空一行。
- 新 dependency 要說明理由、授權與 build 影響；`gbaemu-core` 保持零額外 dependency。
- 不要為了一個小 helper 引入新 crate。

### 11. API／snapshot 相容性

- PyO3 的 method 名稱就是 Python extension 介面；rename 需當 breaking change 處理。
- snapshot 的 magic／version／field layout 不要靜默修改；要改就升 version，並保留清楚的
  migration note。
- Python reference 仍是 oracle；Rust 改動不應順便改動 Python 語意來遷就。

### PR 前快速檢查

- [ ] 新 function 是否真的需要 `pub`？（`unreachable_pub` 會擋 crate 內未使用的 `pub`）
- [ ] 有沒有 `Rc<RefCell<_>>`、無必要的 `clone()`、或跨 step 的 borrow？
- [ ] 有沒有 `unwrap()`／`expect()`／`panic!`／`unreachable!()` 在 production 路徑？（lint 已擋，無例外）
- [ ] 新 code comment 是否為 doc 或具名 tag？tag block 有無離題的 what 解釋？
- [ ] 新硬體行為有沒有 GBATEK／mGBA／suite tag 和測試？
- [ ] `cargo fmt --manifest-path ... --check`、`cargo clippy ... --all-targets -- -D warnings`、`Code comment policy` 是否乾淨？
- [ ] 改動有沒有影響 snapshot／Python API？

## 時間與不變量

1. **整數 cycle**：所有硬體時間皆為整數（Python `int`／Rust `u64`）；音訊取樣率換算
   只影響 host-side buffer。
2. **確定性**：`EmulatorConfig.seed`、整數週期、穩定事件排序；`save_state()` 的
   payload 可 hash 比較。禁止以 `time.sleep()` 或背景 thread 推進硬體狀態。
3. **DMA 不超額**：DMA 成本 `2N + 2(n-1)S + xI` 計入 CPU／PPU 時間；CPU 端
   `step_cycles` 不會超過請求預算（Rust 端透過 `peek_cycles()` 守住上限）。
4. **Frame 邊界**：`step_frame()`／`run_frame()` 允許最後一條指令跨過 boundary
   （指令粒度），`FrameResult.cycles` 為實際執行 cycle。
5. **Halt**：`FUNCTIONAL` 模式在 `IE & IF == 0` 時依下一個 PPU IRQ／timer overflow／
   keypad IRQ 事件快進，無事件時直接跳到 frame 邊界；`TIMED` 模式保留逐 cycle 精度。
6. **Backend 等價**：同 ROM／輸入／seed 且 timing mode 一致（例如同為 `FUNCTIONAL` 或
   同為 `TIMED`）時，Python reference 與 Rust native backend 的 CPU state、RAM hash、
   framebuffer hash、cycle count 必須一致。

## 模組責任

> 註：單元測試與 differential 測試位於本機 `tests/`，不納入公開 repo（見 [`AGENTS.md`](../../AGENTS.md)）。

### Rust crates

| 模組 | 責任 |
|---|---|
| `crates/gbaemu-core/src/lib.rs` | `Core` 控制器、`CoreConfig`、`run_frame()`／`step()` 與對外型別 re-export |
| `crates/gbaemu-core/src/cpu/` | ARM7TDMI 解碼／執行（`arm.rs`、`thumb.rs`）、banked registers 與例外（`mod.rs`）、HLE SWI（`hle.rs`）、週期模型（`cycles.rs`） |
| `crates/gbaemu-core/src/bus/` | 記憶體路由／I/O／WAITCNT／prefetch（`mod.rs`）、DMA0–3（`dma.rs`）、timers（`timers.rs`）、備份媒體（`savedata.rs`） |
| `crates/gbaemu-core/src/ppu.rs` | PPU scanline 狀態機、VCOUNT／DISPSTAT、HBlank／VBlank／VCount IRQ 與已完成 scanline 記錄 |
| `crates/gbaemu-core/src/renderer.rs` | PPU 軟體畫面合成（Mode 0–5、OBJ、Window、Mosaic、Blending，HBlank 逐線繪製） |
| `crates/gbaemu-core/src/snapshot.rs` | 90-byte header＋九段 payload 的 little-endian snapshot 序列化與還原 |
| `crates/gbaemu-core/src/sound.rs` | PSG 四聲道（square×2／wave／noise）＋ DMA Sound FIFO A/B、32.768 kHz s16le stereo 混音 |
| `crates/gbaemu-core/src/sha256.rs` | 無外部相依的 SHA-256（供 snapshot header 使用） |
| `crates/gbaemu-python/src/lib.rs` | PyO3 adapter，將 `Core` 匯出為 `gbaemu._native::NativeCore` |

### Python 套件

| 模組 | 責任 |
|---|---|
| `native.py` | `NativeEmulator`（包裝 `gbaemu._native::NativeCore` 的高階 facade）與 `open_emulator()` |
| `emulator.py` | Python reference `Emulator`、生命週期、frame／cycle 推進、`GBAEMU_BACKEND` 派發、`MemoryView`／`VideoView`、`InputPort`、halt fast-forward |
| `cpu/` | Python reference ARM7TDMI 解碼／執行、banked registers、例外、週期模型（含 legacy `core.pyx`） |
| `bus/` | Python reference 記憶體路由、I/O 暫存器委派、存取成本／WAITCNT／contention |
| `memory/` | WRAM／VRAM／Palette／OAM、cartridge header、SRAM／Flash／EEPROM 與 `.sav` 路徑管理 |
| `video/` | `ppu.py`（scanline 狀態機／IRQ）、`renderer.py`（Mode 0–5／window／mosaic／blending）、`framebuffer.py`、`tilemap.py` |
| `audio/` | PSG 四聲道、SOUND 暫存器、FIFO A/B、DMA Sound、32.768 kHz 混音輸出 |
| `devices/` | DMA0–3（含 FIFO special timing）、timers、interrupts、keypad |
| `hle/` | HLE post-boot、SWI 0x00–0x2A、BIOS 讀取保護 |
| `state/` | snapshot header（magic／version／ROM SHA-256／config SHA-256／CRC-32）與九段 payload 解析／打包 |
| `rl/` | `env.py`（`GBAEnv`）、`wrappers.py`（`GbaApp`／`Screen`）、`rollout.py`（multi-process rollout／trace replay） |
| `breakpoints.py`、`log.py` | 程式斷點表（`BreakpointTable`）與統一 logging |
| `api_types.py`、`config.py`、`errors.py`、`events.py`、`timing.py`、`cli.py` | 權威公開型別、設定驗證、錯誤階層、事件串流、時序常數與 CLI 入口 |

## PPU 模型與繪圖管線

### 共通硬體語意（Python reference 與 Rust core 一致）

- **逐 scanline 合成**：每條可見 scanline（0–159）在進入 HBlank 時立即繪製該條線，讓
  mid-frame raster effect（改變 `DISPCNT`／`BGxCNT`／scroll／OAM）即時反映，與硬體一致。
  整個 frame 沒有任何逐線事件時，才在 frame 尾端走整張重畫的防禦路徑。
- **OBJ vs BG 同 priority**：依 GBATEK Video/OBJ「Priority」，同 priority 時 OBJ 勝過
  BG0–3（Python renderer 以 `order = -1` 實作，Rust core 以 `consider_obj!` 的 `<=` 比較實作）。
- **Bitmap modes（3／4／5）** 以 BG2 實作，並疊加 OBJ、window、alpha／fade；Mode 4 的
  palette index 0 透明；Mode 5 只有左上 160×128（其餘顯示 backdrop）。
- **Video contention**：可視掃描線對 VRAM／Palette／OAM 存取 +1 waitstate；HBlank 期間
  VRAM／Palette 為 0，OAM 需 `DISPCNT` bit 5（HBlank Interval Free）；VBlank／forced blank
  為 0。

### Rust native renderer（`crates/gbaemu-core/src/renderer.rs`）

- `Ppu` 在每條可見 scanline 進入 HBlank 時將行號推入 `completed_lines`；`Core::step()` 於
  IRQ 檢查後呼叫 `render_completed_scanlines()` 逐線繪製至 `Core::framebuffer`（RGB888）。
- `collect_line_sprites()` 每條 scanline 只掃描一次 OAM（含 affine 邊界與 mosaic），將
  pixel loop 縮減到只檢查該線上的少量候選 sprite。
- Mode 0–5、window（含 OBJ window）、mosaic、BLDCNT（alpha／變亮／變暗）皆於 Rust 內部以
  純整數運算完成，不回呼 Python。

### Python reference renderer（`video/ppu.py` + `video/renderer.py`）

- `Ppu.advance()` 於進入 HBlank、觸發 HBlank IRQ／DMA 之前呼叫
  `render_frame(..., y0=line, y1=line + 1)`，並以 `_rendered_lines` 追蹤已繪行數。
- 已實作 frame-level cache（`video/renderer.py`）：
  - `_RenderState` 一次快照 BG descriptors、affine 參數、palette LUT、active OAM、
    window／blend／fade 狀態，避免 pixel loop 呼叫 `read_reg16()`／`read_u8()`。
  - 以固定 priority bucket 取代每 pixel `list` + `sort`。
  - BLDY fade 使用 32K 快取 LUT（`_FADE_LUTS`）。
  - Text BG 先解為 240×160 palette-index buffer（`_text_buffer`）；單一 text BG 且無
    OBJ／window／alpha 時走 `_blit_single_text` 快速路徑。
  - Bitmap modes 無 OBJ／效果時走 `_render_bitmap()` 快速路徑，否則走
    `_render_bitmap_composite()`。
  - 優化後（`rom/rom.gba`，60 frames）純 Python render 由約 **3.3 fps 提升至 23.2 fps**。

### numpy 的定位

**deterministic 硬體核心（含 PPU renderer）不使用 numpy。** numpy 只用在 host-side：

1. **RL observation**：將 240×160 RGB888 framebuffer 轉灰階／resize／組成 RGBA（`Screen.ndarray`）。
2. **測試與分析**：framebuffer hash、影像比對、統計。

## Snapshot

`save_state()` 格式為 **90-byte header＋九段 payload**：

```text
Header（90 bytes）：magic("GEMU") | version(1) | emu_ver | rom_sha256(32) | config_sha256(32) | payload_len(8) | crc32(4)
Payload sections ：CPU  BUS  PPU  DMA  TMR  IRQ  KEY  CRT  SCH
```

- 每段格式為 `4-byte ID`（尾 byte 為 `\0`）`+ uint64 length + data`。
- Rust（`Core::save_state_with_hashes()`）與 Python（`state/snapshot.py`）產生完全相同的
  header 與九段 payload 格式。
- `load_state()` 會驗證 magic／version／ROM SHA-256／config SHA-256／payload 長度／CRC-32
  後依序還原（`NativeEmulator.load_state()` 先以 Python `parse_snapshot()` 檢查 ROM／
  config hash 再交給 Rust 還原）。
- 還原後在 Python backend 會執行 `events.clear()`，且**不**自動寫回 `.sav`。EEPROM 的
  bit-stream 暫態不保存（只保存備份內容）。

## RL 層與應用入口

- **`rl/env.py::GBAEnv`**：Gymnasium API；支援 observation（`screen`／`memory`／`hybrid`）、
  action（`buttons`／`multi_binary`／`discrete`）、`frame_skip`、`max_episode_steps`
  truncation。內部呼叫 `Emulator.from_rom()`（預設 Python，可設 `GBAEMU_BACKEND=rust` 切換）。
- **`rl/wrappers.py::GbaApp`**：PyBoy 風格入口，提供 `tick(count, render, sound)`／
  `stop()`／`button()`／`screen.ndarray`／`save_state()`／`load_state()`。預設
  `GBAEMU_BACKEND=auto`（優先 Rust）。開啟視窗失敗時預設拋出 `GbaEmuError`；設定環境變數
  `GBAEMU_ALLOW_HEADLESS=1` 才改為 headless fallback。
- **`rl/rollout.py`**：提供 multi-process `run_rollouts()` 與 deterministic `replay_trace()`，
  每個 worker process 各自建立獨立模擬器。
- **權威型別**：所有公開設定／結果型別集中定義於 `api_types.py`，`rl/__init__.py` 只做匯出，
  避免定義漂移。

## 歷史設計與參考對照（PyBoy／已淘汰的同源 Cython 方案）

本節記錄架構演進脈絡，說明為何最終選擇 Rust native core 而非同源 Cython：

### PyBoy 對照與關鍵教訓

PyBoy 是本專案公開 API 形狀的參考（[官方文件](https://docs.pyboy.dk/wiki/development/development.html)、[GitHub](https://github.com/Baekalfen/PyBoy)）：

| PyBoy | gbaemu 對應 | 備註 |
|---|---|---|
| `PyBoy` facade | `GbaApp`／`GBAEnv`／`Emulator`／`NativeEmulator` | 公開 API 留在 Python |
| `MB`（motherboard，編譯核心） | Rust `gbaemu_core::Core` | 所有硬體狀態與同步都在同一個 native boundary 內 |
| `CPU.tick(target)`／`LCD.tick`／`timer.tick`／`sound.tick` | `Core::run_frame()` 內部的 `Cpu`／`Bus`／`Ppu`／`Sound` | 單次 FFI 呼叫跑完整個 frame（280,896 cycles） |
| pure Python fallback | Python reference 套件（`cpu/`、`bus/`、`video/`…） | 無 native extension 時可跑，同時作 differential oracle |
| plugins（window／debug） | `GbaApp` UI、RL wrappers、`BreakpointTable` | 不進核心時間 |

關鍵教訓在於：**只把單一 Python 模組（如 `cpu/`）用 Cython 編譯並不足夠**——只要每條
instruction 仍需跨 Python 呼叫 `bus.read*` 或 `ppu.advance()`，interpreter 邊界成本就會
把遊戲卡在 2–4 fps。必須像 PyBoy 的 `MB.tick()` 一樣，把 CPU＋bus＋PPU＋DMA＋timers＋
sound 全部放進同一個 native boundary，Python 只在 frame 邊界呼叫一次。

### Cython 的退場位置

早期曾嘗試「原地同源 Cython 化」（不另建 native 實作，為 `cpu/`、`bus/`、`video/` 加
`.pxd`/`.pyx`），但實測無法消除跨物件的 Python 邊界，且同時維護 Python＋Cython＋Rust
會造成三套語意與 build 負擔。因此已正式淘汰同源 Cython 方案，改採單一 Rust native core；
現存 `cpu/core.pyx` 只作歷史／opt-in legacy 保留，不再擴充，也不進 production wheel。
