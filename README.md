# gbaemu

GBA 模擬器：**Python 參考實作（reference oracle）＋ Rust 2024 原生核心（production backend）**，附 PyBoy 風格 GUI 與 Gymnasium 風格 RL 介面。專案根目錄即為 `gbaemu` 套件根（沒有內層 `gbaemu/`）。

- 文件總覽（權威分工表）：[`docs/README.md`](docs/README.md)
- Python API 參考（含可執行範例）：[`docs/API.md`](docs/API.md)
- 設計規格：[`docs/spec/SPEC.md`](docs/spec/SPEC.md)

> 本 repo 為 clean-room 實作，**不包含**任何 GBA ROM 或 Nintendo BIOS。請自行準備合法擁有的檔案，見 [`rom/README.md`](rom/README.md)。

## 目前狀態

| 範圍 | 內容 | 狀態 |
|---|---|---|
| 核心硬體（Phase 0–3） | ROM header、進階 HLE boot／SWI 0x00–0x2A、ARM7TDMI ARM/THUMB、bus／WAITCNT／prefetch／例外、DMA0–3（含 FIFO）、timers、IRQ／Halt／IntrWait、save media（SRAM／Flash／EEPROM）、90-byte＋9 段 snapshot | ✅ |
| 視訊與音訊（Phase 4） | PPU Mode 0–5（BG／affine／OBJ／WIN0／WIN1／OBJ window／mosaic／BLDCNT alpha & BLDY fade）、HBlank 逐 scanline 合成、video contention、PSG 四聲道＋DMA Sound FIFO A/B（32.768 kHz 混音） | ✅ |
| RL 與統一入口（Phase 5） | `GbaApp`（PyBoy 風格）、`GBAEnv`（Gymnasium）、frame skip、snapshot branching、multi-process rollout 與 trace replay（`rl/rollout.py`） | ✅ |
| Rust 原生核心 | `crates/gbaemu-core`（Rust 2024，模組化 `cpu/`、`bus/`、`ppu`、`renderer`、`snapshot`、`sound`）＋ PyO3 `gbaemu._native`（`py.detach()` 釋放 GIL、`PyBytes` 直接回傳、`render` 透傳、與 Python 雙向 snapshot 互通） | ✅ |
| GUI | `pygame-ce` SDL 視窗（4×）、32.768 kHz mixer、鍵盤輸入、`<rom stem>.sav` 自動載入與原子寫回 | ✅ |

> **測試說明**：本機開發樹驗證涵蓋單元測試、雙 backend differential 與外部硬體測試 ROM（Memory 1552/1552、DMA 1256/1256、BIOS math 615/615 等）。公開 repo 不含 `tests/`、`test-rom/` 與 `src/*_tests.rs`，因此公開 clone 執行 `cargo test` 為 0 tests。

已知邊界與近似（完整對照見 [`docs/spec/GBATEK_INDEX.md`](docs/spec/GBATEK_INDEX.md)）：

- `SOUNDBIAS` PWM 解析度（9／8／7／6-bit）已模擬；`BIAS level` 因 AC coupling 不套用 DC offset；wave RAM bank 切換時序尚未完整模擬。
- Timing 採 mGBA active-region accounting；部分 timer count-up／IRQ latency 與 BIOS／SIO 邊界仍以硬體測試 ROM 持續校準。
- `step_cycles()` 的 CPU 指令預算不超額，但 DMA／IRQ 服務額外 cycle 仍可能使總執行數略高於請求上限。

## 目錄結構

```text
（專案根目錄 = gbaemu 套件根）
  __init__.py / __main__.py  # 公開匯出與 python -m gbaemu 入口
  api_types.py               # 公共型別（唯一權威定義）
  emulator.py                # Python reference Emulator／views／InputPort
  native.py                  # NativeEmulator（Rust core facade）與 open_emulator()
  config.py / timing.py      # 設定驗證、config hash、clock／PPU 常數
  events.py / errors.py / log.py / breakpoints.py
  cli.py / main.py           # CLI 子命令與 PyBoy 風格主程式
  pyproject.toml / setup.py  # 套件設定與 pure／native wheel hook
  AGENTS.md / clippy.toml    # 信任金字塔工程規範與 Clippy 禁用清單
  cpu/                       # Python reference ARM7TDMI 解碼／執行／cycle 模型
  bus/                       # Python reference address bus、region、I/O、存取成本
  memory/                    # WRAM／VRAM／Palette／OAM、cartridge、save media
  video/                     # PPU 時序、Mode 0–5 renderer、framebuffer、tilemap
  audio/                     # PSG 四聲道＋DMA Sound（FIFO A/B、32.768 kHz PCM）
  devices/                   # DMA0–3、timers、interrupts、keypad
  hle/                       # post-boot、SWI 0x00–0x2A、BIOS 讀取保護
  rl/                        # env.py（GBAEnv）、rollout.py、wrappers.py（GbaApp）
  state/                     # 90-byte snapshot header 與九段 payload 解析
  crates/
    gbaemu-core/             # 純 Rust 硬體核心（lib.rs、cpu/、bus/、ppu.rs、renderer.rs、snapshot.rs、sound.rs、sha256.rs）
    gbaemu-python/           # PyO3 adapter（匯出 gbaemu._native::NativeCore）
  tools/build_wheel.py       # 建置平台 native wheel 的打包腳本
  docs/                      # 公開文件（見 docs/README.md）
  .github/workflows/         # Rust lint、Python lint 與 wheel 發行 workflow
  rom/                       # 僅含 README；使用者自備 ROM（.gitignore）
```

## 安裝

需求：**Python 3.11+**（開發與測試包含 3.14 free-threaded `3.14t`）。核心模擬器零外部依賴；RL 需要 `numpy`（可選 `gymnasium`），GUI 需要 `pygame-ce`。建置 Rust native extension 需要 **Rust 1.100.1+（edition 2024）** 與 `maturin`。

### 一般安裝（site-packages）

```powershell
# 從原始碼安裝（純 Python reference）
pip install ".[rl,ui]"

# 或安裝已建置的 platform native wheel（內含 gbaemu._native）
pip install dist\gbaemu-0.1.0-cp314-cp314t-win_amd64.whl
```

> wheel 檔名含 `cp314-cp314t` 僅適用 CPython 3.14 free-threaded；其他 Python 版本（3.11–3.14）請安裝對應版本 wheel，或直接 `pip install .` 使用純 Python reference fallback。

### 開發環境

```powershell
python -m venv venv
.\venv\Scripts\python.exe -m pip install -e ".[rl,ui,dev]"
```

### 建置 Rust Native Core（建議）

`GbaApp` 預設使用 `GBAEMU_BACKEND=auto`，有 `gbaemu._native` 時優先啟用 Rust `NativeEmulator`（比 Python reference 快數十倍）：

```powershell
.\venv\Scripts\python.exe -m pip install maturin wheel
.\venv\Scripts\python.exe tools\build_wheel.py
```

完成後 `_native.pyd`（Linux／macOS 為 `.so`／`.dylib`）會複製到專案根目錄，並於 `dist/` 產生含 platform tag 的 wheel。無 extension 時自動退回 Python reference，亦可用 `$env:GBAEMU_BACKEND="python"` 或 `"rust"` 明確指定。詳細打包與發行流程見 [`docs/guides/PACKAGING.md`](docs/guides/PACKAGING.md)。

## 快速開始

### GUI／PyBoy 風格入口

```powershell
# 指定 ROM 路徑（main.py 可複製到任意目錄執行）
python main.py "D:\games\some_game.gba"

# 或以環境變數指定
$env:GBAEMU_ROM = "D:\games\some_game.gba"
python main.py

# 不指定時自動搜尋目前目錄與 rom/ 下的 .gba
python main.py
```

程式呼叫方式（完整 API 見 [`docs/API.md`](docs/API.md)）：

```python
from gbaemu import GbaApp

rom = r"D:\games\some_game.gba"
app = GbaApp(rom, window="SDL3", sound="100")
try:
    while app.tick():
        pass
finally:
    app.stop()  # 遊戲有寫入存檔時自動原子寫回 <rom stem>.sav
```

- `window="null"` 為 headless；`window="SDL3"` 需要 `pygame-ce` 與可用顯示環境，開啟失敗預設拋出 `GbaEmuError`（設 `GBAEMU_ALLOW_HEADLESS=1` 才退回 headless）。
- 鍵盤對應：方向鍵、`Z`（A）、`X`（B）、`Enter`（START）、`Backspace`（SELECT）、`A`（L）、`S`（R）；關閉視窗時 `tick()` 回傳 `False`。
- **存檔規則**：自動偵測 SRAM 32 KiB／Flash 64 & 128 KiB／EEPROM 512 B & 8 KiB，寫於 ROM 同目錄 `<rom stem>.sav`（亦相容讀取舊式 `<rom 全名>.sav`），且僅在遊戲真正寫入備份記憶體時更新；需要強制寫回可呼叫 `app.save_battery()`。

### CLI

```powershell
# 檢視 ROM header
.\venv\Scripts\python.exe -m gbaemu inspect-rom "D:\games\some_game.gba" --json

# headless 執行、記憶體 dump、CPU trace、重播 input trace
.\venv\Scripts\python.exe -m gbaemu run "D:\games\some_game.gba" --frames 600 --no-video --json
.\venv\Scripts\python.exe -m gbaemu dump-memory "D:\games\some_game.gba" --address 0x02000000 --size 256
.\venv\Scripts\python.exe -m gbaemu trace "D:\games\some_game.gba" --from 0x08000000 --cycles 10000
.\venv\Scripts\python.exe -m gbaemu replay "D:\games\some_game.gba" --input inputs.jsonl
```

### RL（Gymnasium 風格與批次 Rollout）

```python
from gbaemu.rl import ActionSpec, GBAEnv, GBAEnvConfig, ObservationConfig

env = GBAEnv(
    r"D:\games\some_game.gba",
    config=GBAEnvConfig(
        observation=ObservationConfig(source="screen", grayscale=True, resize=(84, 84)),
        action=ActionSpec(mode="multi_binary"),
        frame_skip=4,
    ),
)
obs, info = env.reset(seed=0)
obs, reward, terminated, truncated, info = env.step([0] * 10)
```

Multi-process rollout 與可重現 trace replay：

```python
from gbaemu.rl import replay_trace, run_rollout, run_rollouts

actions = [[0] * 10, [1] + [0] * 9, [0] * 10]
result = run_rollout(r"D:\games\some_game.gba", actions, seed=7)
same = replay_trace(r"D:\games\some_game.gba", result.trace, seed=7)
assert same.final_state_hash == result.final_state_hash

results = run_rollouts(
    r"D:\games\some_game.gba",
    [(actions, 1), (actions, 2)],
    workers=2,  # ProcessPoolExecutor；1 = 單行程
)
```

- `GBAEnv` 預設 `reward=0.0`、`terminated=False`，`truncated` 由 `max_episode_steps` 控制；`save_state()`／`load_state()` 支援 snapshot branching。
- Rust `NativeEmulator` 同樣支援 `step_cycles()`、`run_until()`、`cpu.set_breakpoint()`，且 `run_frame()` 透過 `py.detach()` 釋放 GIL，在 CPython 3.14t 下可多執行緒並行。

## 開發與品質門禁

本專案依 [`AGENTS.md`](AGENTS.md) 的五層**信任金字塔（Trust Pyramid）**規範執行自動化門禁（完整流程見 [`docs/guides/DEVELOPMENT.md`](docs/guides/DEVELOPMENT.md)）：

```powershell
# Rust lint／format（與 .github/workflows/rust.yml 一致）
cargo fmt --manifest-path crates/gbaemu-core/Cargo.toml --check
cargo fmt --manifest-path crates/gbaemu-python/Cargo.toml --check
cargo clippy --manifest-path crates/gbaemu-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path crates/gbaemu-python/Cargo.toml --all-targets -- -D warnings

# Python lint／format／type check（與 .github/workflows/python.yml 一致）
.\venv\Scripts\python.exe -m ruff check .
.\venv\Scripts\python.exe -m ruff format --check .
.\venv\Scripts\python.exe -m mypy .

# 本機具備測試資產時執行
.\venv\Scripts\python.exe -m pytest tests -q
cargo test --manifest-path crates/gbaemu-core/Cargo.toml
```

- **Rust 強制約束**：`unsafe_code = "forbid"`、禁止 `unwrap`/`expect`/`panic`/`todo`/`unreachable`/`Rc<RefCell>`/wall-clock timing/`#[allow]`；`.github/workflows/rust.yml` 的 `Code comment policy` 強制 `.rs` 程式碼註解僅允許 `///`、`//!` 或具名 tag（`GBATEK`、`mGBA`、`suite`、`Python`、`HARDWARE`、`SAFETY`、`TODO(<owner>)`），並禁止 `/* */` 與 inline trailing comment。
- **Python 強制約束**：由 `ruff`（`E`/`F`/`I`/`UP`/`B`/`SIM`/`BLE`/`ARG`/`ERA`）與 `mypy` 檢查；公開 repo 不含測試檔，CI 僅掃描 tracked files。

## 文件索引

- 文件導覽與權威分工表：[`docs/README.md`](docs/README.md)
- Python API 參考：[`docs/API.md`](docs/API.md)
- 系統架構與 Rust 程式碼慣例：[`docs/architecture/ARCHITECTURE.md`](docs/architecture/ARCHITECTURE.md)
- Rust Native Core 與 PyO3 設計：[`docs/architecture/NATIVE_CORE.md`](docs/architecture/NATIVE_CORE.md)
- 設計規格：[`docs/spec/SPEC.md`](docs/spec/SPEC.md)
- GBATEK 對照與實作狀態：[`docs/spec/GBATEK_INDEX.md`](docs/spec/GBATEK_INDEX.md)
- 開發與硬體驗證流程：[`docs/guides/DEVELOPMENT.md`](docs/guides/DEVELOPMENT.md)
- 安裝與 Wheel 打包：[`docs/guides/PACKAGING.md`](docs/guides/PACKAGING.md)
- 工程品質與信任金字塔規範：[`AGENTS.md`](AGENTS.md)

## ROM／BIOS 與授權

本專案為 clean-room 實作，**不包含** Nintendo BIOS 或任何商業 ROM；使用前請自行確認所使用 ROM 的合法授權。

程式碼授權：**MIT**（見 [`LICENSE`](LICENSE)）。
