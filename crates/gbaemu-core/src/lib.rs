//! `gbaemu-core`：GBA 模擬器 Rust 原生核心。
//!
//! 設計原則：
//! - 所有硬體狀態集中在單一 `Core`，不從 Rust 回呼 Python。
//! - 整數 cycle；不使用 wall clock 或 float 做 timing。
//! - snapshot 用明確 little-endian 編碼，不直接 dump struct。
//! - 搭配 `gbaemu-python`（PyO3）提供 `gbaemu._native`；無 extension 時退回 Python reference。

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 228 scanlines * 1232
pub const FRAME_CYCLES: u64 = 280_896;
pub const SCANLINE_CYCLES: u64 = 1_232;
pub const SCANLINES: u16 = 228;
/// scanline 160 * 1232
pub const VBLANK_START_CYCLE: u64 = 197_120;

mod bus;
mod cpu;
mod ppu;
mod renderer;
mod sha256;
mod snapshot;
mod sound;

pub use bus::{Bus, BusError, Region, SaveKind};
pub use cpu::{Cpu, CpuError};
pub use ppu::Ppu;
pub use sha256::sha256;
pub use snapshot::SNAPSHOT_HEADER_SIZE;

pub(crate) use snapshot::{SnapshotReader, put_u32, put_u64};

/// CPU cycle model 選擇；對應 Python `TimingMode`（timed／timed-mgba）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimingModel {
    /// 舊模型（每條指令 access_cost 相加；Python `TimingMode.FUNCTIONAL` 對照）。
    #[default]
    Legacy,
    /// mGBA 式 active-region accounting（Python `TimingMode.TIMED`）。
    Mgba,
}

/// 與 `api_types.EmulatorConfig` 對應的 Rust 設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreConfig {
    /// 正式路徑固定是 HLE；真實 BIOS 不是 production 需求。
    pub hle_bios: bool,
    /// 是否在 frame 邊界產生 RGB888 framebuffer。
    pub render: bool,
    /// 是否啟用音訊 FIFO／PCM 輸出。
    pub sound: bool,
    /// timed 模式下使用的 CPU cycle model。
    pub timing_model: TimingModel,
    /// `true` = 近似模式：所有記憶體存取都當 1 cycle（Python FUNCTIONAL）。
    /// GUI／production 用 `false`（真 waitstate、prefetch、stall）。
    pub functional: bool,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            hle_bios: true,
            render: true,
            sound: true,
            timing_model: TimingModel::Mgba,
            functional: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuState {
    pub regs: [u32; 16],
    pub cpsr: u32,
    pub spsr: u32,
    pub halted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameResult {
    pub frame_index: u64,
    pub cycles: u64,
    pub halted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    /// 內建進階 HLE；不需要真實 BIOS。
    HleAdvanced,
    /// 只跑不需要 BIOS 的測試 ROM。
    TestRomOnly,
    /// Legacy／optional differential；不是 production 路徑。
    RequireBios,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    RomTooSmall {
        size: usize,
    },
    BadHeader {
        offset: usize,
        expected: u8,
        actual: u8,
    },
    Bus(BusError),
    Cpu(CpuError),
    SnapshotCorrupt(String),
    /// 尚未實作或無法推進的保護錯誤。
    NotImplemented(&'static str),
}

impl From<BusError> for CoreError {
    fn from(value: BusError) -> Self {
        CoreError::Bus(value)
    }
}

impl From<CpuError> for CoreError {
    fn from(value: CpuError) -> Self {
        CoreError::Cpu(value)
    }
}

/// Rust core 的單一 frame 邊界。
#[derive(Debug)]
pub struct Core {
    pub bus: Bus,
    pub cpu: Cpu,
    config: CoreConfig,
    boot_mode: BootMode,
    pub state: CpuState,
    pub cycles: u64,
    pub frame_index: u64,
    framebuffer: Vec<u8>,
    /// 本 frame 已逐線繪製的行數（HBlank 驅動）。
    rendered_lines: u32,
}

impl Core {
    /// 建立 core：驗證 ROM header、初始化 bus／CPU 與 HLE post-boot 狀態。
    pub fn new(rom: Vec<u8>, config: CoreConfig) -> Result<Self, CoreError> {
        if rom.len() < 0xC0 {
            return Err(CoreError::RomTooSmall { size: rom.len() });
        }
        // GBATEK: ROM header fixed byte at 0xB2 is 0x96.
        if rom[0xB2] != 0x96 {
            return Err(CoreError::BadHeader {
                offset: 0xB2,
                expected: 0x96,
                actual: rom[0xB2],
            });
        }
        let mut bus = Bus::new(rom)?;
        bus.mgba_timing = config.timing_model == TimingModel::Mgba;
        // Python: `functional` = 所有存取 1 cycle 的近似模式（Python `TimingMode.FUNCTIONAL`）。
        // production／GUI 用真 waitstate，否則 EWRAM／ROM 會同 IWRAM 一樣快。
        bus.functional = config.functional;
        let mut cpu = Cpu::new();
        if config.hle_bios {
            cpu.apply_post_boot();
            bus.apply_post_boot();
        }
        Ok(Self {
            bus,
            cpu,
            config,
            boot_mode: if config.hle_bios {
                BootMode::HleAdvanced
            } else {
                BootMode::RequireBios
            },
            state: CpuState::default(),
            cycles: 0,
            frame_index: 0,
            framebuffer: vec![0; 240 * 160 * 3],
            rendered_lines: 0,
        })
    }

    pub fn config(&self) -> CoreConfig {
        self.config
    }

    pub fn set_render_enabled(&mut self, enabled: bool) {
        self.config.render = enabled;
    }

    /// 載入真實 BIOS dump（最多 16 KiB）；HLE 開機流程不變，只供應 BIOS 讀取內容。
    pub fn load_bios(&mut self, data: &[u8]) {
        self.bus.load_bios(data);
    }

    pub fn boot_mode(&self) -> BootMode {
        self.boot_mode
    }

    pub fn rom(&self) -> &[u8] {
        &self.bus.rom
    }

    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer
    }

    /// 直接用目前 VRAM／IO／OAM 狀態重畫整個 frame（不推進 CPU）。
    pub fn render_now(&mut self) {
        renderer::render_scanlines(&self.bus, &mut self.framebuffer, 0, 160);
    }

    /// 單步 CPU；tick PPU／timer，服務 DMA，再做 2-cycle IRQ pipeline 檢查。
    pub fn step(&mut self) -> Result<u32, CpuError> {
        let cost = self.cpu.step(&mut self.bus)?;
        self.bus.tick(cost);
        // HARDWARE: 即時 DMA 有起動延遲：CPU 夠快（IWRAM）時，下一條指令（timer read）
        // 會先完成；慢 fetch（ROM）就 DMA 搶先。
        if self.bus.dma_startup > 0 {
            self.bus.dma_startup = self.bus.dma_startup.saturating_sub(cost);
        }
        let dma = if self.bus.dma_startup == 0 {
            self.bus.service_dma()
        } else {
            0
        };
        if dma != 0 {
            self.cpu.cycles += dma as u64;
            self.bus.tick(dma);
        }
        self.bus.poll_keypad();
        let base = cost + dma;
        let irq = self.cpu.check_irq(&mut self.bus, base);
        if irq != 0 {
            self.bus.tick(irq);
        }
        self.render_completed_scanlines();
        self.cycles = self.cpu.cycles;
        self.frame_index = self.bus.ppu.frame_index;
        Ok(base + irq)
    }

    /// 序列化完整機器狀態（ROM SHA 自動計算；config hash 由 adapter 提供）。
    pub fn save_state(&self) -> Vec<u8> {
        self.save_state_with_hashes(sha256(&self.bus.rom), [0u8; 32])
    }

    /// 序列化完整機器狀態，並寫入指定的 ROM／config SHA-256。
    pub fn save_state_with_hashes(&self, rom_sha: [u8; 32], config_sha: [u8; 32]) -> Vec<u8> {
        snapshot::save_state_with_hashes(self, rom_sha, config_sha)
    }

    /// 還原 `save_state()` 產生的 snapshot。
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), CoreError> {
        snapshot::load_state(self, data)
    }

    /// Frame loop：跑到 PPU frame boundary（與 Python `step_frame()` 一致）。
    ///
    /// Renderer 由 HBlank 事件逐線驅動（mid-frame 變更即時反映）；若整個
    /// frame 沒有任何可見 scanline 事件，才退回 frame 尾端整張重畫。
    pub fn run_frame(&mut self) -> Result<FrameResult, CoreError> {
        let start = self.cycles;
        let start_frame = self.bus.ppu.frame_index;
        self.rendered_lines = 0;
        while self.bus.ppu.frame_index == start_frame {
            let cost = self.step()?;
            if cost == 0 {
                return Err(CoreError::NotImplemented("CPU returned zero cycles"));
            }
            self.cycles = self.cpu.cycles;
        }
        self.frame_index = self.bus.ppu.frame_index;
        if self.config.render && self.rendered_lines == 0 {
            renderer::render_scanlines(&self.bus, &mut self.framebuffer, 0, 160);
        }
        Ok(FrameResult {
            frame_index: self.frame_index - 1,
            cycles: self.cycles - start,
            halted: self.cpu.halted,
        })
    }

    /// 依 PPU 已完成的 HBlank 逐線繪製；`config.render` 關閉時只清掉事件。
    fn render_completed_scanlines(&mut self) {
        let lines = self.bus.ppu.take_completed_lines();
        if lines.is_empty() || !self.config.render {
            return;
        }
        for line in lines {
            if line < 160 {
                renderer::render_scanlines(
                    &self.bus,
                    &mut self.framebuffer,
                    line as u32,
                    line as u32 + 1,
                );
                self.rendered_lines += 1;
            }
        }
    }
}
