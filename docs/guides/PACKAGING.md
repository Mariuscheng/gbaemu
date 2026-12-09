# Package 形式、安裝與 Wheel 建置

本專案的開發樹採「**專案根目錄 = `gbaemu` 套件根**」（由 `pyproject.toml` 的
`package-dir = { gbaemu = "." }` 映射）。打包成 wheel 安裝後，`site-packages/gbaemu/`
只包含模擬器程式碼（與選配的 `_native` Rust extension）；ROM、測試、文件與本機工具皆
不會被打包。

## 安裝

### 1. 從原始碼安裝（純 Python backend）

```powershell
# 從專案根目錄（含 pyproject.toml）
.\venv\Scripts\python.exe -m pip install .

# 需要 RL（numpy + gymnasium）
.\venv\Scripts\python.exe -m pip install ".[rl]"

# 需要視窗與音訊輸出（pygame-ce）
.\venv\Scripts\python.exe -m pip install ".[ui]"

# 開發與 lint 工具（pytest、pillow、ruff、mypy）
.\venv\Scripts\python.exe -m pip install ".[dev]"
```

### 2. 建置純 Python Wheel（`py3-none-any`）

預設 `setup.py`（未設 `GBAEMU_NATIVE_WHEEL=1`）會排除 `_native.*`，產出任何 Python 3.11+
環境皆可安裝的純 Python wheel，執行時自動使用 Python reference backend：

```powershell
.\venv\Scripts\python.exe -m pip wheel . --no-deps -w dist
.\venv\Scripts\python.exe -m pip install dist\gbaemu-0.1.0-py3-none-any.whl
```

### 3. 建置含 Rust Native Extension 的 Platform Wheel

需要 Rust toolchain（1.100.1+，edition 2024）與 `maturin`：

```powershell
.\venv\Scripts\python.exe -m pip install maturin wheel
.\venv\Scripts\python.exe tools\build_wheel.py
```

`tools/build_wheel.py` 會依序執行：

1. 清除殘留的 `build/`、`*.egg-info`、`dist_native/`。
2. 以 `maturin build --release` 編譯 `crates/gbaemu-python`（PyO3 模組名 `_native`）。
3. 將產出的 `_native.pyd`（Windows）或 `.so`／`.dylib`（Linux／macOS）複製到套件根目錄。
4. 設定 `GBAEMU_NATIVE_WHEEL=1` 並執行 `pip wheel . --no-deps -w dist`，使 `setup.py` 的
   `has_ext_modules()` 回傳 `True`，產出含 platform tag 與 `_native` 的 `gbaemu-*.whl`。

CI 自動化定義於 `.github/workflows/wheels.yml`，會同時建置純 Python wheel 與 Windows x64
native wheels（Python 3.11–3.14／3.14t）。

## 安裝後的目錄與入口

```text
venv/
  Lib/site-packages/
    gbaemu/
      __init__.py  __main__.py  api_types.py  breakpoints.py  cli.py
      config.py    emulator.py  errors.py     events.py       log.py
      main.py      native.py    timing.py
      _native.pyd  # 僅 native wheel 包含（Linux/macOS 為 .so/.dylib）
      audio/  bus/  cpu/  devices/  hle/  memory/  rl/  state/  video/
    gbaemu-0.1.0.dist-info/
```

**不會**安裝進 wheel：`tests/`、`rom/`、`docs/`、`crates/`、`tools/` 與任何本機私有資產。
ROM 與選配 BIOS 需放在使用者自己的工作目錄，並以參數指定路徑。

安裝後的 CLI 與入口：

- `gbaemu inspect-rom <rom> --json`（console script → `gbaemu.cli:main`）
- `python -m gbaemu inspect-rom <rom> --json`
- `python -m gbaemu.main`（ROM 路徑相對於目前工作目錄）

## 安裝後快速驗證

完整的 `GbaApp`、`GBAEnv` 與 `NativeEmulator` 用法請參閱 [`docs/API.md`](../API.md)。
安裝後可在任意工作目錄測試：

```python
from gbaemu import GbaApp

app = GbaApp("roms/game.gba", window="SDL3", sound="100")
while app.tick():
    pass
app.stop()
```

- **Backend 選擇**：`GbaApp` 預設 `GBAEMU_BACKEND=auto`（有 `gbaemu._native` 優先用
  Rust `NativeEmulator`，沒有時自動退回 Python `Emulator`）；顯式設定
  `GBAEMU_BACKEND=rust` 時若未安裝 native extension 會明確報錯。
- **視窗模式**：`window="null"` 為 headless；`window="SDL3"` 需要 `pygame-ce` 與可用
  顯示環境，開啟失敗預設會拋出 `GbaEmuError`（設定 `GBAEMU_ALLOW_HEADLESS=1` 才退回
  headless）。
- **BIOS 與 `.sav`**：預設以內建進階 HLE 啟動，不需真實 BIOS；`.sav` 存檔寫在 ROM 旁
  （`<rom stem>.sav`），由 `stop(save=True)`（在有寫入時）或 `save_battery()` 寫回。

## 匯入順序（開發樹 vs 已安裝環境）

| 執行位置 | `import gbaemu` 解析 |
|---|---|
| repo root 執行 `main.py` | 偵測同層有 `__init__.py`，把父目錄插入 `sys.path` 最前 → 使用工作樹 |
| repo root 執行 `pytest` | pytest 推導套件 root → 使用工作樹 |
| 其他目錄／已安裝環境 | `site-packages/gbaemu` |
| repo root 直接 `python -c "import gbaemu"` | 可能找不到外層目錄；可設 `PYTHONPATH=<父目錄>` 或切換到其他目錄執行 |

## 版本與相容性

- **套件版本**：定義於 `pyproject.toml`／`gbaemu.__version__`（目前 `0.1.0`）。
- **Snapshot 格式**：版本定義於 `state/snapshot.py` 的 `SNAPSHOT_FORMAT_VERSION`（Rust
  core 同步維護同一版），並驗證 ROM SHA-256、config SHA-256 與 CRC-32。版本、ROM 或
  config 不符時分別拋出 `SnapshotVersionError`、`SnapshotRomMismatchError`、
  `SnapshotConfigMismatchError`。
- **`.sav` 格式**：由 `memory/savedata.py` 與 Rust `bus/savedata.rs` 決定（SRAM 32 KiB、Flash
  64／128 KiB、EEPROM 512 B／8 KiB），與套件版本無關。

## 建置注意事項

- `pyproject.toml` 明確列出 `packages` 且 `include-package-data = false`，避免本機測試、
  ROM 或文件誤入 wheel。
- `tools/build_wheel.py` 會自動清掉舊的 `build/` 與 `*.egg-info`；手動執行 `pip wheel`
  前亦建議先移除 `build/`，避免殘留舊版檔案被打包。
- 若曾在本機執行 `tools/build_wheel.py`，專案根目錄會留下 `_native.pyd`（已被 `.gitignore`
  忽略）；接著手動建置純 Python wheel 時，預設 `setup.py` 會自動透過
  `exclude_package_data` 將其排除。
