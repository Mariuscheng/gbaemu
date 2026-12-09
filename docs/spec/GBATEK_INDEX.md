# GBATEK 對照索引與實作狀態

本文件是 `gbaemu` 的 **GBATEK 硬體對照與目前實作狀態的唯一權威索引**，將每個子系統
對應到 GBATEK 章節、Python reference 模組與 Rust native 模組。目的不是複製 GBATEK
原文，而是讓「硬體語意 → 模組 → 驗證」可追溯。

- 上游：<https://problemkaputt.de/gbatek.htm>
- GBA-only Markdown 鏡像：<https://rust-console.github.io/gbatek-gbaonly/>
- 本地 GBATEK 鏡像屬本機開發資產，不在公開 repo；開發時自行準備。
- 路徑皆相對於專案根目錄（根目錄本身就是 `gbaemu` 套件，沒有內層 `gbaemu/`）。

## 使用規則

1. 每個非直觀硬體行為，原始碼註解須依 [`AGENTS.md`](../../AGENTS.md) 加上具名 tag，例如
   `// GBATEK: <章節名>` 或 `# GBATEK: <章節名>`。
2. 新增／修改硬體行為時，同步更新本表（不在其他文件重複維護實作狀態清單）。
3. GBATEK 鏡像與上游衝突時，以上游為研究依據；實際硬體行為仍以硬體測試 ROM 實測為最終
   判準。
4. 開發、lint 與硬體驗證流程見 [`DEVELOPMENT.md`](../guides/DEVELOPMENT.md)。

## 子系統對照表

| 子系統 | Python reference 模組 | Rust native 模組 | GBATEK 章節 | 關鍵章節 | 實作狀態 |
|---|---|---|---|---|---|
| Memory map、bus 寬度、鏡像 | `bus/address_bus.py`、`bus/regions.py`、`bus/access.py`、`memory/wram.py` | `crates/gbaemu-core/src/bus/mod.rs` | `02-memory-map` | GBA Memory Map；Address Bus Width；VRAM/OAM/Palette Access | ✅ 雙 backend 實作 |
| 時序（clock、S/N/I、wait state、prefetch、contention） | `timing.py`、`bus/access.py`、`cpu/cycles.py`、`video/ppu.py` | `crates/gbaemu-core/src/bus/mod.rs`、`cpu/cycles.rs`、`ppu.rs` | `15-arm-cpu`、`02-memory-map`、`11-system-control`、`04-video` | ARM CPU Instruction Cycle Times；WAITCNT；GamePak Prefetch；Video Contention | ✅ 雙 backend 支援 `FUNCTIONAL` 與 `TIMED`（mGBA accounting）；8-entry prefetch refill 與 contention 為確定性近似 |
| I/O map 與暫存器語意 | `bus/io.py`、`bus/address_bus.py` | `crates/gbaemu-core/src/bus/mod.rs` | `03-io-map` | GBA I/O Map；LCD I/O Registers | ✅ 雙 backend 實作（PPU／DMA／timer／sound 委派） |
| LCD／PPU／顯示模式 | `video/ppu.py`、`video/renderer.py`、`video/framebuffer.py`、`memory/vram.py` | `crates/gbaemu-core/src/ppu.rs`、`renderer.rs` | `04-video` | LCD Control／Interrupts；BG Control／Affine；OBJ；Window；Blending | ✅ 雙 backend 實作 Mode 0–5、sprites、affine、window（含 OBJ window）、mosaic、alpha／fade 與 **HBlank 逐 scanline 合成** |
| 音訊（PSG＋DMA Sound） | `audio/sound.py`、`devices/dma.py`、`devices/timers.py` | `crates/gbaemu-core/src/sound.rs`、`bus/mod.rs` | `05-sound` | GBA Sound Controller；Sound Channel 1–4；Sound FIFO | ✅ 雙 backend 實作 PSG 四聲道（262.144 kHz／512 Hz sequencer）＋ FIFO A/B（Timer 0/1 溢位取樣）→ 32.768 kHz s16le stereo 混音 |
| Timers／prescaler／cascade | `devices/timers.py`、`timing.py` | `crates/gbaemu-core/src/bus/timers.rs` | `06-timers` | GBA Timers；TM0CNT_L；TM0CNT_H | ✅ 雙 backend 實作 |
| DMA0–3／時機／FIFO DMA | `devices/dma.py`、`bus/io.py` | `crates/gbaemu-core/src/bus/dma.rs`、`lib.rs` | `07-dma` | GBA DMA Transfers；Special features；Sound DMA | ✅ 雙 backend 實作（含即時啟動延遲、VBlank／HBlank、FIFO special timing） |
| Serial／link cable | （不支援） | （不支援） | `08-communication` | GBA Communication | 非目標範圍（[`SPEC.md`](SPEC.md) §1） |
| Keypad／KEYINPUT／KEYCNT | `devices/keypad.py`、`bus/io.py`、`emulator.py` | `crates/gbaemu-core/src/bus/mod.rs` | `09-keypad` | GBA Keypad Input；KEYINPUT；KEYCNT | ✅ 雙 backend 實作 |
| Interrupts／IME／IE／IF／stack | `devices/interrupts.py`、`cpu/arm7tdmi.py`、`hle/postboot.py`、`bus/io.py` | `crates/gbaemu-core/src/cpu/mod.rs`、`bus/mod.rs` | `10-interrupts` | GBA Interrupt Control；BIOS Interrupt handling；03007FXX | ✅ 雙 backend 實作（含 2-cycle 延遲與 HLE IRQ stub） |
| System control／WAITCNT／POSTFLG／prefetch | `bus/address_bus.py`、`cpu/cycles.py` | `crates/gbaemu-core/src/bus/mod.rs` | `11-system-control` | WAITCNT；POSTFLG；GBA GamePak Prefetch | ✅ 雙 backend 實作 WAITCNT 與 prefetch |
| Cartridge header／save media | `memory/cartridge.py`、`memory/savedata.py` | `crates/gbaemu-core/src/bus/savedata.rs`、`crates/gbaemu-python/src/lib.rs` | `12-cartridges` | GBA Cartridge Header；Backup Media；Complement check | ✅ 雙 backend 實作 SRAM／Flash64／Flash128／EEPROM512／EEPROM8K，`<rom stem>.sav` 寫回 |
| CGB compatibility | （不支援） | （不支援） | `13-cgb-compatibility` | CGB Compatibility | 非目標範圍（[`SPEC.md`](SPEC.md) §1） |
| Unpredictable behavior | （研究參考） | （研究參考） | `14-unpredictable` | Unpredictable Things | 參考；不主動模擬 |
| ARM7TDMI／ARM／THUMB 指令 | `cpu/registers.py`、`cpu/arm7tdmi.py`、`cpu/arm.py`、`cpu/thumb.py`、`cpu/conditions.py` | `crates/gbaemu-core/src/cpu/mod.rs`、`arm.rs`、`thumb.rs` | `15-arm-cpu` | ARM CPU Register Set；ARM 32bit／16bit Instruction Set | ✅ 雙 backend 實作（未支援 opcode 回傳 typed error） |
| BIOS／SWI／HLE | `hle/postboot.py`、`hle/swi_table.py`、`hle/swi_impl.py`、`hle/swi_math.py`、`hle/bios_read_protect.py` | `crates/gbaemu-core/src/cpu/hle.rs`、`lib.rs` | `16-bios` | BIOS Function Summary；Arithmetic；Decompression；SWI | ✅ 進階 HLE（0x00–0x2A；SoundDriver 系列依 strict/lenient 處理）；另支援選配載入 16 KiB 真實 BIOS 供應讀值 |
| Connectors／周邊 | （不支援） | （不支援） | `17-connectors` | GBA Connectors | 非目標範圍 |

## 上層與介面模組對照（非 GBATEK）

| 項目 | 模組 | 對應規格／文件 |
|---|---|---|
| `GBAEnv`、observation／action／frame skip／truncation | `rl/env.py` | [`SPEC.md`](SPEC.md) §5.8、§7；[`API.md`](../API.md) §11 |
| PyBoy 風格 `GbaApp`／`Screen` facade | `rl/wrappers.py`、`main.py` | [`SPEC.md`](SPEC.md) §6；[`API.md`](../API.md) §12 |
| Multi-process rollout 與 trace replay | `rl/rollout.py` | [`API.md`](../API.md) §11 |
| 公共型別（唯一權威） | `api_types.py` | [`SPEC.md`](SPEC.md) §5 |
| Rust PyO3 facade | `native.py`、`crates/gbaemu-python/src/lib.rs` | [`NATIVE_CORE.md`](../architecture/NATIVE_CORE.md)；[`API.md`](../API.md) §10 |
| Snapshot／branching | `state/snapshot.py`、`emulator.py`、`crates/gbaemu-core/src/snapshot.rs` | [`SPEC.md`](SPEC.md) §5.7、§7.4；[`API.md`](../API.md) §9 |

## 目前實作狀態與已知近似

| 行為 | 狀態 | 說明 |
|---|---|---|
| Memory map／EWRAM／IWRAM 鏡像 | ✅ | 256 KiB／32 KiB，modulo 鏡像 |
| ROM 三個 32 MiB 視窗 | ✅ | `0x08000000`／`0x0A000000`／`0x0C000000` 互為鏡像 |
| Palette／OAM／VRAM 8-bit 寫入 | ✅ | Palette／BG VRAM 複製；OBJ VRAM／OAM 忽略 |
| BIOS 讀取與 HLE | ✅ | HLE post-boot＋`pc_in_bios` 讀取保護；production 不依賴真實 BIOS（可選配載入 16 KiB 真實 BIOS 供讀取） |
| I/O 暫存器 | ✅ | PPU／DMA／timer／sound 委派；其餘 raw storage |
| SRAM／Flash／EEPROM | ✅ | 8-bit bus；wide store 只寫 1 byte；`<rom stem>.sav` 自動載入與 dirty 寫回 |
| ROM header | ✅ | complement check＋fixed value；不驗證 Nintendo logo（clean-room） |
| SWI dispatch | ✅ | 0x00–0x2A 定義於 `hle/swi_table.py`；0x2B+ 一律 `HleUnsupportedSwiError` |
| Snapshot | ✅ | 90-byte header＋九段 payload、CRC-32、ROM／config SHA-256，Python 與 Rust 格式互通 |
| PPU 合成時機 | ✅ | 雙 backend 皆已實作 HBlank 逐 scanline 繪製，支援 mid-frame raster effects |
| 音訊（PSG＋DMA Sound） | ✅ | 雙 backend 皆實作 PSG 四聲道＋FIFO A/B 32.768 kHz 混音；`SOUNDBIAS` 細節採近似 |
| Video contention | ✅ 近似 | 可視期間固定 +1 waitstate（硬體為同時存取才插入） |
| Prefetch | ✅ 近似 | prefetch-on 循序 fetch 1 cycle；off 的 1S→1N bug；8-entry refill 未逐 halfword 模擬 |
| Huffman（SWI 0x13） | ⚠ | 需補獨立測試向量驗證邊界情況 |
| 指令週期校準 | ⚠ | 部分邊界指令（如 B/BL、STM n=2）仍以硬體 test ROM 持續校準 |
| Rust PyO3 邊界最佳化 | ⚠ | 已實作 `py.detach()` 釋放 GIL、`PyBytes` 與 `render` 透傳；尚無零拷貝 memoryview 與 Rust event ring（見 [`NATIVE_CORE.md`](../architecture/NATIVE_CORE.md)） |

## 參考資料

- GBATEK：<https://problemkaputt.de/gbatek.htm>
- GBA-only Markdown mirror：<https://rust-console.github.io/gbatek-gbaonly/>
- PyBoy 公開 API 形狀（只參考使用方式，不複製程式碼）：<https://docs.pyboy.dk/api/index.html>
