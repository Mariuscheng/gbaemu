//! ARM7TDMI CPU 核心（Rust native 實作）：ARM／THUMB 解碼、執行、例外、HLE SWI 與週期模型。
//!
//! 未實作的 opcode 回傳 `CpuError::Unsupported`，不猜測語意；Python `cpu/` 為 reference oracle。

use crate::bus::Bus;
use crate::{SnapshotReader, put_u32, put_u64};

pub(crate) const CPSR_N: u32 = 1 << 31;
pub(crate) const CPSR_Z: u32 = 1 << 30;
pub(crate) const CPSR_C: u32 = 1 << 29;
pub(crate) const CPSR_V: u32 = 1 << 28;
pub(crate) const CPSR_T: u32 = 1 << 5;
pub(crate) const CPSR_I: u32 = 1 << 7;
pub(crate) const CPSR_MODE_MASK: u32 = 0x1F;
pub(crate) const MODE_USER: u32 = 0x10;
pub(crate) const MODE_FIQ: u32 = 0x11;
pub(crate) const MODE_IRQ: u32 = 0x12;
pub(crate) const MODE_SVC: u32 = 0x13;
pub(crate) const MODE_ABT: u32 = 0x17;
pub(crate) const MODE_UND: u32 = 0x1B;
pub(crate) const MODE_SYS: u32 = 0x1F;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuError {
    Unsupported { pc: u32, opcode: u32, thumb: bool },
    Swi { pc: u32, number: u8 },
    HleUnsupported(u8),
    Bus(crate::bus::BusError),
}

impl From<crate::bus::BusError> for CpuError {
    fn from(value: crate::bus::BusError) -> Self {
        Self::Bus(value)
    }
}

mod arm;
mod cycles;
mod hle;
mod thumb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cpu {
    pub regs: [u32; 16],
    pub cpsr: u32,
    pub spsr: u32,
    pub halted: bool,
    /// IntrWait 的等待旗標（0 = 任意 IRQ）。
    pub wait_irq: u16,
    /// IntrWait 期間收到 IRQ：handler 完成後仍要返去 halt 等旗標。
    pub resume_halt_irq: bool,
    pub cycles: u64,
    /// 下一條 fetch 是否 non-sequential（cycle model 用）。
    pub nseq_fetch: bool,
    /// 由 bus／Core 設定的 IRQ line；CPU 在下一個 instruction boundary 檢查。
    pub irq_pending: bool,
    /// Python reference 的 IRQ 管線延遲倒數（snapshot 相容用）。
    pub irq_wait: i32,
    /// 診斷用：HLE IRQ handler 的巢狀深度（`GBAEMU_IRQ_TRACE=1` 時比對
    /// enter／return；唔入 snapshot）。
    hle_irq_depth: u32,
    /// Thumb BL 的第一個 halfword 已解碼，等待第二個。
    pub thumb_bl_high: Option<u32>,
    /// Exception mode banks: FIQ/IRQ/SVC/ABT/UND 的 (SP, LR)。
    banked_sp_lr: [[u32; 2]; 5],
    /// Exception mode 的 SPSR。
    banked_spsr: [u32; 5],
    /// FIQ banked r8-r12 與非 FIQ 的 r8-r12。
    fiq_r8_12: [u32; 5],
    usr_r8_12: [u32; 5],
    /// User/System bank 的 SP/LR（S=1 的 LDM/STM 需要）。
    usr_sp: u32,
    usr_lr: u32,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        let mut cpu = Self {
            regs: [0; 16],
            cpsr: MODE_SVC,
            spsr: 0,
            halted: false,
            wait_irq: 0,
            resume_halt_irq: false,
            cycles: 0,
            nseq_fetch: false,
            irq_pending: false,
            irq_wait: -1,
            hle_irq_depth: 0,
            thumb_bl_high: None,
            banked_sp_lr: [[0; 2]; 5],
            banked_spsr: [0; 5],
            fiq_r8_12: [0; 5],
            usr_r8_12: [0; 5],
            usr_sp: 0,
            usr_lr: 0,
        };
        cpu.regs[13] = 0x0300_7F00;
        cpu.regs[14] = 0;
        cpu.regs[15] = 0x0800_0000;
        cpu
    }

    fn bank_index(mode: u32) -> Option<usize> {
        match mode {
            MODE_FIQ => Some(0),
            MODE_IRQ => Some(1),
            MODE_SVC => Some(2),
            MODE_ABT => Some(3),
            MODE_UND => Some(4),
            _ => None,
        }
    }

    fn is_user_mode(mode: u32) -> bool {
        mode == MODE_SYS || mode == MODE_USER
    }

    fn save_current_bank(&mut self) {
        let mode = self.cpsr & CPSR_MODE_MASK;
        if Self::is_user_mode(mode) {
            self.usr_sp = self.regs[13];
            self.usr_lr = self.regs[14];
            return;
        }
        if let Some(index) = Self::bank_index(mode) {
            self.banked_sp_lr[index] = [self.regs[13], self.regs[14]];
            self.banked_spsr[index] = self.spsr;
        }
    }

    fn restore_bank(&mut self, mode: u32) {
        if Self::is_user_mode(mode) {
            self.regs[13] = self.usr_sp;
            self.regs[14] = self.usr_lr;
            // Python: `RegisterFile.switch_mode()` 會由 `banked_spsr` 取 SPSR；
            // User/System bank 冇 SPSR entry，所以係 0。
            self.spsr = 0;
            return;
        }
        if let Some(index) = Self::bank_index(mode) {
            self.regs[13] = self.banked_sp_lr[index][0];
            self.regs[14] = self.banked_sp_lr[index][1];
            self.spsr = self.banked_spsr[index];
        }
    }

    pub(super) fn user_get(&self, reg: usize) -> u32 {
        let mode = self.cpsr & CPSR_MODE_MASK;
        if reg < 8 || reg == 15 {
            return self.regs[reg];
        }
        if (8..=12).contains(&reg) {
            if mode == MODE_FIQ {
                return self.usr_r8_12[reg - 8];
            }
            return self.regs[reg];
        }
        if Self::is_user_mode(mode) {
            return self.regs[reg];
        }
        if reg == 13 { self.usr_sp } else { self.usr_lr }
    }

    pub(super) fn user_set(&mut self, reg: usize, value: u32) {
        if reg < 8 {
            self.regs[reg] = value;
            return;
        }
        if reg == 15 {
            self.regs[15] = value & if self.cpsr & CPSR_T != 0 { !1 } else { !3 };
            return;
        }
        if (8..=12).contains(&reg) {
            if self.cpsr & CPSR_MODE_MASK == MODE_FIQ {
                self.usr_r8_12[reg - 8] = value;
                // HARDWARE: ARM7TDMI「LDM^ glitch」：User bank 寫入同時 OR 進 FIQ 組。
                self.regs[reg] |= value;
            } else {
                self.regs[reg] = value;
            }
            return;
        }
        if Self::is_user_mode(self.cpsr & CPSR_MODE_MASK) {
            self.regs[reg] = value;
        } else if reg == 13 {
            self.usr_sp = value;
        } else {
            self.usr_lr = value;
        }
    }

    fn swap_fiq_regs(&mut self, enter: bool) {
        if enter {
            self.usr_r8_12.copy_from_slice(&self.regs[8..13]);
            self.regs[8..13].copy_from_slice(&self.fiq_r8_12);
        } else {
            self.fiq_r8_12.copy_from_slice(&self.regs[8..13]);
            self.regs[8..13].copy_from_slice(&self.usr_r8_12);
        }
    }

    /// 切換 mode，處理 exception bank 與 FIQ r8-r12。
    pub fn switch_mode(&mut self, new_mode: u32) {
        let old_mode = self.cpsr & CPSR_MODE_MASK;
        if old_mode == new_mode {
            return;
        }
        self.save_current_bank();
        if old_mode == MODE_FIQ && new_mode != MODE_FIQ {
            self.swap_fiq_regs(false);
        }
        self.restore_bank(new_mode);
        if new_mode == MODE_FIQ && old_mode != MODE_FIQ {
            self.swap_fiq_regs(true);
        }
        self.cpsr = (self.cpsr & !CPSR_MODE_MASK) | new_mode;
    }

    /// Exception entry：儲存 SPSR／LR，切 mode，PC = vector。
    pub fn enter_exception(&mut self, mode: u32, vector: u32, return_addr: u32) {
        let old_cpsr = self.cpsr;
        self.save_current_bank();
        let old_mode = old_cpsr & CPSR_MODE_MASK;
        if old_mode == MODE_FIQ && mode != MODE_FIQ {
            self.swap_fiq_regs(false);
        }
        self.restore_bank(mode);
        if mode == MODE_FIQ && old_mode != MODE_FIQ {
            self.swap_fiq_regs(true);
        }
        self.spsr = old_cpsr;
        if let Some(index) = Self::bank_index(mode) {
            // Python: `RegisterFile.spsr_set()` 喺 exception entry 就寫入目標
            // bank 的 `banked_spsr`；Rust 之前要等 exception return 才寫，
            // 所以 handler 未返回時 snapshot 會見到 0。
            self.banked_spsr[index] = old_cpsr;
        }
        self.cpsr = (old_cpsr & !CPSR_MODE_MASK & !CPSR_T) | mode | CPSR_I;
        self.regs[14] = return_addr;
        self.regs[15] = vector;
    }

    /// Exception return：CPSR ← SPSR，切 mode，PC = target。
    pub fn exception_return(&mut self, target: u32) {
        let new_cpsr = self.spsr;
        let new_mode = new_cpsr & CPSR_MODE_MASK;
        self.save_current_bank();
        self.switch_mode(new_mode);
        self.cpsr = new_cpsr;
        self.regs[15] = target & if new_cpsr & CPSR_T != 0 { !1 } else { !3 };
    }

    pub fn thumb(&self) -> bool {
        self.cpsr & CPSR_T != 0
    }

    pub(super) fn set_flag(&mut self, flag: u32, value: bool) {
        if value {
            self.cpsr |= flag;
        } else {
            self.cpsr &= !flag;
        }
    }

    pub(super) fn nz(&mut self, value: u32) {
        self.set_flag(CPSR_N, value & CPSR_N != 0);
        self.set_flag(CPSR_Z, value == 0);
    }

    pub(super) fn condition_ok(&self, cond: u32) -> bool {
        let n = self.cpsr & CPSR_N != 0;
        let z = self.cpsr & CPSR_Z != 0;
        let c = self.cpsr & CPSR_C != 0;
        let v = self.cpsr & CPSR_V != 0;
        match cond {
            0x0 => z,
            0x1 => !z,
            0x2 => c,
            0x3 => !c,
            0x4 => n,
            0x5 => !n,
            0x6 => v,
            0x7 => !v,
            0x8 => c && !z,
            0x9 => !c || z,
            0xA => n == v,
            0xB => n != v,
            0xC => !z && n == v,
            0xD => z || n != v,
            0xE => true,
            _ => false,
        }
    }

    pub(super) fn shift(&self, value: u32, kind: u32, amount: u32, carry_in: bool) -> (u32, bool) {
        let mut amount = amount;
        match kind {
            0 => {
                if amount == 0 {
                    return (value, carry_in);
                }
                if amount < 32 {
                    (value << amount, ((value >> (32 - amount)) & 1) != 0)
                } else if amount == 32 {
                    (0, (value & 1) != 0)
                } else {
                    (0, false)
                }
            }
            1 => {
                if amount == 0 {
                    amount = 32;
                }
                if amount < 32 {
                    (value >> amount, ((value >> (amount - 1)) & 1) != 0)
                } else {
                    (
                        0,
                        if amount == 32 {
                            value >> 31 != 0
                        } else {
                            false
                        },
                    )
                }
            }
            2 => {
                if amount == 0 {
                    amount = 32;
                }
                if amount < 32 {
                    (
                        ((value as i32) >> amount) as u32,
                        ((value >> (amount - 1)) & 1) != 0,
                    )
                } else {
                    (
                        if value & 0x8000_0000 != 0 {
                            0xFFFF_FFFF
                        } else {
                            0
                        },
                        value >> 31 != 0,
                    )
                }
            }
            _ => {
                // HARDWARE: 暫存器指定的 ROR #0 / #32 是 no-op，C 不變；
                // RRX 只存在於立即值編碼，由 operand2 另外處理。
                if amount == 0 {
                    return (value, carry_in);
                }
                let amount = amount & 31;
                if amount == 0 {
                    (value, carry_in)
                } else {
                    (
                        value.rotate_right(amount),
                        ((value >> (amount - 1)) & 1) != 0,
                    )
                }
            }
        }
    }

    pub(super) fn operand2(&mut self, instr: u32, carry_in: bool) -> (u32, bool) {
        if instr & (1 << 25) != 0 {
            let imm = instr & 0xFF;
            let rot = ((instr >> 8) & 0xF) * 2;
            if rot == 0 {
                (imm, carry_in)
            } else {
                let value = imm.rotate_right(rot);
                (value, ((value >> 31) & 1) != 0)
            }
        } else {
            let rm = (instr & 0xF) as usize;
            let mut value = self.regs[rm];
            if instr & (1 << 4) != 0 {
                // HARDWARE: 暫存器指定的移位：R15 讀到 PC+12（ARM7TDMI），立即數移位則是 PC+8。
                if rm == 15 {
                    value = value.wrapping_add(4);
                }
                let rs = ((instr >> 8) & 0xF) as usize;
                let amount = self.regs[rs] & 0xFF;
                if amount == 0 {
                    // HARDWARE: 移位量 0：值與 C 都不變（只有「立即數編碼 0」才代表 32）。
                    (value, carry_in)
                } else {
                    self.shift(value, (instr >> 5) & 3, amount, carry_in)
                }
            } else {
                let kind = (instr >> 5) & 3;
                let amount = (instr >> 7) & 0x1F;
                if kind == 3 && amount == 0 {
                    // HARDWARE: RRX：C 進 bit31，bit0 進 C
                    (((carry_in as u32) << 31) | (value >> 1), value & 1 != 0)
                } else {
                    self.shift(value, kind, amount, carry_in)
                }
            }
        }
    }

    pub fn step(&mut self, bus: &mut Bus) -> Result<u32, CpuError> {
        let start_cycles = self.cycles;
        let result = self.step_inner(bus);
        match result {
            Ok(cost) => {
                self.cycles = start_cycles + cost as u64;
                Ok(cost)
            }
            Err(error) => Err(error),
        }
    }

    /// 偷看下一條 instruction 的 cycle cost，唔執行、唔改變機器狀態。
    ///
    /// 用於 native backend 的 `step_cycles()`：先確認預算夠，才真正 step，
    /// 以符合 SPEC「不得超出 n」的契約。只會暫時改動 `nseq_fetch` 同
    /// `prefetch_last_pc`，計完即刻還原。
    pub fn peek_cycles(&mut self, bus: &mut Bus) -> u32 {
        if self.halted {
            return 1;
        }
        let saved_nseq = self.nseq_fetch;
        let saved_prefetch = bus.prefetch_last_pc;
        let pc = self.regs[15];
        let cost = if self.thumb() {
            let aligned = pc & !1;
            let instr = bus.read16(aligned) as u32;
            self.thumb_cycles(bus, aligned, instr)
        } else {
            let aligned = pc & !3;
            let instr = bus.fetch32(aligned);
            let cond = instr >> 28;
            if cond == 0xF || self.condition_ok(cond) {
                self.arm_cycles(bus, aligned, instr)
            } else {
                self.bubble_cycles(bus, aligned, 4)
            }
        };
        self.nseq_fetch = saved_nseq;
        bus.prefetch_last_pc = saved_prefetch;
        cost
    }

    fn step_inner(&mut self, bus: &mut Bus) -> Result<u32, CpuError> {
        let pc = self.regs[15];
        // mGBA: `activeRegion`：喺 BIOS 區執行時 BIOS 讀取回真實內容，
        // 離開之後只回 biosPrefetch。
        bus.in_bios = pc < 0x4000;
        if self.halted {
            let intr_wait = self.wait_irq != 0;
            let wake = if intr_wait {
                // Python: IntrWait：目標旗標可能喺 handler 入面出現又被 ack，所以同時睇
                // sticky 的 `irq_seen`（Python reference 的 irq_seen 模型）。
                (bus.if_ | bus.irq_seen) & self.wait_irq != 0
            } else {
                bus.ie & bus.if_ != 0
            };
            if wake {
                self.halted = false;
                if intr_wait {
                    let ram = bus.read16(0x0300_7FF8);
                    bus.write16(0x0300_7FF8, ram & !self.wait_irq);
                    bus.irq_seen &= !self.wait_irq;
                }
                self.wait_irq = 0;
                // suite: IntrWait（BIOS SWI 0x04）會等 IRQ handler 行完先返回主程式，
                // 所以喚醒時即刻投遞 IRQ。suite「Timer count-up」靠呢個次序：
                // handler 要先扣 irqCounter，主程式先再寫新值；掉轉就會形成
                // IRQ storm。Halt（SWI 0x02）就維持「先執行 SWI 後一條指令、
                // 再喺 boundary 檢查」嘅模型（suite「SIO timing tests」）。
                if intr_wait && bus.ime && (bus.ie & bus.if_) != 0 && self.cpsr & CPSR_I == 0 {
                    let next_pc = self.regs[15];
                    self.enter_irq(next_pc);
                    self.hle_irq_enter(bus);
                    self.irq_wait = -1;
                    self.irq_pending = false;
                    self.cycles += 3;
                    return Ok(3);
                }
            }
            self.cycles += 1;
            return Ok(1);
        }
        if self.cpsr & CPSR_MODE_MASK == MODE_IRQ && (pc == 0x138 || pc == 0x13C) {
            return Ok(self.hle_irq_return(bus));
        }
        if self.irq_pending && self.cpsr & CPSR_I == 0 {
            self.irq_pending = false;
        }
        if self.thumb() {
            let aligned_pc = pc & !1;
            let instr = bus.read16(aligned_pc) as u32;
            let cost = self.thumb_cycles(bus, aligned_pc, instr);
            return match self.step_thumb(bus, aligned_pc) {
                Ok(_) => Ok(cost),
                Err(error) => Err(error),
            };
        }
        let aligned_pc = pc & !3;
        let instr = bus.fetch32(aligned_pc);
        let cond = instr >> 28;
        let cost = if cond == 0xF || self.condition_ok(cond) {
            self.arm_cycles(bus, aligned_pc, instr)
        } else {
            self.bubble_cycles(bus, aligned_pc, 4)
        };
        match self.step_arm(bus, aligned_pc) {
            Ok(_) => Ok(cost),
            Err(error) => Err(error),
        }
    }

    pub(super) fn bubble_cycles(&self, bus: &Bus, pc: u32, width: u32) -> u32 {
        if bus.functional {
            1
        } else {
            bus.access_cost(pc, width, true)
        }
    }

    /// 套用 HLE／BIOS post-boot 的 CPU 狀態（規格 2.1.1）。
    pub fn apply_post_boot(&mut self) {
        *self = Cpu::new();
        self.regs = [0; 16];
        self.regs[13] = 0x0300_7F00;
        self.regs[15] = 0x0800_0000;
        self.cpsr = MODE_SYS;
        self.spsr = 0;
        self.banked_sp_lr[1] = [0x0300_7FA0, 0];
        self.banked_sp_lr[2] = [0x0300_7FE0, 0];
        self.usr_sp = 0x0300_7F00;
        self.usr_lr = 0;
        self.halted = false;
        self.cycles = 0;
        self.nseq_fetch = false;
        self.irq_pending = false;
        self.irq_wait = -1;
        self.wait_irq = 0;
        self.resume_halt_irq = false;
        self.thumb_bl_high = None;
    }

    /// IRQ exception：vector 0x18，return address = 下一條 instruction + 4。
    pub fn enter_irq(&mut self, next_pc: u32) {
        self.enter_exception(MODE_IRQ, 0x18, next_pc.wrapping_add(4));
    }

    /// Python `check_irq()` 的 2-cycle pipeline 模型。回傳額外 cycle（0 = 未進場）。
    pub fn check_irq(&mut self, bus: &mut Bus, cycles: u32) -> u32 {
        let line = bus.ime && (bus.ie & bus.if_) != 0;
        self.irq_pending = line;
        if !line || self.cpsr & CPSR_I != 0 {
            self.irq_wait = -1;
            return 0;
        }
        if self.irq_wait < 0 {
            self.irq_wait = if bus.mgba_timing && !bus.functional {
                5
            } else {
                2
            };
            return 0;
        }
        self.irq_wait -= cycles.max(1) as i32;
        if self.irq_wait > 0 {
            return 0;
        }
        self.irq_wait = -1;
        let next_pc = self.regs[15];
        // HARDWARE: IntrWait（SWI 0x04）期間仍然要服務 IRQ；hardware 會叫醒 CPU 行 handler，
        // handler 完成後若等緊嘅旗標未到就再 halt。之前喺 halt 狀態入面直接
        // enter_irq，但 halted 冇清 → CPU 卡死喺 handler 第一條指令，
        // 直到下一個（例：VBlank）旗標到才意外行返（rates.gba 聲效斷斷續續）。
        let was_halted = self.halted;
        if was_halted {
            self.halted = false;
            self.resume_halt_irq = self.wait_irq != 0;
        }
        self.enter_irq(next_pc);
        self.hle_irq_enter(bus);
        self.cycles += 4;
        4
    }

    /// 診斷用 IRQ trace 開關（`GBAEMU_IRQ_TRACE=1`）。
    fn irq_trace_enabled() -> bool {
        std::env::var_os("GBAEMU_IRQ_TRACE").is_some()
    }

    fn irq_trace(args: std::fmt::Arguments<'_>) {
        use std::io::Write;
        drop(writeln!(std::io::stderr(), "{args}"));
    }

    /// BIOS 0x128：存 R0-R3/R12/LR、LR=0x138、PC=[03007FFC]。
    ///
    /// 真 BIOS 0x128..0x134（`gba_bios.bin` 反組譯）：
    /// `push {r0,r1,r2,r3,r12,lr}`／`mov r0,#0x04000000`／
    /// `add lr,pc,#0`（LR=0x138）／`ldr pc,[r0,#-4]`。
    fn hle_irq_enter(&mut self, bus: &mut Bus) {
        let trace = Self::irq_trace_enabled();
        let irq_sp = self.regs[13];
        let saved = [
            self.regs[0],
            self.regs[1],
            self.regs[2],
            self.regs[3],
            self.regs[12],
            self.regs[14],
        ];
        let sp = irq_sp.wrapping_sub(24);
        self.regs[13] = sp;
        for (slot, register) in [0usize, 1, 2, 3, 12].into_iter().enumerate() {
            bus.write32(sp + slot as u32 * 4, self.regs[register]);
        }
        bus.write32(sp + 20, self.regs[14]);
        self.regs[14] = 0x138;
        self.regs[15] = bus.read32(0x0300_7FFC) & !3;
        self.hle_irq_depth = self.hle_irq_depth.saturating_add(1);
        if trace {
            Self::irq_trace(format_args!(
                "GBAEMU_IRQ_ENTER depth={} resume={:08X} cpsr={:08X} spsr={:08X} \
irq_sp={:08X}->{:08X} handler={:08X} saved=[{:08X},{:08X},{:08X},{:08X},r12={:08X},lr={:08X}] \
ie={:04X} ime={} iflags={:04X}",
                self.hle_irq_depth,
                saved[5].wrapping_sub(4),
                self.cpsr,
                self.spsr,
                irq_sp,
                sp,
                self.regs[15],
                saved[0],
                saved[1],
                saved[2],
                saved[3],
                saved[4],
                saved[5],
                bus.ie,
                u8::from(bus.ime),
                bus.if_,
            ));
        }
    }

    /// BIOS 0x138/0x13C：`pop {r0,r1,r2,r3,r12,lr}`／`subs pc,lr,#4`。
    ///
    /// 真 BIOS 0x138：`pop {r0,r1,r2,r3,r12,lr}`；0x13C：
    /// `subs pc,lr,#4`（CPSR←SPSR，PC=LR-4）。
    pub(super) fn hle_irq_return(&mut self, bus: &mut Bus) -> u32 {
        let trace = Self::irq_trace_enabled();
        let sp = self.regs[13];
        let old_cpsr = self.cpsr;
        let old_spsr = self.spsr;
        let mut saved = [0u32; 6];
        for (slot, register) in [0usize, 1, 2, 3, 12].into_iter().enumerate() {
            saved[slot] = bus.read32(sp + slot as u32 * 4);
            self.regs[register] = saved[slot];
        }
        let saved_lr = bus.read32(sp + 20);
        saved[5] = saved_lr;
        self.regs[13] = sp.wrapping_add(24);
        let new_cpsr = self.spsr;
        let new_mode = new_cpsr & CPSR_MODE_MASK;
        self.save_current_bank();
        self.switch_mode(new_mode);
        self.cpsr = new_cpsr;
        self.regs[15] = saved_lr.wrapping_sub(4) & if new_cpsr & CPSR_T != 0 { !1 } else { !3 };
        if trace {
            let depth = self.hle_irq_depth;
            Self::irq_trace(format_args!(
                "GBAEMU_IRQ_RETURN depth={} sp={:08X} cpsr={:08X} spsr={:08X} \
saved=[{:08X},{:08X},{:08X},{:08X},r12={:08X},lr={:08X}] -> cpsr={:08X} pc={:08X}",
                depth,
                sp,
                old_cpsr,
                old_spsr,
                saved[0],
                saved[1],
                saved[2],
                saved[3],
                saved[4],
                saved[5],
                new_cpsr,
                self.regs[15],
            ));
            if depth == 0 {
                Self::irq_trace(format_args!(
                    "GBAEMU_IRQ_RETURN_WITHOUT_ENTER sp={:08X} pc={:08X} \
（BIOS 0x138 冇對應 HLE 0x128；可能係 nested IRQ 或直接跳 BIOS return）",
                    sp, self.regs[15]
                ));
            }
        }
        self.hle_irq_depth = self.hle_irq_depth.saturating_sub(1);
        // HARDWARE: IntrWait 期間被 IRQ 叫醒：handler 完成後如等緊嘅旗標未到，回復 halt。
        if self.resume_halt_irq {
            self.resume_halt_irq = false;
            if self.wait_irq != 0 {
                if (bus.if_ | bus.irq_seen) & self.wait_irq == 0 {
                    self.halted = true;
                } else {
                    let ram = bus.read16(0x0300_7FF8);
                    bus.write16(0x0300_7FF8, ram & !self.wait_irq);
                    bus.irq_seen &= !self.wait_irq;
                }
            }
        }
        self.cycles += 3;
        3
    }

    pub fn snapshot_section(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(204);
        for value in self.regs {
            put_u32(&mut out, value);
        }
        put_u32(&mut out, self.cpsr);
        put_u32(&mut out, self.spsr);
        for [sp, lr] in self.banked_sp_lr {
            put_u32(&mut out, sp);
            put_u32(&mut out, lr);
        }
        put_u32(&mut out, self.usr_sp);
        put_u32(&mut out, self.usr_lr);
        for value in self.banked_spsr {
            put_u32(&mut out, value);
        }
        put_u32(&mut out, 0);
        out.push((self.cpsr & CPSR_MODE_MASK) as u8);
        out.push(u8::from(self.halted));
        for value in self.fiq_r8_12 {
            put_u32(&mut out, value);
        }
        for value in self.usr_r8_12 {
            put_u32(&mut out, value);
        }
        put_u64(&mut out, self.cycles);
        put_u32(&mut out, self.wait_irq as u32);
        put_u32(&mut out, self.irq_wait as u32);
        out.push(u8::from(self.nseq_fetch));
        out.push(0);
        out
    }

    pub fn restore_section(&mut self, data: &[u8]) -> Result<(), String> {
        let mut reader = SnapshotReader::new(data);
        for slot in &mut self.regs {
            *slot = reader.u32().ok_or("CPU snapshot 被截斷")?;
        }
        self.cpsr = reader.u32().ok_or("CPU snapshot 被截斷")?;
        self.spsr = reader.u32().ok_or("CPU snapshot 被截斷")?;
        for [sp, lr] in &mut self.banked_sp_lr {
            *sp = reader.u32().ok_or("CPU snapshot 被截斷")?;
            *lr = reader.u32().ok_or("CPU snapshot 被截斷")?;
        }
        self.usr_sp = reader.u32().ok_or("CPU snapshot 被截斷")?;
        self.usr_lr = reader.u32().ok_or("CPU snapshot 被截斷")?;
        for slot in &mut self.banked_spsr {
            *slot = reader.u32().ok_or("CPU snapshot 被截斷")?;
        }
        let _sys_spsr = reader.u32().ok_or("CPU snapshot 被截斷")?;
        let _bank_mode = reader.u8().ok_or("CPU snapshot 被截斷")?;
        self.halted = reader.u8().ok_or("CPU snapshot 被截斷")? != 0;
        for slot in &mut self.fiq_r8_12 {
            *slot = reader.u32().ok_or("CPU snapshot 被截斷")?;
        }
        for slot in &mut self.usr_r8_12 {
            *slot = reader.u32().ok_or("CPU snapshot 被截斷")?;
        }
        self.cycles = reader.u64().ok_or("CPU snapshot 被截斷")?;
        self.wait_irq = reader.u32().ok_or("CPU snapshot 被截斷")? as u16;
        self.irq_wait = reader.u32().ok_or("CPU snapshot 被截斷")? as i32;
        self.nseq_fetch = reader.u8().ok_or("CPU snapshot 被截斷")? != 0;
        let _t_branch = reader.u8().ok_or("CPU snapshot 被截斷")?;
        self.irq_pending = false;
        self.thumb_bl_high = None;
        self.hle_irq_depth = 0;
        if !reader.finish() {
            return Err("CPU snapshot 長度不符".to_string());
        }
        Ok(())
    }

    /// mGBA `GBALoadBad` 的區域判定：BIOS 0x4000 之後、0x01xxxxxx 同
    /// 0x10000000 以上都係冇裝置驅動匯流排（open bus）。
    pub(super) fn is_bad_load(address: u32) -> bool {
        (0x0000_4000..0x0200_0000).contains(&address) || address >= 0x1000_0000
    }

    /// open bus 值：CPU 管線內已 prefetch 的指令字（mGBA `cpu->prefetch[1]`）。
    /// ARM：PC 暫存器（= 當前指令 + 8）嘅 word；Thumb 依 region 併 halfword。
    pub(super) fn open_bus_word(&mut self, bus: &mut Bus) -> u32 {
        let pc = self.regs[15];
        if self.thumb() {
            let mut value = bus.read16(pc) as u32;
            let earlier = bus.read16(pc.wrapping_sub(2)) as u32;
            match pc >> 24 {
                0x00 | 0x07 => value = (value << 16) | earlier,
                0x03 => {
                    if pc & 2 != 0 {
                        value = (value << 16) | earlier;
                    } else {
                        value |= earlier << 16;
                    }
                }
                _ => value |= value << 16,
            }
            value
        } else {
            bus.fetch32(pc & !3)
        }
    }

    pub(super) fn read_half(&mut self, bus: &mut Bus, address: u32) -> u32 {
        // suite: Game Pak SRAM 是 8-bit 匯流排：bus 讀「原始位址」的 byte 再複製；
        // 未對齊仍要 ROR 8（suite SRAM load：0x6161 → 0x61000061）。
        let sram = (0x0E00_0000..=0x0FFF_FFFF).contains(&address);
        let value = if Self::is_bad_load(address) || Bus::io_read_open_bus(address) {
            // mGBA: open bus 的 16-bit load 取 prefetch word 低 16 bits。
            self.open_bus_word(bus) & 0xFFFF
        } else {
            bus.read16(if sram { address } else { address & !1 }) as u32
        };
        if address & 1 != 0 {
            value.rotate_right(8)
        } else {
            value
        }
    }

    pub(super) fn write_half(&mut self, bus: &mut Bus, address: u32, value: u16) {
        let sram = (0x0E00_0000..=0x0FFF_FFFF).contains(&address);
        bus.write16(if sram { address } else { address & !1 }, value);
    }

    pub(super) fn read_byte(&mut self, bus: &mut Bus, address: u32) -> u32 {
        if Self::is_bad_load(address) || Bus::io_read_open_bus(address) {
            return (self.open_bus_word(bus) >> ((address & 3) * 8)) & 0xFF;
        }
        bus.read8(address) as u32
    }

    pub(super) fn read_word(&mut self, bus: &mut Bus, address: u32) -> u32 {
        // mGBA: SRAM：讀原始位址的 byte 再複製（mGBA LOAD_SRAM；suite SRAM load）。
        if (0x0E00_0000..=0x0FFF_FFFF).contains(&address) {
            return bus.read32(address);
        }
        let mut value = if Self::is_bad_load(address) || Bus::io_read_open_bus(address) {
            self.open_bus_word(bus)
        } else {
            bus.read32(address & !3)
        };
        let rotation = (address & 3) * 8;
        if rotation != 0 {
            value = value.rotate_right(rotation);
        }
        value
    }
}
