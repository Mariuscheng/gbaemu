//! GBA memory map、I/O 暫存器、WAITCNT／prefetch、DMA、timers、IRQ 與備份媒體。
//!
//! 位址與 GBATEK 的 GBA memory map 一致：
//! - BIOS 0x0000_0000..0x0000_3FFF（read-only）
//! - EWRAM 0x0200_0000..0x0203_FFFF，256 KiB mirror
//! - IWRAM 0x0300_0000..0x0300_7FFF，32 KiB mirror
//! - IO 0x0400_0000..0x0400_03FF
//! - Palette 0x0500_0000..0x0500_03FF
//! - VRAM 0x0600_0000..0x0601_7FFF
//! - OAM 0x0700_0000..0x0700_03FF
//! - ROM 0x0800_0000..0x0DFF_FFFF（mirror）
//! - SRAM/Flash 0x0E00_0000..0x0E00_FFFF（8-bit）

use crate::ppu::Ppu;
use crate::sound::Sound;
use crate::{SnapshotReader, put_u32};

pub(crate) const EWRAM_SIZE: usize = 0x40000;
pub(crate) const IWRAM_SIZE: usize = 0x8000;
pub(crate) const IO_SIZE: usize = 0x400;
pub(crate) const PALETTE_SIZE: usize = 0x400;
pub(crate) const VRAM_SIZE: usize = 0x18000;
pub(crate) const OAM_SIZE: usize = 0x400;
pub(crate) const SRAM_SIZE: usize = 0x10000;

mod dma;
mod savedata;
mod timers;

pub use savedata::SaveKind;
use savedata::detect_save_kind;

const BIOS_END: u32 = 0x0000_3FFF;
const EWRAM_START: u32 = 0x0200_0000;
/// 256 KiB mirrored through 0x02FF_FFFF
const EWRAM_END: u32 = 0x02FF_FFFF;
const IWRAM_START: u32 = 0x0300_0000;
const IWRAM_END: u32 = 0x03FF_FFFF;
const IO_START: u32 = 0x0400_0000;
const IO_END: u32 = 0x0400_03FF;
const IO_REGION_END: u32 = 0x04FF_FFFF;
const PALETTE_START: u32 = 0x0500_0000;
/// 1 KiB palette mirrored twice
const PALETTE_END: u32 = 0x0500_07FF;
const VRAM_START: u32 = 0x0600_0000;
/// 128 KiB window mirrored twice
const VRAM_END: u32 = 0x0603_FFFF;
const VRAM_WINDOW_SIZE: usize = 0x20000;
const OAM_START: u32 = 0x0700_0000;
/// 1 KiB OAM mirrored twice
const OAM_END: u32 = 0x0700_07FF;
const ROM_START: u32 = 0x0800_0000;
const ROM_END: u32 = 0x0DFF_FFFF;
/// 三個 32 MiB Game Pak 視窗互為鏡像
const ROM_WINDOW_SIZE: usize = 0x0200_0000;
pub(super) const SRAM_START: u32 = 0x0E00_0000;
/// 32 KiB SRAM mirrored through 0x0FFFFFFF
const SRAM_END: u32 = 0x0FFF_FFFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusError {
    RomTooSmall { size: usize },
    RomTooLarge { size: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bus {
    pub bios: Vec<u8>,
    pub ewram: Vec<u8>,
    pub iwram: Vec<u8>,
    pub io: Vec<u8>,
    /// 診斷：palette 寫入次數與最後位址（trace_probe 用）。
    pub pal_writes: u64,
    pub pal_last: u32,
    pub palette: Vec<u8>,
    pub vram: Vec<u8>,
    pub oam: Vec<u8>,
    pub rom: Vec<u8>,
    pub sram: Vec<u8>,
    /// 備份記憶體類型（由 ROM 簽章偵測）。
    pub save_kind: SaveKind,
    /// Flash 128 KiB 的 bank（0 或 1）同命令序列狀態。
    flash_bank: u8,
    flash_seq: u8,
    flash_id_mode: bool,
    /// EEPROM 序列位元協定狀態（同 Python `SaveEEPROM` 一致）。
    eeprom_bits: u8,
    eeprom_cmd: u8,
    eeprom_mode: u8,
    eeprom_addr: u32,
    eeprom_buf: u64,
    eeprom_reading: bool,
    eeprom_read_count: u32,
    eeprom_read_page: u32,
    eeprom_left: Option<u32>,
    /// GBA 的 open-bus 近似：最後一次 instruction fetch 的 word。
    pub open_bus: u32,
    /// 離開 BIOS 前最後 prefetch 的 word（mGBA `biosPrefetch`）。非 BIOS 程式
    /// 讀 0x0000_0000..0x3FFF 時硬體回傳呢個值，唔係 BIOS 內容。
    pub bios_prefetch: u32,
    /// 目前 CPU 是否喺 BIOS 區執行（決定 BIOS 讀取回真實內容定 prefetch）。
    pub in_bios: bool,
    /// PPU state 的最小快照，給 video_wait 使用；完整 PPU 尚未搬遷。
    pub ppu_scanline: u16,
    pub ppu_in_hblank: bool,
    /// functional timing：所有 access cost = 1（Python `CpuBus.functional`）。
    pub functional: bool,
    pub ppu: Ppu,
    /// DISPCNT mode 3/4/5：BG VRAM 擴張到 80 KiB。
    pub vram_bitmap_mode: bool,
    /// 中斷控制（0x0400_0200／0202／0208；Python IoRegisters 的獨立欄位）。
    pub ie: u16,
    pub if_: u16,
    /// IntrWait 用：自上次檢查以來「出現過」的 IRQ 旗標（就算已被 ack 都記得）。
    pub irq_seen: u16,
    pub ime: bool,
    /// KEYINPUT 目前值（active-low；未接 keypad 時為 0x03FF）。
    pub keyinput: u16,
    /// HALTCNT 寫入 bit7 後的中斷等待旗標（snapshot 用）。
    pub halt_requested: bool,
    /// KEYCNT 條件是否已觸發（避免重複拉 IRQ）。
    pub keypad_irq_active: bool,
    /// Sound FIFO A/B（32 bytes ring；低位元組先播放）。
    pub sound_fifo_a: Vec<u8>,
    pub sound_fifo_b: Vec<u8>,
    pub fifo_refilling: bool,
    /// 診斷用：逐 tick 記錄 sound 狀態（master、FIFO 長度、ds_a/ds_b）。
    pub sound_debug: bool,
    pub sound_debug_log: Vec<(u64, u8, usize, i32, i32)>,
    /// 診斷用：每次 timer0 FIFO pop 記錄 (samples, ds_a, dma1_source, fifo_len, dma1_sad)。
    pub pop_debug: Vec<(u64, u8, u32, i32, u32)>,
    /// 診斷用：DMA 暫存器寫入記錄 (samples, offset, value)。
    pub dma_write_log: Vec<(u64, u32, u32)>,
    /// PCM 輸出（s16le stereo；NativeCore 取用）。
    pub sound_enabled: bool,
    pub sound_pcm: Vec<u8>,
    pub sound_cycles: u32,
    pub sound_sample_rate: u32,
    /// PSG 四聲道＋DMA Sound 混音器（`crate::sound`）。
    pub sound: Sound,
    /// DMA0–3 的 latched 暫存器（SAD／DAD／CNT_L／CNT_H）。
    pub dma_sad: [u32; 4],
    pub dma_dad: [u32; 4],
    pub dma_cnt_l: [u16; 4],
    pub dma_cnt_h: [u16; 4],
    /// DMA 內部目前位址與剩餘 count。
    pub dma_source: [u32; 4],
    pub dma_dest: [u32; 4],
    /// DMA0–2 原本寫入嘅 DAD 係 0x08000000 以上（ROM/SRAM；硬體上係
    /// invalid destination）：transfer 照樣完成，但唔會將 masked 位址嘅
    /// VRAM/OAM 副作用寫出去。呢個保留 suite「SRAM mirror load」detail
    /// 檢視嘅 OAM[0] 狀態（batch 結果不受影響）。
    pub dma_dest_invalid: [bool; 4],
    pub dma_count: [u32; 4],
    pub dma_active: [bool; 4],
    /// 每通道的 DMA latch：非法來源（DMA0-2 讀 ROM、任何 DMA 讀 SRAM）
    /// 沿用最後一次成功搬運的值（mGBA；suite「ROM load」DMA 測試）。
    pub dma_latch: [u32; 4],
    /// SOUNDCNT_H 原始寫入值（bit11/15 FIFO 重置位唔會存入 io[]）。
    pub sound_fifo_control: u16,
    /// SIO／JOY 暫存器（suite「SIO register R/W tests」）。mGBA 將呢啲值
    /// 放喺 `memory.io[]`，但寫入時會按模式遮罩，所以唔可以直接用 io bytes。
    pub sio_siocnt: u16,
    pub sio_rcnt: u16,
    pub sio_joycnt: u16,
    pub sio_joy_recv: [u16; 2],
    pub sio_joy_trans: [u16; 2],
    pub sio_joystat: u16,
    /// NORMAL_32 模式的 SIODATA32；其他模式寫入忽略、讀回 0。
    pub sio_data32: [u16; 2],
    /// SIOMLT_SEND（multi）／SIODATA8（normal 8/32、GPIO、JOYBUS）。
    pub sio_data8: u16,
    /// Normal 模式傳輸剩餘 cycle（0 = 無傳輸）；完成時清 start bit、
    /// 寫入接收資料並視 SIOCNT bit14 拉 IRQ_SERIAL（suite「SIO timing tests」）。
    pub sio_countdown: u32,
    /// CPU timing model：false = Legacy（Python `cycles.py` 的近似）；
    /// true = mGBA active-region accounting（base fetch + post-body + stall）。
    /// 兩者並存做 A/B；預設 Legacy，唔會影響現有行為。
    pub mgba_timing: bool,
    /// Legacy 模型 + mGBA 的 refill 分佈（L/S post-body、branch N+S），
    /// 唔改 fetch base／data cost，用嚟測試「分佈」假設。
    pub refill_timing: bool,
    /// mGBA `GBAMemoryStall` 的 `lastPrefetchedPc`。
    pub prefetch_last_pc: u32,
    pub dma_pending: Vec<u8>,
    /// 即時 DMA 起動延遲（hardware 喺 CNT_H write 後幾個 cycle 才搶 bus；
    /// 用嚟分開「CPU 快過 DMA」同「DMA 先完成」兩種時序）。
    pub dma_startup: u32,
    /// Timer 0–3：counter／reload／control 與 prescaler 狀態。
    pub timer_counter: [u16; 4],
    pub timer_reload: [u16; 4],
    pub timer_control: [u16; 4],
    pub timer_prescaler: [u32; 4],
    pub timer_cascade: [bool; 4],
    pub timer_irq: [bool; 4],
    pub timer_pending: [u32; 4],
    pub timer_running: [bool; 4],
    /// Timer 剛 enable：本條指令最後 2 cycles 唔計（hardware 喺 write data
    /// phase 完成後才起動；suite Calibration 全部 +2 就是呢個 offset）。
    pub timer_start_pending: [u32; 4],
    /// 32-bit IO write 期間為 true（CNT_L+CNT_H 兩個 beat；timer 喺第二
    /// 個 beat 才起動，所以 start offset 係 2；16-bit CNT_H write 就係 0）。
    pub timer_wide_write: bool,
}

impl Bus {
    pub fn new(rom: Vec<u8>) -> Result<Self, BusError> {
        if rom.len() < 0xC0 {
            return Err(BusError::RomTooSmall { size: rom.len() });
        }
        if rom.len() > 0x0200_0000 {
            return Err(BusError::RomTooLarge { size: rom.len() });
        }
        let save_kind = detect_save_kind(&rom);
        let save_size = match save_kind {
            SaveKind::Sram => 0x8000,
            SaveKind::Flash128 => 0x20000,
            SaveKind::Eeprom512 => 0x200,
            SaveKind::Eeprom8k => 0x2000,
            _ => SRAM_SIZE,
        };
        Ok(Self {
            bios: vec![0; BIOS_END as usize + 1],
            ewram: vec![0; EWRAM_SIZE],
            iwram: vec![0; IWRAM_SIZE],
            io: vec![0; IO_SIZE],
            pal_writes: 0,
            pal_last: 0,
            palette: vec![0; PALETTE_SIZE],
            vram: vec![0; VRAM_SIZE],
            oam: vec![0; OAM_SIZE],
            rom,
            sram: vec![0xFF; save_size],
            save_kind,
            flash_bank: 0,
            flash_seq: 0,
            flash_id_mode: false,
            eeprom_bits: 0,
            eeprom_cmd: 0,
            eeprom_mode: 0,
            eeprom_addr: 0,
            eeprom_buf: 0,
            eeprom_reading: false,
            eeprom_read_count: 0,
            eeprom_read_page: 0,
            eeprom_left: None,
            open_bus: 0,
            bios_prefetch: 0,
            in_bios: false,
            ppu_scanline: 0,
            ppu_in_hblank: false,
            functional: true,
            ppu: Ppu::new(),
            vram_bitmap_mode: false,
            ie: 0,
            if_: 0,
            irq_seen: 0,
            ime: false,
            keyinput: 0x03FF,
            halt_requested: false,
            keypad_irq_active: false,
            sound_fifo_a: Vec::new(),
            sound_fifo_b: Vec::new(),
            fifo_refilling: false,
            sound_debug: false,
            sound_debug_log: Vec::new(),
            pop_debug: Vec::new(),
            dma_write_log: Vec::new(),
            sound_enabled: true,
            sound_pcm: Vec::new(),
            sound_cycles: 0,
            sound_sample_rate: 32768,
            sound: Sound::new(32768),
            dma_sad: [0; 4],
            dma_dad: [0; 4],
            dma_cnt_l: [0; 4],
            dma_cnt_h: [0; 4],
            dma_source: [0; 4],
            dma_dest: [0; 4],
            dma_dest_invalid: [false; 4],
            dma_count: [0; 4],
            dma_active: [false; 4],
            dma_latch: [0; 4],
            sound_fifo_control: 0,
            sio_siocnt: 0,
            sio_rcnt: 0,
            sio_joycnt: 0,
            sio_joy_recv: [0; 2],
            sio_joy_trans: [0; 2],
            sio_joystat: 0,
            sio_data32: [0; 2],
            sio_data8: 0,
            sio_countdown: 0,
            mgba_timing: false,
            refill_timing: false,
            prefetch_last_pc: 0,
            dma_pending: Vec::new(),
            dma_startup: 0,
            timer_counter: [0; 4],
            timer_reload: [0; 4],
            timer_control: [0; 4],
            timer_prescaler: [1; 4],
            timer_cascade: [false; 4],
            timer_irq: [false; 4],
            timer_pending: [0; 4],
            timer_running: [false; 4],
            timer_start_pending: [0; 4],
            timer_wide_write: false,
        })
    }

    /// VRAM 的 128 KiB 位址視窗；尾端 32 KiB 鏡像回 OBJ VRAM。
    fn vram_index(address: u32) -> usize {
        let mut offset = (address - VRAM_START) as usize & (VRAM_WINDOW_SIZE - 1);
        if offset >= VRAM_SIZE {
            offset -= VRAM_WINDOW_SIZE - VRAM_SIZE;
        }
        offset
    }

    fn vram_bg_end(&self) -> usize {
        if self.vram_bitmap_mode {
            0x14000
        } else {
            0x10000
        }
    }

    /// VRAM 8-bit 寫入：BG 區複製到整個 halfword，OBJ 區忽略。
    fn write_vram8(&mut self, index: usize, value: u8) {
        if index >= self.vram_bg_end() {
            return;
        }
        let aligned = index & !1;
        self.vram[aligned] = value;
        self.vram[aligned + 1] = value;
    }

    pub fn set_vram_bitmap_mode(&mut self, bitmap_mode: bool) {
        self.vram_bitmap_mode = bitmap_mode;
    }

    /// KEYCNT 條件成立時拉起 keypad IRQ（GBATEK: GBA Keypad Input）。
    pub fn poll_keypad(&mut self) {
        let keycnt = u16::from_le_bytes([self.io[0x132], self.io[0x133]]);
        let condition = keycnt & 0x03FF;
        if keycnt & (1 << 14) == 0 || condition == 0 {
            self.keypad_irq_active = false;
            return;
        }
        let pressed = (!self.keyinput) & 0x03FF;
        let and_mode = keycnt & (1 << 15) != 0;
        let matched = if and_mode {
            (pressed & condition) == condition
        } else {
            pressed & condition != 0
        };
        if matched && !self.keypad_irq_active {
            self.if_ |= 1 << 12;
            self.irq_seen |= 1 << 12;
            self.keypad_irq_active = true;
        } else if !matched {
            self.keypad_irq_active = false;
        }
    }

    /// FIFO A/B 是否要 refill：bit11/15 是 reset 位（舊模型），真實遊戲用
    /// SOUNDCNT_H bit8/9（A 右／左）與 bit12/13（B 右／左）開啟播放。
    fn fifo_enabled(&self, channel: usize) -> bool {
        let bits = self.sound_fifo_control;
        if channel == 0 {
            bits & (1 << 11) != 0 || bits & 0x0300 != 0
        } else {
            bits & (1 << 15) != 0 || bits & 0x3000 != 0
        }
    }

    pub(super) fn push_fifo(&mut self, channel: usize, data: &[u8]) {
        let fifo = if channel == 0 {
            &mut self.sound_fifo_a
        } else {
            &mut self.sound_fifo_b
        };
        fifo.extend_from_slice(data);
        if fifo.len() > 32 {
            let excess = fifo.len() - 32;
            fifo.drain(..excess);
        }
        self.check_fifo_dma();
    }

    fn check_fifo_dma(&mut self) {
        self.check_fifo_dma_threshold(false);
    }

    /// DMA refill 完成後的 chain check：同 Python `end_refill()`／`_run_fifo()`
    /// 一樣用 `<= 16`，所以 FIFO 由空開始 refill 到 16 時會再補一次到 32。
    pub(super) fn check_fifo_dma_after_refill(&mut self) {
        self.check_fifo_dma_threshold(true);
    }

    fn check_fifo_dma_threshold(&mut self, include_full: bool) {
        if self.fifo_refilling {
            return;
        }
        for channel in 0..2 {
            if !self.fifo_enabled(channel) {
                continue;
            }
            let len = if channel == 0 {
                self.sound_fifo_a.len()
            } else {
                self.sound_fifo_b.len()
            };
            if len < 16 || (include_full && len == 16) {
                self.trigger_fifo_dma(channel + 1);
            }
        }
    }

    pub(super) fn trigger_fifo_dma(&mut self, index: usize) {
        let control = self.dma_cnt_h[index];
        if control & 0x8000 == 0 || (control >> 12) & 3 != 3 {
            return;
        }
        if !self.dma_pending.contains(&(index as u8)) {
            self.dma_pending.push(index as u8);
        }
    }

    fn write_sound16(&mut self, offset: u32, value: u16) {
        // mGBA: 音效暫存器寫入遮罩（mGBA `GBAIOWrite`；suite「I/O read tests」）。
        let mask: u16 = match offset {
            0x60 => 0x007F,
            0x62 => 0xFFC0,
            0x64 => 0x4000,
            0x68 => 0xFFC0,
            0x6C => 0x4000,
            0x70 => 0x00E0,
            0x72 => 0xE000,
            0x74 => 0x4000,
            0x78 => 0xFF00,
            0x7C => 0x40FF,
            0x80 => 0xFF77,
            0x82 => 0x770F,
            0x84 => 0x0080,
            0x88 => 0xC3FE,
            _ => 0xFFFF,
        };
        if offset == 0x82 {
            // HARDWARE: FIFO 重置位（bit11/15）係 write-only：先處理再遮罩儲存值，
            // 內部另外記住原始寫入值，俾 `fifo_enabled()` 用。
            self.sound_fifo_control = value;
            if value & (1 << 11) != 0 {
                self.sound_fifo_a.clear();
            }
            if value & (1 << 15) != 0 {
                self.sound_fifo_b.clear();
            }
            let stored = value & mask;
            self.io[0x82..0x84].copy_from_slice(&stored.to_le_bytes());
            self.check_fifo_dma();
            return;
        }
        let raw = value;
        let value = value & mask;
        let index = offset as usize;
        if index + 1 < self.io.len() {
            self.io[index..index + 2].copy_from_slice(&value.to_le_bytes());
        }
        // HARDWARE: PSG 狀態跟隨 register 更新（trigger、master enable、wave RAM）。
        // frequency／trigger 是 write-only（唔會存入 io），所以要用原始寫入值。
        let mut regs = [0u8; 0x90];
        regs[0x60..0x90].copy_from_slice(&self.io[0x60..0x90]);
        if index + 1 < 0x90 {
            regs[index] = raw as u8;
            regs[index + 1] = (raw >> 8) as u8;
        }
        self.sound.write_reg(&regs, offset, raw);
    }

    pub fn tick_sound(&mut self, cycles: u32) {
        if !self.sound_enabled || cycles == 0 {
            return;
        }
        // HARDWARE: `Sound::tick` 內部以 512 cycles／sample（32.768 kHz）推進 PSG，
        // 每 8 個 PSG tick 產生一個立體聲 s16 sample。DMA Sound 的取樣由
        // timer 溢位推動（`sound_timer_overflow`）。
        self.sound.tick(&self.io, cycles, &mut self.sound_pcm);
        if self.sound_debug && self.sound_debug_log.len() < 4_000_000 {
            self.sound_debug_log.push((
                self.sound.samples,
                (self.io[0x85] >> 7) & 1,
                self.sound_fifo_a.len(),
                self.sound.ds_a,
                self.sound.ds_b,
            ));
        }
        if self.sound_pcm.len() > 32768 {
            let excess = self.sound_pcm.len() - 32768;
            self.sound_pcm.drain(..excess);
        }
        self.check_fifo_dma();
    }

    /// Timer 溢位 → DMA Sound A/B 取樣（SOUNDCNT_H bit10/14 選 timer 0/1）。
    pub(super) fn sound_timer_overflow(&mut self, index: usize) {
        if !self.sound_enabled || index > 1 {
            return;
        }
        self.sound.timer_overflow(
            &self.io,
            index,
            &mut self.sound_fifo_a,
            &mut self.sound_fifo_b,
        );
        if self.sound_debug && index == 0 && self.pop_debug.len() < 4_000_000 {
            self.pop_debug.push((
                self.sound.samples,
                self.sound.ds_a as u8,
                self.dma_source[1],
                self.sound_fifo_a.len() as i32,
                self.dma_sad[1],
            ));
        }
    }

    pub fn take_pcm(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.sound_pcm)
    }

    /// 套用 HLE post-boot 的 memory 狀態：ROM header → EWRAM、清除 IRQ check。
    pub fn apply_post_boot(&mut self) {
        let header_len = self.rom.len().min(0xC0);
        self.ewram[..header_len].copy_from_slice(&self.rom[..header_len]);
        self.write32(0x0300_7FF8, 0);
        self.write32(0x0300_7FFC, 0);
        // mGBA: BIOS 開機 default：BG2/BG3 affine matrix = identity（PA=PD=0x0100）。
        // 冇寫呢兩個 register 的遊戲（例如 LeafGreen 用 BG2 畫 Oak）靠 BIOS
        // 留低嘅預設；mGBA GBAIOInit 同款。
        for offset in [0x20usize, 0x26, 0x30, 0x36] {
            self.io[offset..offset + 2].copy_from_slice(&0x0100u16.to_le_bytes());
        }
        // mGBA: HLE 開機等價於 mGBA hleBios 跑完之後離開 BIOS：biosPrefetch 係
        // 最後 prefetch 嘅 word 0xE3A02004（mov r2,#4）。非 BIOS 程式讀
        // BIOS 視窗時會見到呢個值（suite「BIOS load」）。
        self.bios_prefetch = 0xE3A0_2004;
    }

    /// WAITCNT（0x04000204）目前值。
    pub fn waitcnt(&self) -> u16 {
        u16::from_le_bytes([self.io[0x204], self.io[0x205]])
    }

    pub fn set_waitcnt(&mut self, value: u16) {
        self.io[0x204..0x206].copy_from_slice(&value.to_le_bytes());
    }

    /// WAITCNT bit14：Game Pak prefetch buffer 開啟（Python `cycles._fetch` 用）。
    pub fn prefetch_enabled(&self) -> bool {
        self.waitcnt() & 0x4000 != 0
    }

    /// mGBA 公約的 16-bit wait（世界觀：我哋 `access_cost` 係 mGBA + 1）。
    fn mgba_wait16(&self, address: u32, sequential: bool) -> u32 {
        self.access_cost(address, 2, sequential).saturating_sub(1)
    }

    /// mGBA `GBAMemoryStall` 的移植：prefetch 開啟、active region（pc）係
    /// ROM 時，buffer 會喺等待期間 prefetch 最多 8 個 halfword，從而吸收
    /// 部分 wait。`wait` 用 mGBA 公約（唔含 +1）；回傳值可以係負數
    /// （mGBA 會用「吸收」扣多過 wait），由 caller 加埋一齊先 clamp。
    pub fn mgba_stall(&mut self, pc: u32, wait: i32) -> i32 {
        if !self.prefetch_enabled() || !(0x0800_0000..=0x0DFF_FFFF).contains(&pc) {
            return wait;
        }
        let s = self.mgba_wait16(pc, true).max(1) as i64;
        let nonseq = self.mgba_wait16(pc, false) as i64;
        let dist = self.prefetch_last_pc.wrapping_sub(pc) as i64;
        let previous = if dist < 16 { dist >> 1 } else { 0 };
        let max_loads = (8 - previous).max(1);
        let mut stall = s + 1;
        let mut loads = 1i64;
        while stall < wait as i64 && loads < max_loads {
            stall += s;
            loads += 1;
        }
        self.prefetch_last_pc = pc.wrapping_add((2 * (loads + previous - 1)) as u32);

        let mut adjusted = (wait as i64).max(stall);
        adjusted -= nonseq - s;
        adjusted -= stall;
        adjusted as i32
    }

    /// mGBA 式 data access（`GBALoad/Store` 內 `wait += 2` + stall），
    /// 回傳 mGBA 公約的 cycle 數（可以因 prefetch 吸收而 < 2）。
    pub fn mgba_data_cost(&mut self, pc: u32, address: u32, width: u32) -> i32 {
        let wait = self.access_cost(address, width, false).saturating_sub(1) as i32;
        let mut total = wait + 2;
        if address < 0x0800_0000 {
            total = self.mgba_stall(pc, total);
        }
        total
    }

    /// mGBA `GBAStore*`：region waitstates 之後只 `++wait`（load 係 `+2`），
    /// 再做 `GBAMemoryStall`。
    pub fn mgba_store_cost(&mut self, pc: u32, address: u32, width: u32) -> i32 {
        let wait = self.access_cost(address, width, false) as i32;
        if address < 0x0800_0000 {
            self.mgba_stall(pc, wait)
        } else {
            wait
        }
    }

    /// mGBA `ARM_LOAD_POST_BODY`／`ARM_STORE_POST_BODY`：L/S 之後 pipeline
    /// 由 S 變 N 的差額（我哋 +1 公約下相減會抵消，所以直接用差值）。
    pub fn mgba_refill_delta(&self, pc: u32, width: u32) -> u32 {
        self.access_cost(pc, width, false)
            .saturating_sub(self.access_cost(pc, width, true))
    }

    /// 單次存取的基礎 cycle（不含 PPU video wait）。
    /// 對應 GBATEK WAITCNT 與 Python `bus.access.access_cycles`。
    pub fn access_cost(&self, address: u32, width: u32, sequential: bool) -> u32 {
        if self.functional {
            return 1;
        }
        const FIRST: [u32; 4] = [5, 4, 3, 9];
        const WS0_SECOND: [u32; 2] = [3, 2];
        const WS1_SECOND: [u32; 2] = [5, 2];
        const WS2_SECOND: [u32; 2] = [9, 2];
        let address = if width > 1 {
            address & !(width - 1)
        } else {
            address
        };
        let page = address >> 24;
        let waitcnt = self.waitcnt() as u32;
        if (0x08..=0x0D).contains(&page) {
            let sequential = if (address & 0x1FFFF) == 0 {
                false
            } else {
                sequential
            };
            let (first, second) = if (0x0A..=0x0B).contains(&page) {
                (
                    FIRST[((waitcnt >> 5) & 0x3) as usize],
                    WS1_SECOND[((waitcnt >> 7) & 0x1) as usize],
                )
            } else if (0x0C..=0x0D).contains(&page) {
                (
                    FIRST[((waitcnt >> 8) & 0x3) as usize],
                    WS2_SECOND[((waitcnt >> 10) & 0x1) as usize],
                )
            } else {
                (
                    FIRST[((waitcnt >> 2) & 0x3) as usize],
                    WS0_SECOND[((waitcnt >> 4) & 0x1) as usize],
                )
            };
            return if width == 4 {
                if sequential {
                    second + second
                } else {
                    first + second
                }
            } else if sequential {
                second
            } else {
                first
            };
        }
        if page == 0x0E || page == 0x0F {
            return FIRST[(waitcnt & 0x3) as usize];
        }
        if page == 0x02 {
            return if width == 4 { 6 } else { 3 };
        }
        if page == 0x05 || page == 0x06 {
            return if width == 4 { 2 } else { 1 };
        }
        1
    }

    /// CPU 存取 VRAM/OAM/Palette 時的 video contention。
    /// 對應 Python `AddressBus.video_wait`。
    pub fn video_wait(&self, address: u32, _width: u32) -> u32 {
        let palette = (0x0500_0000..0x0500_0400).contains(&address);
        let vram = (0x0600_0000..0x0601_8000).contains(&address);
        let oam = (0x0700_0000..0x0700_0400).contains(&address);
        if !(palette || vram || oam) {
            return 0;
        }
        let dispcnt = u16::from_le_bytes([self.io[0], self.io[1]]);
        if dispcnt & 0x80 != 0 || self.ppu_scanline >= 160 {
            return 0;
        }
        if self.ppu_in_hblank {
            if oam && dispcnt & 0x20 == 0 {
                return 1;
            }
            return 0;
        }
        1
    }

    fn trigger_dma_for_timing(&mut self, timing: u16) {
        for index in 0..4 {
            let control = self.dma_cnt_h[index];
            if control & 0x8000 == 0 || (control >> 12) & 3 != timing {
                continue;
            }
            if !self.dma_pending.contains(&(index as u8)) {
                self.dma_pending.push(index as u8);
            }
        }
    }

    pub fn tick(&mut self, cycles: u32) {
        self.ppu.advance(cycles);
        let irq = self.ppu.take_irq();
        if irq != 0 {
            self.if_ |= irq & 0x0007;
            self.irq_seen |= irq & 0x0007;
        }
        let events = self.ppu.take_events();
        for event in events {
            if event == 1 {
                self.trigger_dma_for_timing(1);
            } else if event == 2 {
                self.trigger_dma_for_timing(2);
            }
        }
        self.ppu_scanline = self.ppu.scanline;
        self.ppu_in_hblank = self.ppu.in_hblank;
        self.tick_timers(cycles);
        self.tick_sound(cycles);
        if self.sio_countdown > 0 {
            if cycles >= self.sio_countdown {
                self.sio_countdown = 0;
                self.sio_complete();
            } else {
                self.sio_countdown -= cycles;
            }
        }
    }

    pub fn snapshot_section(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.sram.len() as u32);
        out.extend_from_slice(&self.ewram);
        out.extend_from_slice(&self.iwram);
        out.extend_from_slice(&self.palette);
        out.extend_from_slice(&self.vram);
        out.extend_from_slice(&self.oam);
        out.extend_from_slice(&self.sram);
        out.extend_from_slice(&self.io);
        put_u32(&mut out, self.ie as u32);
        put_u32(&mut out, self.if_ as u32);
        put_u32(&mut out, u32::from(self.ime));
        out.push(u8::from(self.halt_requested));
        out
    }

    pub fn restore_section(&mut self, data: &[u8]) -> Result<(), String> {
        let mut reader = SnapshotReader::new(data);
        let sram_len = reader.u32().ok_or("BUS snapshot 被截斷")? as usize;
        for target in [
            &mut self.ewram,
            &mut self.iwram,
            &mut self.palette,
            &mut self.vram,
            &mut self.oam,
        ] {
            let len = target.len();
            target.copy_from_slice(reader.bytes(len).ok_or("BUS snapshot 區域被截斷")?);
        }
        let sram = reader.bytes(sram_len).ok_or("BUS snapshot SRAM 被截斷")?;
        self.sram.fill(0xFF);
        let copy_len = sram_len.min(self.sram.len());
        self.sram[..copy_len].copy_from_slice(&sram[..copy_len]);
        self.io
            .copy_from_slice(reader.bytes(0x400).ok_or("BUS snapshot IO 被截斷")?);
        self.ie = reader.u32().ok_or("BUS snapshot 被截斷")? as u16;
        self.if_ = reader.u32().ok_or("BUS snapshot 被截斷")? as u16;
        self.ime = reader.u32().ok_or("BUS snapshot 被截斷")? != 0;
        self.halt_requested = reader.u8().ok_or("BUS snapshot 被截斷")? != 0;
        self.vram_bitmap_mode = matches!(self.io[0] & 7, 3..=5);
        if !reader.finish() {
            return Err("BUS snapshot 長度不符".to_string());
        }
        Ok(())
    }

    /// 載入真實 BIOS 內容（最多 16 KiB），只影響 BIOS 視窗讀值。
    pub fn load_bios(&mut self, data: &[u8]) {
        let length = data.len().min(self.bios.len());
        self.bios[..length].copy_from_slice(&data[..length]);
        self.bios[length..].fill(0);
    }

    /// 未實作／未使用但硬體讀回 0 的 I/O（mGBA 明確列出；suite「I/O read tests」）。
    fn io_offset_reads_zero(offset: u32) -> bool {
        matches!(
            offset,
            0x066
                | 0x06A
                | 0x06E
                | 0x076
                | 0x07A
                | 0x07E
                | 0x086
                | 0x08A
                | 0x0B8
                | 0x0C4
                | 0x0D0
                | 0x0DC
                | 0x136
                | 0x142
                | 0x15A
                | 0x154
                | 0x156
                | 0x206
                | 0x20A
                | 0x302
        )
    }

    /// 只寫暫存器：讀取回 open bus（mGBA 用 `GBALoadBad`）。
    fn io_offset_write_only(offset: u32) -> bool {
        matches!(
            offset,
            0x010..=0x01E
                | 0x020..=0x03E
                | 0x040..=0x046
                | 0x04C
                | 0x054
                | 0x0A0..=0x0A6
                | 0x0B0..=0x0B6
                | 0x0BC..=0x0C2
                | 0x0C8..=0x0CE
                | 0x0D4..=0x0DA
        )
    }

    /// 有實作、可讀的 I/O 暫存器（16-bit 對齊位址）。
    fn io_offset_readable(offset: u32) -> bool {
        matches!(
            offset,
            0x000 | 0x004 | 0x006 | 0x008..=0x00E | 0x048 | 0x04A | 0x050 | 0x052
        ) || (0x060..=0x08A).contains(&offset)
            || (0x090..=0x09E).contains(&offset)
            || matches!(offset, 0x0BA | 0x0C6 | 0x0D2 | 0x0DE)
            || (0x100..=0x10F).contains(&offset)
            || (0x120..=0x12B).contains(&offset)
            || matches!(
                offset,
                0x130
                    | 0x132
                    | 0x134
                    | 0x140
                    | 0x150
                    | 0x152
                    | 0x158
                    | 0x200
                    | 0x202
                    | 0x204
                    | 0x208
                    | 0x300
                    | 0x301
            )
    }

    /// SIO／JOY 16-bit 暫存器（對齊位址；0x130 KEYINPUT、0x132 KEYCNT 唔計）。
    fn is_sio_register(offset: u32) -> bool {
        matches!(
            offset,
            0x120 | 0x122 | 0x124 | 0x126 | 0x128 | 0x12A | 0x134 | 0x140 | 0x150..=0x156 | 0x15A
        )
    }

    /// SIO 模式：`(RCNT bits15-14 | SIOCNT bits13-12)`，mGBA `_switchMode`
    /// 將 0–7 收斂成 0–3，8–15 收斂成 GPIO(8)／JOYBUS(12)。
    fn sio_mode(&self) -> u16 {
        let bits = ((self.sio_rcnt & 0xC000) | (self.sio_siocnt & 0x3000)) >> 12;
        if bits < 8 { bits & 0x3 } else { bits & 0xC }
    }

    /// SIO／JOY 16-bit 讀值（suite「SIO register R/W tests」）。
    fn read_sio16(&self, offset: u32) -> u16 {
        let mode = self.sio_mode();
        match offset {
            // HARDWARE: SIODATA32 只在 NORMAL_32 可讀；其餘模式寫入忽略、讀回 0。
            0x120 => {
                if mode == 1 {
                    self.sio_data32[0]
                } else {
                    0
                }
            }
            0x122 => {
                if mode == 1 {
                    self.sio_data32[1]
                } else {
                    0
                }
            }
            // HARDWARE: SIOMULTI2/3：未連線時接收緩衝為 0（寫入忽略）。
            0x124 | 0x126 => 0,
            0x128 => self.sio_siocnt,
            // HARDWARE: SIOMLT_SEND（multi）／SIODATA8；UART 模式讀回 0。
            0x12A => {
                if mode == 3 {
                    0
                } else {
                    self.sio_data8
                }
            }
            0x134 => {
                // HARDWARE: 未連線時 SC/SD/SI/SO 線路狀態：multi／UART／GPIO 全部
                // 拉高，normal 模式只有 SC/SI，JOYBUS 只有 SI/SO。
                let lines = match mode {
                    0 | 1 => 0x0005,
                    12 => 0x000C,
                    _ => 0x000F,
                };
                (self.sio_rcnt & 0xC1F0) | lines
            }
            0x140 => self.sio_joycnt,
            0x150 => self.sio_joy_recv[0],
            0x152 => self.sio_joy_recv[1],
            _ => 0,
        }
    }

    /// SIO／JOY 16-bit 寫入（對照 mGBA `GBASIOWriteSIOCNT`／`GBASIOWriteRCNT`）。
    fn write_sio16(&mut self, offset: u32, value: u16) {
        match offset {
            0x120 => {
                if self.sio_mode() == 1 {
                    self.sio_data32[0] = value;
                }
            }
            0x122 => {
                if self.sio_mode() == 1 {
                    self.sio_data32[1] = value;
                }
            }
            0x124 | 0x126 => {}
            0x128 => {
                let mut value = value & 0x7FFF;
                let old = self.sio_siocnt;
                let mode_changed = (value ^ old) & 0x3000 != 0;
                if mode_changed {
                    self.sio_siocnt = value & 0x3000;
                    // mGBA: 在模式切換時只保留 mode bits，之後才計 mode。
                }
                let base = if mode_changed { value & 0x3000 } else { old };
                match self.sio_mode() {
                    2 => {
                        // mGBA: MULTI：保留 baud/SC，slave=1（無連線）、id=0、
                        // ready=1；舊值 bits2-7 依 mGBA 保留。
                        value &= 0xFF83;
                        value |= 0x0004;
                        value &= !0x0030;
                        value |= base & 0x00FC;
                        value |= 0x0008;
                    }
                    3 => value &= 0x7FAF,
                    _ => value &= 0x7F8F,
                }
                self.sio_siocnt = value;
                let started = value & 0x0080 != 0 && old & 0x0080 == 0;
                if started && matches!(self.sio_mode(), 0 | 1) {
                    self.sio_countdown = self.sio_transfer_cycles();
                }
            }
            0x12A => {
                if self.sio_mode() != 3 {
                    self.sio_data8 = value;
                }
            }
            0x134 => {
                let value = value & 0xC1FF;
                let old = self.sio_rcnt;
                self.sio_rcnt = (old & 0x01FF) | (value & 0xC000);
                let mode = self.sio_mode();
                if mode == 2 {
                    // HARDWARE: MULTI：id=0 → SI（bit2）拉低。
                    self.sio_rcnt &= !0x0004;
                }
                if mode == 8 {
                    // HARDWARE: GPIO：bits0-8 全部由寫入值提供。
                    self.sio_rcnt = (self.sio_rcnt & 0xC000) | (value & 0x01FF);
                } else {
                    // HARDWARE: 其他模式：bits4-8 可寫，bits0-3 係線路狀態。
                    self.sio_rcnt = (self.sio_rcnt & 0xC00F) | (value & 0x01F0);
                }
            }
            0x140 => {
                // HARDWARE: JOYCNT：bit6 可寫；bits0-2 只能清除（write 1 to clear）。
                let old = self.sio_joycnt;
                self.sio_joycnt = (value & 0x0040) | (old & !(value & 0x0007) & !0x0040);
            }
            0x150 | 0x152 => {}
            0x154 => self.sio_joy_trans[0] = value,
            0x156 => self.sio_joy_trans[1] = value,
            0x15A => {
                self.sio_joystat = (value & 0x0030) | (self.sio_joystat & !0x0030);
            }
            _ => {}
        }
    }

    /// Normal 模式 SIO 傳輸時間（mGBA `GBASIOTransferCycles`）：
    /// 8／32 bits × 16.78 MHz ÷（256 KiB 或 2 MiB 內部 clock）。
    /// 另外加固定開銷：suite「SIO timing tests」量到硬體比純 bit 時間多
    /// 118 cycles（4 個 normal case 都係同一個差），加埋 IRQ pipeline 嘅
    /// 3 cycles 量測差異後同 0x279／0xB9／0x879／0x179 完全吻合。
    fn sio_transfer_cycles(&self) -> u32 {
        const OVERHEAD: u32 = 118;
        let divisor = if self.sio_siocnt & 0x0002 != 0 {
            2048
        } else {
            256
        } * 1024;
        let bits = if self.sio_mode() == 1 { 32 } else { 8 };
        bits * 16_777_216 / divisor + OVERHEAD
    }

    fn sio_complete(&mut self) {
        let mode = self.sio_mode();
        self.sio_siocnt &= !0x0080;
        // HARDWARE: 無連線：SI 線路被拉高，接收資料全 1。
        match mode {
            0 => self.sio_data8 = 0xFFFF,
            1 => self.sio_data32 = [0xFFFF; 2],
            _ => {}
        }
        if self.sio_siocnt & 0x4000 != 0 {
            self.if_ |= 1 << 7;
            self.irq_seen |= 1 << 7;
        }
    }

    /// 這次 I/O 讀取是否回 open bus。CPU load 要據此改用 prefetch word；
    /// bus 層（DMA 等）就用 `open_bus` 做近似。
    pub fn io_read_open_bus(address: u32) -> bool {
        if !(IO_START..=IO_REGION_END).contains(&address) {
            return false;
        }
        let offset = address - IO_START;
        if offset >= IO_SIZE as u32 {
            return true;
        }
        let register = offset & !1;
        !Self::io_offset_reads_zero(register) && !Self::io_offset_readable(register)
    }

    fn io_open_bus_byte(&self, address: u32) -> u8 {
        (self.open_bus >> ((address & 3) * 8)) as u8
    }

    pub fn read8(&mut self, address: u32) -> u8 {
        if address <= BIOS_END {
            if self.in_bios {
                return self.bios[address as usize];
            }
            // mGBA: 非 BIOS 程式讀 BIOS：硬體只回最後 prefetch 的 word
            // （mGBA `biosPrefetch`；suite「BIOS load」）。
            return (self.bios_prefetch >> ((address & 3) * 8)) as u8;
        }
        if (EWRAM_START..=EWRAM_END).contains(&address) {
            return self.ewram[((address - EWRAM_START) as usize) % EWRAM_SIZE];
        }
        if (IWRAM_START..=IWRAM_END).contains(&address) {
            return self.iwram[((address - IWRAM_START) as usize) % IWRAM_SIZE];
        }
        if (IO_START..=IO_REGION_END).contains(&address) {
            let raw_offset = address - IO_START;
            if raw_offset >= IO_SIZE as u32 {
                // HARDWARE: 0x04000400 以上：冇任何 I/O 暫存器 → open bus。
                return self.io_open_bus_byte(address);
            }
            let offset = raw_offset as usize;
            let register = raw_offset & !1;
            if Self::io_offset_reads_zero(register) {
                return 0;
            }
            // suite: DMA0–3：SAD／DAD（遮罩後）同 CNT_H 都讀得返，CNT_L 只寫
            // （喺上面 `io_offset_reads_zero` 已經回 0，同 suite「I/O read」一致）。
            if (0xB0..=0xDF).contains(&offset) {
                let aligned = offset as u32 & !1;
                return (self.read_dma16(aligned) >> ((offset & 1) * 8)) as u8;
            }
            if Self::io_offset_write_only(register) || !Self::io_offset_readable(register) {
                return self.io_open_bus_byte(address);
            }
            if (0x100..=0x10F).contains(&offset) {
                let aligned = offset as u32 & !1;
                return (self.read_timer16(aligned) >> ((offset & 1) * 8)) as u8;
            }
            if Self::is_sio_register(offset as u32 & !1) {
                let aligned = offset as u32 & !1;
                return (self.read_sio16(aligned) >> ((offset & 1) * 8)) as u8;
            }
            if offset == 0x4 {
                return self.ppu.dispstat() as u8;
            }
            if offset == 0x5 {
                return (self.ppu.dispstat() >> 8) as u8;
            }
            if offset == 0x6 {
                return self.ppu.vcount() as u8;
            }
            if offset == 0x7 {
                return (self.ppu.vcount() >> 8) as u8;
            }
            if offset == 0x130 {
                return self.keyinput as u8;
            }
            if offset == 0x131 {
                return (self.keyinput >> 8) as u8;
            }
            if offset == 0x200 {
                return self.ie as u8;
            }
            if offset == 0x201 {
                return (self.ie >> 8) as u8;
            }
            if offset == 0x202 {
                return self.if_ as u8;
            }
            if offset == 0x203 {
                return (self.if_ >> 8) as u8;
            }
            if offset == 0x208 {
                return u8::from(self.ime);
            }
            if offset == 0x209 {
                return 0;
            }
            return self.io[offset];
        }
        if (PALETTE_START..=PALETTE_END).contains(&address) {
            return self.palette[((address - PALETTE_START) as usize) % PALETTE_SIZE];
        }
        if (VRAM_START..=VRAM_END).contains(&address) {
            return self.vram[Self::vram_index(address)];
        }
        if (OAM_START..=OAM_END).contains(&address) {
            return self.oam[((address - OAM_START) as usize) % OAM_SIZE];
        }
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            return self.eeprom_read_bit();
        }
        if (ROM_START..=ROM_END).contains(&address) {
            let offset = (address - ROM_START) as usize % ROM_WINDOW_SIZE;
            if offset < self.rom.len() {
                return self.rom[offset];
            }
            // mGBA: 超出卡匣大小的 ROM 讀取：硬體回傳位址衍生的固定樣式
            // （mGBA: Out of bounds ROM Load；suite「ROM out-of-bounds load」）。
            return (((address >> 1) >> ((address & 1) * 8)) & 0xFF) as u8;
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            return self.read_save8(Self::save_offset(address));
        }
        (self.open_bus >> ((address & 3) * 8)) as u8
    }

    pub fn read16(&mut self, address: u32) -> u16 {
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            return self.eeprom_read_bit() as u16;
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            let byte = self.read8(address) as u16;
            return byte | (byte << 8);
        }
        let lo = self.read8(address);
        let hi = self.read8(address.wrapping_add(1));
        u16::from_le_bytes([lo, hi])
    }

    pub fn read32(&mut self, address: u32) -> u32 {
        let value = self.read32_raw(address);
        // GBATEK: 資料匯流排保留最後一次 32-bit 讀出的值，供 open bus 讀取使用
        // （GBATEK: Unmapped Memory；suite「ROM out-of-bounds load」）。
        self.open_bus = value;
        value
    }

    pub(super) fn read32_raw(&mut self, address: u32) -> u32 {
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            return self.eeprom_read_bit() as u32;
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            let byte = self.read8(address) as u32;
            return byte | (byte << 8) | (byte << 16) | (byte << 24);
        }
        let b0 = self.read8(address);
        let b1 = self.read8(address.wrapping_add(1));
        let b2 = self.read8(address.wrapping_add(2));
        let b3 = self.read8(address.wrapping_add(3));
        u32::from_le_bytes([b0, b1, b2, b3])
    }

    pub fn write8(&mut self, address: u32, value: u8) {
        if address <= BIOS_END {
            return;
        }
        if (EWRAM_START..=EWRAM_END).contains(&address) {
            self.ewram[((address - EWRAM_START) as usize) % EWRAM_SIZE] = value;
            return;
        }
        if (IWRAM_START..=IWRAM_END).contains(&address) {
            self.iwram[((address - IWRAM_START) as usize) % IWRAM_SIZE] = value;
            return;
        }
        if (IO_START..=IO_END).contains(&address) {
            let offset = (address - IO_START) as usize;
            if (0x100..=0x10F).contains(&offset) {
                let aligned = offset as u32 & !1;
                let shift = (offset & 1) * 8;
                let current = self.read_timer16(aligned) as u32;
                let merged = (current & !(0xFFu32 << shift)) | ((value as u32) << shift);
                self.write_timer16(aligned, merged as u16);
                return;
            }
            if (0x60..=0xAF).contains(&offset) {
                if (0xA0..=0xA3).contains(&offset) {
                    self.push_fifo(0, &[value]);
                    return;
                }
                if (0xA4..=0xA7).contains(&offset) {
                    self.push_fifo(1, &[value]);
                    return;
                }
                let aligned = offset as u32 & !1;
                let shift = (offset & 1) * 8;
                let current =
                    u16::from_le_bytes([self.io[aligned as usize], self.io[aligned as usize + 1]])
                        as u32;
                let merged = (current & !(0xFFu32 << shift)) | ((value as u32) << shift);
                self.write_sound16(aligned, merged as u16);
                return;
            }
            if (0xB0..=0xDF).contains(&offset) {
                let aligned = offset as u32 & !1;
                let shift = (offset & 1) * 8;
                let current = self.read_dma16(aligned) as u32;
                let merged = (current & !(0xFFu32 << shift)) | ((value as u32) << shift);
                self.write_dma16(aligned, merged as u16);
                return;
            }
            if Self::is_sio_register(offset as u32 & !1) {
                let aligned = offset as u32 & !1;
                let shift = (offset & 1) * 8;
                let current = self.read_sio16(aligned) as u32;
                let merged = (current & !(0xFFu32 << shift)) | ((value as u32) << shift);
                self.write_sio16(aligned, merged as u16);
                return;
            }
            match offset {
                0x0 => {
                    self.io[0x0] = value;
                    self.ppu
                        .write_dispcnt(u16::from_le_bytes([self.io[0], self.io[1]]));
                    self.vram_bitmap_mode = matches!(self.io[0] & 7, 3..=5);
                }
                0x1 => {
                    self.io[0x1] = value;
                    self.ppu
                        .write_dispcnt(u16::from_le_bytes([self.io[0], self.io[1]]));
                    self.vram_bitmap_mode = matches!(self.io[0] & 7, 3..=5);
                }
                0x4 => {
                    self.io[0x4] = value;
                    self.ppu
                        .write_dispstat(u16::from_le_bytes([self.io[4], self.io[5]]));
                }
                0x5 => {
                    self.io[0x5] = value;
                    self.ppu
                        .write_dispstat(u16::from_le_bytes([self.io[4], self.io[5]]));
                }
                0x6 | 0x7 => {}
                // mGBA: 影片暫存器寫入遮罩（mGBA renderer writeVideoRegister；
                // suite「I/O read tests」）。
                0x8 | 0xA | 0xC | 0xE => self.io[offset] = value,
                0x9 | 0xB => self.io[offset] = value & 0xDF,
                0xD | 0xF => self.io[offset] = value,
                0x48..=0x4B => self.io[offset] = value & 0x3F,
                0x50 => self.io[offset] = value,
                0x51 => self.io[offset] = value & 0x3F,
                0x52 | 0x53 => self.io[offset] = value & 0x1F,
                0x130 | 0x131 => {}
                0x200 => {
                    self.ie = (self.ie & 0xFF00) | value as u16;
                    // Python: `IoRegisters` 會將 IE 原始 bytes 留喺 `_bytes`；
                    // BUS snapshot 的 raw IO 要一致（實際 IE 讀取仍用欄位）。
                    self.io[0x200] = value;
                }
                0x201 => {
                    self.ie = (self.ie & 0x00FF) | (((value as u16) << 8) & 0x3F00);
                    self.io[0x201] = value;
                }
                0x202 => self.if_ &= !(value as u16) & 0x3FFF,
                0x203 => self.if_ &= !((value as u16) << 8) & 0x3FFF,
                0x208 => {
                    self.ime = value & 1 != 0;
                    self.io[0x208] = value;
                }
                0x209 => self.io[0x209] = value,
                0x301 => {
                    if value & 0x80 != 0 {
                        self.halt_requested = true;
                    }
                    self.io[offset] = value;
                }
                _ => self.io[offset] = value,
            }
            return;
        }
        if (PALETTE_START..=PALETTE_END).contains(&address) {
            let offset = ((address - PALETTE_START) as usize) % PALETTE_SIZE;
            let aligned = offset & !1;
            self.palette[aligned] = value;
            self.palette[aligned + 1] = value;
            self.pal_writes += 1;
            self.pal_last = address;
            return;
        }
        if (VRAM_START..=VRAM_END).contains(&address) {
            self.write_vram8(Self::vram_index(address), value);
            return;
        }
        if (OAM_START..=OAM_END).contains(&address) {
            return;
        }
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            self.eeprom_write_bit(value & 1);
            return;
        }
        if (ROM_START..=ROM_END).contains(&address) {
            return;
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            self.write_save8(Self::save_offset(address), value);
        }
    }

    pub fn write16(&mut self, address: u32, value: u16) {
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            self.eeprom_write_bit((value & 1) as u8);
            return;
        }
        let bytes = value.to_le_bytes();
        if address == IO_START + 0x300 {
            self.io[0x300..0x302].copy_from_slice(&bytes);
            return;
        }
        if (IO_START + 0x60..=IO_START + 0xAF).contains(&address) {
            let offset = address - IO_START;
            let data = value.to_le_bytes();
            if offset == 0xA0 {
                self.push_fifo(0, &data);
            } else if offset == 0xA4 {
                self.push_fifo(1, &data);
            } else {
                self.write_sound16(offset, value);
            }
            return;
        }
        if (IO_START + 0x100..=IO_START + 0x10F).contains(&address) {
            self.write_timer16(address - IO_START, value);
            return;
        }
        if (IO_START + 0xB0..=IO_START + 0xDF).contains(&address) {
            self.write_dma16(address - IO_START, value);
            return;
        }
        if (IO_START + 0x120..=IO_START + 0x15A).contains(&address) {
            let offset = address - IO_START;
            let aligned = offset & !1;
            if Self::is_sio_register(aligned) {
                self.write_sio16(aligned, value);
                return;
            }
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            // mGBA: 8-bit 匯流排：wide store 只寫原始位址的 1 個 byte，
            // byte 由位址低 bit 揀（mGBA STORE_SRAM；suite SRAM store）。
            let lane = (address & 1) * 8;
            self.write_save8(Self::save_offset(address), (value >> lane) as u8);
            return;
        }
        if (PALETTE_START..=PALETTE_END).contains(&address) {
            let offset = ((address - PALETTE_START) as usize) % PALETTE_SIZE;
            let aligned = offset & !1;
            self.palette[aligned] = bytes[0];
            self.palette[aligned + 1] = bytes[1];
            self.pal_writes += 1;
            self.pal_last = address;
            return;
        }
        if (OAM_START..=OAM_END).contains(&address) {
            let offset = ((address - OAM_START) as usize) % OAM_SIZE;
            let aligned = offset & !1;
            self.oam[aligned] = bytes[0];
            self.oam[aligned + 1] = bytes[1];
            return;
        }
        if (VRAM_START..=VRAM_END).contains(&address) {
            let address = address & !1;
            let first = Self::vram_index(address);
            let second = Self::vram_index(address.wrapping_add(1));
            self.vram[first] = bytes[0];
            self.vram[second] = bytes[1];
            return;
        }
        self.write8(address, bytes[0]);
        self.write8(address.wrapping_add(1), bytes[1]);
    }

    pub fn write32(&mut self, address: u32, value: u32) {
        if self.save_kind.is_eeprom() && Self::eeprom_covers(address) {
            self.eeprom_write_bit((value & 1) as u8);
            return;
        }
        let bytes = value.to_le_bytes();
        if (IO_START + 0x80..=IO_START + 0xAF).contains(&address) {
            let offset = address - IO_START;
            if offset == 0xA0 {
                self.push_fifo(0, &bytes);
            } else if offset == 0xA4 {
                self.push_fifo(1, &bytes);
            } else {
                self.write16(address, value as u16);
                self.write16(address.wrapping_add(2), (value >> 16) as u16);
            }
            return;
        }
        if (IO_START + 0x100..=IO_START + 0x10F).contains(&address) {
            self.write_timer32(address - IO_START, value);
            return;
        }
        if (IO_START + 0xB0..=IO_START + 0xDF).contains(&address) {
            self.write_dma32(address - IO_START, value);
            return;
        }
        if (IO_START..=IO_END).contains(&address) {
            // mGBA: 32-bit I/O store 等同兩個 16-bit 寫入（mGBA `GBAIOWrite32` 的
            // default）；否則 SIOCNT 之類有寫入遮罩的暫存器會被低 byte 的
            // 中間值破壞（suite「SIO timing tests」Normal8/256k）。
            self.write16(address, value as u16);
            self.write16(address.wrapping_add(2), (value >> 16) as u16);
            return;
        }
        if (SRAM_START..=SRAM_END).contains(&address) {
            // mGBA: 8-bit 匯流排：wide store 只寫原始位址的 1 個 byte，
            // byte 由位址低 2 bit 揀（mGBA STORE_SRAM；suite SRAM store）。
            let lane = (address & 3) * 8;
            self.write_save8(Self::save_offset(address), (value >> lane) as u8);
            return;
        }
        if (PALETTE_START..=PALETTE_END).contains(&address) {
            let offset = ((address - PALETTE_START) as usize) % PALETTE_SIZE;
            let aligned = offset & !3;
            self.palette[aligned..aligned + 4].copy_from_slice(&bytes);
            self.pal_writes += 1;
            self.pal_last = address;
            return;
        }
        if (OAM_START..=OAM_END).contains(&address) {
            let offset = ((address - OAM_START) as usize) % OAM_SIZE;
            let aligned = offset & !3;
            self.oam[aligned..aligned + 4].copy_from_slice(&bytes);
            return;
        }
        if (VRAM_START..=VRAM_END).contains(&address) {
            let address = address & !3;
            for (offset, byte) in bytes.iter().enumerate() {
                let index = Self::vram_index(address.wrapping_add(offset as u32));
                self.vram[index] = *byte;
            }
            return;
        }
        let address = if (EWRAM_START..=IWRAM_END).contains(&address) {
            address & !3
        } else {
            address
        };
        for (offset, byte) in bytes.iter().enumerate() {
            self.write8(address.wrapping_add(offset as u32), *byte);
        }
    }

    /// CPU fetch 用的快速路徑。指令 prefetch 不更新 open bus：硬體 open bus
    /// 保留的是最後一次「資料」讀取的值（suite「ROM out-of-bounds load」）。
    pub fn fetch32(&mut self, address: u32) -> u32 {
        self.read32_raw(address)
    }

    /// 讀取一個 region 的 raw bytes（debug／differential 用）。
    pub fn region(&self, name: Region) -> &[u8] {
        match name {
            Region::Bios => &self.bios,
            Region::Ewram => &self.ewram,
            Region::Iwram => &self.iwram,
            Region::Io => &self.io,
            Region::Palette => &self.palette,
            Region::Vram => &self.vram,
            Region::Oam => &self.oam,
            Region::Rom => &self.rom,
            Region::Sram => &self.sram,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Bios,
    Ewram,
    Iwram,
    Io,
    Palette,
    Vram,
    Oam,
    Rom,
    Sram,
}
