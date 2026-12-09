# Native Core 設計（Rust + PyO3）

本文件聚焦於 **Rust native core 的內部結構、PyO3 介面契約、timing／renderer／sound 實作與 build 流程**。
全系統架構、Python reference 對照、Rust 程式碼慣例與 Cython 退場脈絡見
[`ARCHITECTURE.md`](ARCHITECTURE.md)。

## Crate 結構

專案使用兩個獨立建置的 Rust crate（無 Cargo workspace，兩邊的 `[lints]` 保持同步，共用 repo root 的 `clippy.toml`）：

```text
crates/
  gbaemu-core/                  # 純 Rust 硬體核心（零外部 crate 依賴）
    Cargo.toml                  # lib: gbaemu_core
    src/
      lib.rs                    # Core、CoreConfig、TimingModel、BootMode、CoreError、run_frame()/step()
      cpu/
        mod.rs                  # Cpu、CpuError、banked registers、例外／IRQ、snapshot、bus 讀寫 helper
        arm.rs                  # ARM（32-bit）指令解碼與執行
        thumb.rs                # THUMB（16-bit）指令解碼與執行
        cycles.rs               # Legacy／mGBA cycle accounting 與 SWI timing
        hle.rs                  # BIOS SWI 0x00–0x2A HLE 實作與數學查表
      bus/
        mod.rs                  # Bus、BusError、Region、memory map、I/O、WAITCNT/prefetch、IRQ、keypad
        dma.rs                  # DMA0–3 與 FIFO special timing
        timers.rs               # Timer0–3 prescaler／cascade／snapshot
        savedata.rs             # SaveKind 偵測與 SRAM／Flash／EEPROM 狀態機
      ppu.rs                    # Ppu scanline 狀態機、VCOUNT/DISPSTAT、HBlank/VBlank/VCount IRQ
      renderer.rs               # PPU 軟體畫面合成（Mode 0–5、OBJ、Window、Mosaic、Blending）
      snapshot.rs               # 90-byte header＋九段 payload snapshot 序列化與還原
      sound.rs                  # Sound：PSG 四聲道 + DMA Sound FIFO A/B、32.768 kHz 混音
      sha256.rs                 # 無外部依賴的 SHA-256（snapshot header 用）

  gbaemu-python/                # PyO3 adapter（依賴 gbaemu-core + pyo3）
    Cargo.toml                  # cdylib: gbaemu_native（maturin 模組名 _native）
    pyproject.toml              # maturin build-backend
    src/
      lib.rs                    # #[pymodule] _native，匯出 #[pyclass] NativeCore
```

- `gbaemu-core` 內部**完全不依賴 PyO3，也不回呼 Python**；所有硬體狀態集中在單一 `Core` struct。
- `gbaemu-python` 只負責 FFI 邊界轉換與錯誤映射（`CoreError`/`CpuError` → `PyValueError`），由 Python 層的 [`native.py`](../../native.py) 包裝成高階 `NativeEmulator`。

## HLE BIOS（production 預設）

專案不以真實 BIOS 為執行前提。Rust core 內建進階 HLE：

- **post-boot**：SP、mode、PC、IRQ 狀態、`0x02000000` header copy 與 GBATEK 文件化初值一致。
- **SWI 0x00–0x2A**：Div、CpuSet／CpuFastSet、Bg／ObjAffineSet、BitUnPack、LZ77／RL／Huffman 等；未支援者回傳 `CpuError::HleUnsupported(u8)`。
- **IRQ stub 與 BIOS 讀取保護**：維持 `pc_in_bios` 可觀測語意；無真實 BIOS 檔案時提供文件化近似值。
- **選配真實 BIOS**：`NativeCore::load_bios(data)` 允許載入最多 16 KiB 真實 BIOS bytes；HLE 開機流程不變，只供應 BIOS 視窗讀值（例如測試 ROM 檢查 BIOS 讀取行為）。

## PyO3 邊界（`gbaemu._native::NativeCore`）

目前實作於 `crates/gbaemu-python/src/lib.rs` 的主要方法：

```python
core = NativeCore(rom_bytes, config_sha_32bytes, functional=False)
core.load_bios(bios_bytes)  # 選配，<= 16 KiB
core.set_render_enabled(True)
core.set_sound_enabled(True)
core.set_keyinput(mask)  # 10-bit active-low KEYINPUT

cycles, frame_index, halted, if_flags = core.run_frame(render=True)  # py.detach 釋放 GIL
fb_bytes = core.framebuffer()  # PyBytes（240*160*3 RGB888）
pcm_bytes = core.take_audio()  # PyBytes（32.768 kHz s16le stereo）

core.read8(addr) / core.read16(addr) / core.read32(addr)
core.write8(addr, val) / core.write16(addr, val) / core.write32(addr, val)
core.region("ewram")  # bios/ewram/iwram/io/palette/vram/oam/rom/sram

state_bytes = core.save_state()  # 完整 90-byte header + 9 段 payload
core.load_state(state_bytes)
core.save_kind()  # none/sram/flash64/flash128/eeprom512/eeprom8k
core.save_ram() / core.load_save_ram(data)
core.step() / core.peek_cycles()  # 單步與 cycle 預算守衛（breakpoint / run_until 用）
```

### 邊界現況與後續優化項

| 項目 | 目前實作 | 後續優化方向 |
|---|---|---|
| 熱路徑邊界 | `run_frame()` 一次跑滿 280,896 cycles，不在 frame 內回呼 Python | 維持單一 frame 邊界 |
| GIL | `run_frame()` 已以 `py.detach()` 釋放 GIL，支援多執行緒與 3.14t | 維持單獨 `Core` 實例無鎖並行 |
| Framebuffer／Bytes | `framebuffer()`／`take_audio()`／`save_state()`／`region()`／`save_ram()` 直接回傳 `PyBytes` | 視需求補零拷貝 buffer protocol／memoryview |
| Debug／Events | 無 Rust event ring；有 breakpoint 或 `run_until()` 時由 Python 逐指令呼叫 `step()` | 以 Rust ring buffer 在邊界一次回傳事件 |
| 渲染開關 | `NativeEmulator.step_frame(render=...)` 已透傳至 Rust `CoreConfig.render` | 與 Python reference `VideoMode.FRAMEBUFFER` 語意一致 |

## Timing Model

- **`CoreConfig.functional = false`（預設，`TimingModel::Mgba`）**：硬體 waitstate 模型——IWRAM 1 cycle、EWRAM（16-bit bus）3／6、VRAM／Palette 2、ROM 依 `WAITCNT`（含 prefetch／stall）與 mGBA 式 active-region accounting。GUI（`GbaApp`）與硬體 timing 測試皆使用此模式。
- **`CoreConfig.functional = true`（`TimingModel::Legacy`）**：近似模式（記憶體存取視為 1 cycle），與 Python reference 的 `TimingMode.FUNCTIONAL` 對齊。
- `NativeEmulator` 會依 `EmulatorConfig.timing is TimingMode.FUNCTIONAL` 自動將對應的 `functional` 旗標傳給 `NativeCore`，確保雙 backend 在相同設定下可 lockstep 比對。

## Renderer（Rust 實作）

位於 `crates/gbaemu-core/src/renderer.rs` 與 `ppu.rs`：

1. **逐 scanline 繪製**：`Ppu::advance()` 在每條可見 scanline（0–159）進入 HBlank 時記錄行號至 `completed_lines`；`Core::step()` 於 IRQ 檢查後呼叫 `render_completed_scanlines()` 逐線繪製，讓 mid-frame raster effect 與硬體一致。若整個 frame 沒有任何逐線事件，才在 frame 尾端整張重畫。
2. **OBJ 預篩選**：`collect_line_sprites()` 每條 scanline 只掃描一次 OAM（含 affine 邊界與 mosaic），避免在 pixel loop 內逐像素掃描 128 個 OAM entry。
3. **OBJ vs BG 同 priority**：依 GBATEK Video/OBJ「Priority」，`consider_obj!` 以 `<=` 比較確保同優先權時 OBJ 覆蓋 BG0–3。
4. **BLDCNT 效果模式**：bit 6–7 為 2-bit mode（0=none、1=alpha、2=變亮、3=變暗），2nd target 在 bit 8–13；同時支援正常 window 與 OBJ window（attr0 mode 2）。
5. **Bitmap modes（3／4／5）**：以 BG2 實作並疊加 OBJ（tile 512–1023）、window、alpha／fade；Mode 4 的 index 0 透明；Mode 5 限左上 160×128，其餘顯示 backdrop。
6. **輸出格式**：直接寫入 packed RGB888 `Core::framebuffer`（240×160×3）。

## Audio（Rust 實作）

位於 `crates/gbaemu-core/src/sound.rs`（與 Python `audio/sound.py` 同演算法）：

- PSG 四聲道（Square 1/2、Wave、Noise）內部 262.144 kHz（每 64 CPU cycles 一次 tick），frame sequencer 512 Hz（length 256 Hz、sweep 128 Hz、envelope 64 Hz）。
- DMA Sound FIFO A/B 由 Timer 0/1 溢位取樣。
- 每 512 CPU cycles 輸出 1 個 32.768 kHz s16le stereo sample，於 frame 邊界由 `take_audio()` 取出。

## Snapshot 格式

- `Core::save_state_with_hashes(rom_sha, config_sha)` 直接產生完整的 **90-byte little-endian header（`GEMU` magic、version 1、emu_ver、ROM SHA-256、config SHA-256、payload length、CRC-32）＋ 9 段 payload**（`CPU`、`BUS`、`PPU`、`DMA`、`TMR`、`IRQ`、`KEY`、`CRT`、`SCH`）。
- 不使用會隨版本漂移的自動序列化格式（如 `serde` 預設編碼）；所有欄位以明確 little-endian helper 編解碼，與 Python `state/snapshot.py` 格式完全一致且可互通。
- `NativeEmulator.load_state()` 會先用 Python `parse_snapshot()` 檢查 ROM／config SHA-256，再交由 Rust `Core::load_state()` 驗證 CRC 與還原各子系統狀態。

## Build 與 Wheel 流程

最簡建置方式（詳見 [`PACKAGING.md`](../guides/PACKAGING.md)）：

```powershell
.\venv\Scripts\python.exe tools\build_wheel.py
```

腳本步驟：

1. 清除殘留的 `build/`、`*.egg-info`、`dist_native/`。
2. 執行 `maturin build --release --manifest-path crates/gbaemu-python/Cargo.toml`。
3. 從產出的 native wheel 抽出 `_native.pyd`（或 `.so`／`.dylib`）放到套件根目錄，讓開發樹可直接 `import gbaemu._native`。
4. 設定 `GBAEMU_NATIVE_WHEEL=1` 並執行 `pip wheel . --no-deps -w dist`，產生含 platform tag 的 `gbaemu-*.whl`。

CI 自動化：

- `.github/workflows/rust.yml`：執行兩個 crate 的 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 與 `Code comment policy`。
- `.github/workflows/wheels.yml`：同時建置純 Python wheel（`py3-none-any`）與各 Python 版本（3.11–3.14 / 3.14t）的 Windows native wheel。
