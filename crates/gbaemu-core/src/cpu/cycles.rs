//! ARM／THUMB 指令週期模型（Legacy 與 mGBA active-region accounting）與 SWI timing。

use crate::bus::Bus;

use super::{CPSR_C, Cpu};

impl Cpu {
    /// 指令 fetch 的 cycle（Python `cpu/cycles.py::_fetch` 的移植）：
    /// ROM 且 WAITCNT bit14（prefetch）開啟 → 1 cycle；否則依序性用
    /// `access_cost`。ROM 帶 internal cycle 的 opcode 會觸發 prefetch
    /// disable bug（fetch 由 1S 變 1N）。
    pub(super) fn fetch_cost(&mut self, bus: &mut Bus, pc: u32, width: u32, internal: bool) -> u32 {
        let mut seq = true;
        if self.nseq_fetch {
            self.nseq_fetch = false;
            seq = false;
        }
        let page = pc >> 24;
        if (0x08..=0x0D).contains(&page) {
            if bus.prefetch_enabled() {
                1
            } else if internal && seq {
                bus.access_cost(pc, width, false)
            } else {
                bus.access_cost(pc, width, seq)
            }
        } else {
            bus.access_cost(pc, width, true)
        }
    }

    /// Legacy data access：`access_cost(nonseq)`。
    fn data_cost(&mut self, bus: &mut Bus, _pc: u32, address: u32, width: u32) -> u32 {
        bus.access_cost(address, width, false)
    }

    /// branch／PC 寫入的 pipeline 重填（mGBA `ARMWritePC` 的 `N+S`）。
    /// `refill_timing` 係「Legacy + 分佈」實驗：fetch/data base 照舊，只補
    /// refill 成本，用嚟分辨「總量錯」同「分佈錯」。
    fn refill_seq(&self, bus: &Bus, address: u32, width: u32) -> u32 {
        if bus.mgba_timing || bus.refill_timing {
            bus.access_cost(address, width, true)
        } else {
            0
        }
    }

    /// L/S 之後補 `N-S`（mGBA post-body）；Legacy 模式唔補。
    fn post_delta(&self, bus: &Bus, pc: u32, width: u32) -> u32 {
        if bus.mgba_timing || bus.refill_timing {
            bus.mgba_refill_delta(pc, width)
        } else {
            0
        }
    }

    /// LDM/STM 的每-unit data cost（mGBA 每個 unit `wait+2`）。
    fn units_cost2(&mut self, bus: &mut Bus, pc: u32, base: u32, count: u32, width: u32) -> u32 {
        let mut cost = self.data_cost(bus, pc, base & !3, width);
        for index in 1..count {
            let address = (base + index * width) & !3;
            cost += bus.access_cost(address, width, true) + u32::from(bus.mgba_timing);
        }
        cost
    }

    /// ARM7TDMI Booth multiplier 的 C flag（全 4 個內部 cycle 時）。
    pub(super) fn multiply_carry_simple(multiplier: u32) -> bool {
        (multiplier >> 30) == 2
    }

    /// Booth multiplier 提早終止時，由 low partial result 推出 C flag。
    pub(super) fn multiply_carry_lo(multiplicand: u32, multiplier: u32, accum: u32) -> bool {
        // HARDWARE: 最低位設 1，令 negation 時 upper bits 反轉；呢個 bit 唔會傳到 carry。
        let multiplicand = multiplicand | 1;

        let booth: i32 = ((multiplier as i32) << 31) >> 31;
        let carry = multiplicand.wrapping_mul(booth as u32);
        let sum = carry.wrapping_add(accum);

        let mut current_booth = booth;
        let mut current_carry = carry;
        let mut current_sum = sum;
        let mut current_accum = accum;

        let mut shift: i32 = 29;
        loop {
            for _ in 0..4 {
                let next_booth: i32 = ((multiplier as i32) << shift) >> shift;
                let factor = next_booth.wrapping_sub(current_booth);
                current_booth = next_booth;
                let addend = multiplicand.wrapping_mul(factor as u32);
                current_accum ^= current_carry ^ addend;
                current_sum = current_sum.wrapping_add(addend);
                current_carry = current_sum.wrapping_sub(current_accum);
                shift -= 2;
            }
            if current_booth == multiplier as i32 {
                break;
            }
        }

        (current_carry >> 31) != 0
    }

    /// Long multiply 用全 4 個 Booth cycle 時，由 high partial result 推出 C flag。
    pub(super) fn multiply_carry_hi(
        multiplicand: u32,
        multiplier: u32,
        accum_hi: u32,
        signed: bool,
    ) -> bool {
        // HARDWARE: 只有最後 3 次 Booth iteration（multiplier 高 6 bits）影響 bit63 carry。
        let (md, mp) = if signed {
            (
                (multiplicand as i32 >> 6) as u32,
                (multiplier as i32 >> 26) as u32,
            )
        } else {
            (multiplicand >> 6, multiplier >> 26)
        };
        let md = md | 1;

        let carry = (!accum_hi) & 0x2000_0000;
        let accum = accum_hi.wrapping_sub(0x0800_0000);

        let booth0: i32 = ((mp as i32) << 27) >> 27;
        let booth1: i32 = ((mp as i32) << 29) >> 29;
        let booth2: i32 = ((mp as i32) << 31) >> 31;
        let factor0 = (mp as i32).wrapping_sub(booth0) as u32;
        let factor1 = booth0.wrapping_sub(booth1) as u32;
        let factor2 = booth1.wrapping_sub(booth2) as u32;

        let addend2 = md.wrapping_mul(factor2);
        let accum = accum.wrapping_sub(addend2 & 0x1000_0000);

        let addend1 = md.wrapping_mul(factor1);
        let accum = accum.wrapping_sub(addend1 & 0x4000_0000);

        let sum = accum.wrapping_add(addend1 & 0x2000_0000);
        let accum = accum.wrapping_sub(carry);

        let addend0 = md.wrapping_mul(factor0);
        let sum = sum.wrapping_add(addend0 & 0x4000_0000);

        ((sum ^ accum) >> 31) != 0
    }

    pub(super) fn mul_m(value: u32, signed: bool) -> u32 {
        let check = |v: u32, bits: u32| -> bool { v == 0 || (signed && v == ((1u32 << bits) - 1)) };
        if check((value >> 8) & 0x00FF_FFFF, 24) {
            1
        } else if check((value >> 16) & 0xFFFF, 16) {
            2
        } else if check((value >> 24) & 0xFF, 8) {
            3
        } else {
            4
        }
    }

    pub(super) fn arm_transfer_offset(&self, instr: u32) -> u32 {
        if instr & (1 << 25) != 0 {
            let rm = self.regs[(instr & 0xF) as usize];
            let kind = (instr >> 5) & 3;
            let amount = (instr >> 7) & 0x1F;
            let carry = self.cpsr & CPSR_C != 0;
            if kind == 3 && amount == 0 {
                // HARDWARE: 位移量 0 的 ROR 編碼 = RRX（C 進 bit31）
                ((u32::from(carry)) << 31) | (rm >> 1)
            } else {
                self.shift(rm, kind, amount, carry).0
            }
        } else {
            instr & 0xFFF
        }
    }

    fn arm_addr(&mut self, _bus: &mut Bus, _pc: u32, instr: u32) -> u32 {
        let rn = ((instr >> 16) & 0xF) as usize;
        let mut base = self.regs[rn];
        if rn == 15 {
            base = base.wrapping_add(8);
        }
        let offset = self.arm_transfer_offset(instr);
        if instr & (1 << 23) != 0 {
            base = base.wrapping_add(offset);
        } else {
            base = base.wrapping_sub(offset);
        }
        if instr & (1 << 24) == 0 {
            base = self.regs[rn];
        }
        base
    }

    fn arm_addr_h(&mut self, _bus: &mut Bus, instr: u32) -> u32 {
        let rn = ((instr >> 16) & 0xF) as usize;
        let mut base = self.regs[rn];
        if rn == 15 {
            base = base.wrapping_add(8);
        }
        let offset = if instr & (1 << 22) != 0 {
            (((instr >> 8) & 0xF) << 4) | (instr & 0xF)
        } else {
            self.regs[(instr & 0xF) as usize]
        };
        if instr & (1 << 23) != 0 {
            base.wrapping_add(offset)
        } else {
            base.wrapping_sub(offset)
        }
    }

    pub(super) fn set_fetch_seq(&mut self, instr: u32, thumb: bool) {
        let mut sequential = false;
        if thumb {
            let op = (instr >> 11) & 0x1F;
            if op == 0x8 {
                let alu = (instr >> 6) & 0xF;
                sequential = matches!(alu, 0xD | 0x2 | 0x3 | 0x4 | 0x7);
            } else if matches!(
                op,
                0x9 | 0xB | 0xD | 0xF | 0x11 | 0x13 | 0x14 | 0x16 | 0x18 | 0x1A | 0x1B
            ) || op == 0x17
            {
                sequential = true;
            }
        } else {
            if instr & 0x0FFF_FFF0 == 0x012F_FF10 || instr & 0x0FFF_FFF0 == 0x012F_FF30 {
                self.nseq_fetch = false;
                return;
            }
            if (instr >> 25) & 0x7 == 0x4
                || (instr >> 26) & 0x3 == 0x1
                || instr & 0x0E00_0F90 == 0x0000_0090
                || instr & 0x0FC0_00F0 == 0x0000_0090
                || instr & 0x0F80_00F0 == 0x0080_0090
                || ((instr >> 25) & 0x7 == 0 && matches!((instr >> 4) & 0xF, 0xB | 0xD | 0xF))
            {
                sequential = true;
            } else if (instr >> 26) & 0x3 == 0 {
                sequential = (instr >> 25) & 1 == 0 && (instr >> 4) & 1 != 0;
            }
        }
        self.nseq_fetch = sequential;
    }

    fn io_word_extra(address: u32) -> bool {
        (0x0400_0000..0x0400_03FF).contains(&address)
            && !(0x0400_0100..0x0400_0110).contains(&address)
            && !(0x0400_0200..0x0400_0300).contains(&address)
    }

    /// mGBA 式 ARM timing（`--mgba` 分支）。
    /// 每條指令 base = `1 + activeSeqCycles32`（我哋 `access_cost` 已等值）；
    /// L/S 後 `N32-S32`、branch `2+N32+S32`、LDM/STM 逐 register wait、
    /// multiply 走 `stall()`，全部用 `bus.mgba_*` 的 mGBA 公約。
    fn arm_cycles_mgba(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        let pc = pc & !3;
        let base = bus.access_cost(pc, 4, true) as i64;
        if (instr >> 25) & 0x7 == 0x5 {
            let mut off = (instr & 0x00FF_FFFF) as i32;
            if off & 0x0080_0000 != 0 {
                off -= 0x0100_0000;
            }
            let target = pc.wrapping_add(8).wrapping_add((off << 2) as u32);
            return (base + self.mgba_write_pc(bus, target, 4) as i64) as u32;
        }
        if (instr >> 24) & 0xF == 0xF {
            if instr & 0x0F00_0000 == 0x0F00_0000 {
                let number = (instr >> 16) & 0xFF;
                return (base + self.mgba_swi_cycles(bus, pc, number, false)).max(1) as u32;
            }
            return base as u32;
        }
        if instr & 0x0FFF_FFF0 == 0x012F_FF10 {
            let target = self.regs[(instr & 0xF) as usize];
            let width = if target & 1 != 0 { 2 } else { 4 };
            return (base + self.mgba_write_pc(bus, target & !1, width) as i64) as u32;
        }
        if instr & 0x0FB0_F000 == 0x0120_F000 || instr & 0x0FB0_F000 == 0x0320_F000 {
            return base as u32;
        }
        if instr & 0x0FFF_0FFF == 0x010F_0000 || instr & 0x0FFF_0FFF == 0x014F_0000 {
            return base as u32;
        }
        if (instr >> 25) & 0x7 == 0x4 {
            let list = instr & 0xFFFF;
            let n = list.count_ones().max(1);
            let address = self.regs[((instr >> 16) & 0xF) as usize] & !3;
            let delta = self.mgba_delta(bus, pc, 4) as i64;
            if instr & (1 << 20) != 0 {
                let mut cost =
                    base + delta + self.mgba_multiple_cost(bus, pc, true, address, n, true);
                if list & 0x8000 != 0 {
                    cost += self.mgba_write_pc(bus, self.regs[15] & !3, 4) as i64;
                }
                return cost.max(1) as u32;
            }
            return (base + delta + self.mgba_multiple_cost(bus, pc, true, address, n, false)).max(1)
                as u32;
        }
        if (instr >> 26) & 0x3 == 0x1 {
            let rd = (instr >> 12) & 0xF;
            let addr = self.arm_addr(bus, pc, instr);
            let width = if instr & (1 << 22) != 0 { 1 } else { 4 };
            let load = instr & (1 << 20) != 0;
            let data = if load {
                self.mgba_data(bus, pc, true, addr, width) as i64
            } else {
                self.mgba_store(bus, pc, true, addr, width) as i64
            };
            let mut cost = base + data + self.mgba_delta(bus, pc, 4) as i64;
            if load && rd == 15 {
                cost += self.mgba_write_pc(bus, self.regs[15] & !3, 4) as i64;
            }
            return cost.max(1) as u32;
        }
        // HARDWARE: MUL / MLA / SMULL / SMLAL / UMULL / UMLAL
        if instr & 0x0F80_00F0 == 0x0080_0090 {
            let rs = self.regs[((instr >> 8) & 0xF) as usize];
            // HARDWARE: Multiply long：bit22=S、bit21=A；WAIT = A ? 2 : 1。
            let signed = instr & (1 << 22) != 0;
            let wait =
                Self::mgba_mul_wait(rs, signed, if instr & (1 << 21) != 0 { 2 } else { 1 }) as i32;
            let mut cost = base
                + self.mgba_stall(bus, pc, true, wait) as i64
                + self.mgba_delta(bus, pc, 4) as i64;
            if bus.prefetch_enabled() {
                // mGBA: Python `_mgba_mul_internal` 用 `mgba_access()` 原值，唔係
                // mGBA wait 公約；所以呢度唔可以減 1。
                let seq32 = bus.access_cost(pc, 4, true) as i32;
                cost += (wait - seq32).max(0) as i64;
            }
            return cost.max(1) as u32;
        }
        if instr & 0x0FC0_00F0 == 0x0000_0090 {
            let rs = self.regs[((instr >> 8) & 0xF) as usize];
            // HARDWARE: MUL/MLA：WAIT = A ? 1 : 0。
            let wait =
                Self::mgba_mul_wait(rs, true, if instr & (1 << 21) != 0 { 1 } else { 0 }) as i32;
            let mut cost = base
                + self.mgba_stall(bus, pc, true, wait) as i64
                + self.mgba_delta(bus, pc, 4) as i64;
            // mGBA: MUL 的 internal cycles 唔應該被 prefetch buffer 吸收；mGBA 將
            // internal wait 直接餵入 GBAMemoryStall，喺 prefetch 下會多扣。
            // 實測：extra = max(0, wait - activeSeqCycles32)。
            if bus.prefetch_enabled() {
                let seq32 = bus.access_cost(pc, 4, true) as i32;
                cost += (wait - seq32).max(0) as i64;
            }
            return cost.max(1) as u32;
        }
        if matches!((instr >> 4) & 0xF, 0xB | 0xD | 0xF) {
            let addr = self.arm_addr_h(bus, instr);
            let width = if (instr >> 4) & 0xF == 0xD { 1 } else { 2 };
            let rd = (instr >> 12) & 0xF;
            let load = instr & (1 << 20) != 0;
            let data = if load {
                self.mgba_data(bus, pc, true, addr, width) as i64
            } else {
                self.mgba_store(bus, pc, true, addr, width) as i64
            };
            let mut cost = base + data + self.mgba_delta(bus, pc, 4) as i64;
            if load && rd == 15 {
                cost += self.mgba_write_pc(bus, self.regs[15] & !3, 4) as i64;
            }
            return cost.max(1) as u32;
        }
        if instr & 0x0E00_0F90 == 0x0000_0090 {
            let addr = self.regs[((instr >> 16) & 0xF) as usize];
            let width = if instr & (1 << 22) != 0 { 1 } else { 4 };
            return (base
                + self.mgba_data(bus, pc, true, addr, width) as i64
                + self.mgba_store(bus, pc, true, addr, width) as i64)
                .max(1) as u32;
        }
        if (instr >> 26) & 0x3 == 0 {
            let rd = (instr >> 12) & 0xF;
            let mut cost = base;
            if (instr >> 25) & 1 == 0 && (instr >> 4) & 1 != 0 {
                cost += 1;
            }
            if rd == 15 {
                cost += self.mgba_write_pc(bus, self.regs[15] & !3, 4) as i64;
            }
            return cost.max(1) as u32;
        }
        base.max(1) as u32
    }

    /// mGBA ARM `ARM_WAIT_SMUL/UMUL` 的 wait 值（未經 stall）。
    fn mgba_mul_wait(value: u32, signed: bool, wait: u32) -> u32 {
        let check = |v: u32, bits: u32| -> bool { v == 0 || (signed && v == ((1u32 << bits) - 1)) };
        if check((value >> 8) & 0x00FF_FFFF, 24) {
            wait + 1
        } else if check((value >> 16) & 0xFFFF, 16) {
            wait + 2
        } else if check((value >> 24) & 0xFF, 8) {
            wait + 3
        } else {
            wait + 4
        }
    }

    /// mGBA `ARMWritePC`／`ThumbWritePC`：`2 + N + S`（我哋公約相加）。
    fn mgba_write_pc(&self, bus: &Bus, target: u32, width: u32) -> u32 {
        bus.access_cost(target, width, false) + bus.access_cost(target, width, true)
    }

    /// mGBA `GBAMemoryStall`；`pc` 係指令位址，mGBA 執行中的 PC 係 A+8（ARM）
    /// 或 A+4（Thumb）。
    fn mgba_stall(&mut self, bus: &mut Bus, pc: u32, arm: bool, wait: i32) -> i32 {
        bus.mgba_stall(pc.wrapping_add(if arm { 8 } else { 4 }), wait)
    }

    /// LDM/STM 成本。
    ///
    /// * 同一 region：照 mGBA `GBALoadMultiple` 的 formula，
    ///   `wait = n*S32 + (load?1:0) + S32 - N32`，再經 `GBAMemoryStall`
    ///   （prefetch on 會吸收部分 wait，甚至變負）。
    /// * 跨區（例如 overflow 測試 OAM→ROM）：mGBA 只用起始 region 會錯，
    ///   所以逐 register 計 nonseq／seq。
    fn mgba_multiple_cost(
        &mut self,
        bus: &mut Bus,
        pc: u32,
        arm: bool,
        start: u32,
        count: u32,
        load: bool,
    ) -> i64 {
        let count = count.max(1);
        let end = start.wrapping_add((count - 1) * 4);
        // mGBA: `GBALoadMultiple`：stall gate 用 **loop 之後** 的 address
        // （start + count*4，未減 writeback），唔係 start。所以由
        // 0x07FFFFEC 開始的 LDM 跑完會到 0x08000000，唔會再經
        // `GBAMemoryStall`（之前我哋用 start gate，錯吸咗 prefetch）。
        let after = start.wrapping_add(count * 4);
        let stall_pc = pc.wrapping_add(if arm { 8 } else { 4 });
        if (start >> 24) == (end >> 24) {
            let seq = bus.access_cost(start, 4, true) as i64;
            let nonseq = bus.access_cost(start, 4, false) as i64;
            let wait = seq * count as i64 + i64::from(load) + seq - nonseq;
            let mut cost = if after < 0x0800_0000 {
                bus.mgba_stall(stall_pc, wait as i32) as i64
            } else {
                wait
            };
            // suite: LDM/STM 的 per-register transfer cycles 唔應該被 prefetch buffer
            // 吸收（同 multiply internal wait 一樣）。實測（suite Timing）：
            // IWRAM/EWRAM 且 prefetch on：
            // LDM +max(0, n-2*seq16)、STM +max(0, n-2*seq16-1)。
            if bus.prefetch_enabled() && start < 0x0800_0000 {
                // mGBA: Python `_mgba_multiple_cost` 用 `mgba_access(pc, 2, 1)` 原值
                // （唔係 mGBA wait 公約），所以呢度唔可以減 1。
                let seq16 = bus.access_cost(pc, 2, true);
                let internal = if load {
                    count.saturating_sub(2 * seq16)
                } else {
                    count.saturating_sub(2 * seq16 + 1)
                };
                cost += internal as i64;
            }
            return cost;
        }
        let mut sum = 0i64;
        let mut prev = start;
        for index in 0..count {
            let addr = start.wrapping_add(index * 4);
            let seq = index > 0 && addr == prev.wrapping_add(4) && (addr >> 24) == (prev >> 24);
            sum += bus.access_cost(addr, 4, seq) as i64;
            prev = addr;
        }
        let total = sum + i64::from(load);
        if after < 0x0800_0000 {
            return bus.mgba_stall(stall_pc, total as i32) as i64;
        }
        total
    }

    /// mGBA data access，已轉做 mGBA 公約。
    fn mgba_data(&mut self, bus: &mut Bus, pc: u32, arm: bool, address: u32, width: u32) -> i32 {
        let pc = pc.wrapping_add(if arm { 8 } else { 4 });
        bus.mgba_data_cost(pc, address, width)
    }

    /// mGBA store access（region wait + 1 + stall）。
    fn mgba_store(&mut self, bus: &mut Bus, pc: u32, arm: bool, address: u32, width: u32) -> i32 {
        let pc = pc.wrapping_add(if arm { 8 } else { 4 });
        bus.mgba_store_cost(pc, address, width)
    }

    /// code region 的 `N32-S32`（我哋 `access_cost` 同公約，差額相同）。
    fn mgba_delta(&self, bus: &Bus, pc: u32, width: u32) -> u32 {
        bus.access_cost(pc, width, false)
            .saturating_sub(bus.access_cost(pc, width, true))
    }

    /// mGBA `GBASwi16` 的 BIOS stall（Div／Sqrt／ArcTan／ArcTan2）。
    fn mgba_bios_stall(&self, number: u32) -> Option<i64> {
        match number {
            0x06 => {
                let num = self.regs[0] as i32;
                let denom = self.regs[1] as i32;
                Some(Self::div_stall(num, denom))
            }
            0x07 => {
                let num = self.regs[1] as i32;
                let denom = self.regs[0] as i32;
                Some(Self::div_stall(num, denom))
            }
            0x08 => Some(Self::sqrt_stall(self.regs[0])),
            0x09 => Some(Self::arctan_stall(self.regs[0] as i32)),
            0x0A => {
                let x = self.regs[0] as i32;
                let y = self.regs[1] as i32;
                Some(Self::arctan2_stall(x, y))
            }
            _ => None,
        }
    }

    fn div_stall(num: i32, denom: i32) -> i64 {
        let loops = (denom as u32).leading_zeros() as i64 - (num as u32).leading_zeros() as i64;
        let loops = loops.max(1);
        4 + 13 * loops + 7
    }

    fn mul_wait_signed(r: i32) -> i64 {
        let r = r as u32;
        if (r & 0xFFFF_FF00) == 0xFFFF_FF00 || r & 0xFFFF_FF00 == 0 {
            1
        } else if (r & 0xFFFF_0000) == 0xFFFF_0000 || r & 0xFFFF_0000 == 0 {
            2
        } else if (r & 0xFF00_0000) == 0xFF00_0000 || r & 0xFF00_0000 == 0 {
            3
        } else {
            4
        }
    }

    fn arctan_stall(i: i32) -> i64 {
        let mut cycles = 37i64;
        let i64v = i as i64;
        cycles += Self::mul_wait_signed((i64v * i64v) as i32);
        let mut a = (-((i as i64 * i as i64) >> 14)) as i32;
        cycles += Self::mul_wait_signed((0xA9i64 * a as i64) as i32);
        let mut b = (((0xA9i64 * a as i64) >> 14) + 0x390) as i32;
        for constant in [0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
            cycles += Self::mul_wait_signed((b as i64 * a as i64) as i32);
            b = (((b as i64 * a as i64) >> 14) + constant) as i32;
        }
        let _ = &mut a;
        cycles
    }

    fn arctan2_stall(x: i32, y: i32) -> i64 {
        if y == 0 || x == 0 {
            return 11;
        }
        let ax = (x as i64).abs();
        let ay = (y as i64).abs();
        // mGBA: `_ArcTan2`：除咗 y==0／x==0 之外，**所有**分支都會呼叫
        // `_ArcTan`（只係之後加 0x4000／0x8000／0xC000／0x10000 偏移）。
        let use_y_over_x = if y >= 0 {
            ax >= ay
        } else if x <= 0 {
            ax > ay
        } else {
            ax >= ay
        };
        let value = if use_y_over_x {
            (y as i64 * 16384) / x as i64
        } else {
            (x as i64 * 16384) / y as i64
        };
        Self::arctan_stall(value as i32)
    }

    fn sqrt_stall(x: u32) -> i64 {
        if x == 0 {
            return 53;
        }
        let mut cycles = 15i64;
        let mut upper = x;
        let mut bound = 1u32;
        while bound < upper {
            upper >>= 1;
            bound <<= 1;
            cycles += 6;
        }
        loop {
            cycles += 6;
            upper = x;
            let mut accum = 0u32;
            let mut lower = bound;
            loop {
                cycles += 5;
                let old_lower = lower;
                if lower <= upper >> 1 {
                    lower <<= 1;
                }
                if old_lower >= upper >> 1 {
                    break;
                }
            }
            loop {
                cycles += 8;
                accum <<= 1;
                if upper >= lower {
                    accum += 1;
                    upper -= lower;
                }
                if lower == bound {
                    break;
                }
                lower >>= 1;
            }
            let old_bound = bound;
            bound += accum;
            bound >>= 1;
            if bound >= old_bound {
                break;
            }
        }
        cycles
    }

    /// SWI 的 mGBA cycle：HLE stall 或「非 HLE」固定開銷。
    /// 純 HLE 的 SWI profile：mGBA 會執行 BIOS stub（`hle-bios.s` 的
    /// `swiBase`／`StallCall`）並補償 18 cycles；我哋唔執行 BIOS 程式碼，
    /// 所以喺 HLE 直接加返 entry + stub + exit 的固定成本。數值係實測校準
    /// （見 docs/architecture/TIMING.md 4e／4f）：Thumb 同 ARM 32-bit fetch
    /// 成本唔同，GamePak 同內部 RAM 亦唔同。
    fn hle_swi_profile(next: u32, width: u32, waitcnt: u16) -> i64 {
        let thumb = width == 2;
        let gamepak = matches!(next >> 24, 0x08..=0x0D);
        let mut profile = match next >> 24 {
            0x02 => {
                if thumb {
                    45
                } else {
                    44
                }
            }
            0x03 => {
                if thumb {
                    43
                } else {
                    42
                }
            }
            0x08..=0x0D => 47,
            _ => {
                if thumb {
                    45
                } else {
                    44
                }
            }
        };
        // suite: WS0 first-access 較短的 config（suite 的 `.N.`／`PN.`／`.NS`／`PNS`，
        // WAITCNT bit2）return refill 少 1 cycle（實測校準，見 TIMING.md 4f）。
        if gamepak && waitcnt & 0x0004 != 0 {
            profile -= 1;
        }
        profile
    }

    /// CpuSet（0x0B）／CpuFastSet（0x0C）的搬運成本。
    ///
    /// mGBA 由 BIOS stub 的搬運 loop 產生時間（`hle-bios.s` 的 `CpuSet`／
    /// `CpuFastSet`）；我哋純 HLE，所以按 element 數量計：32-bit copy 實測
    /// 256 words ≈ 3341 cycles（≈13/word）。fill 模式只寫唔讀，16-bit 模式
    /// 每個 element 成本約一半（見 TIMING.md 4g）。
    fn hle_cpuset_transfer(control: u32) -> i64 {
        let count = (control & 0x001F_FFFF) as i64;
        let fill = control & 0x0100_0000 != 0;
        let width32 = control & 0x0400_0000 != 0;
        let units = count.max(1);
        let per_unit = match (width32, fill) {
            (true, false) => 25,
            (true, true) => 16,
            (false, false) => 13,
            (false, true) => 8,
        };
        13 + units * per_unit
    }

    pub(super) fn mgba_swi_cycles(
        &mut self,
        bus: &mut Bus,
        pc: u32,
        number: u32,
        thumb: bool,
    ) -> i64 {
        if number == 0x0B || number == 0x0C {
            let width = if thumb { 2 } else { 4 };
            let nonseq = bus.access_cost(pc, 2, false) as i64;
            return 45
                + nonseq
                + bus.access_cost(pc, width, false) as i64
                + bus.access_cost(pc, width, true) as i64
                + Self::hle_cpuset_transfer(self.regs[2]);
        }
        if let Some(stall) = self.mgba_bios_stall(number) {
            if stall >= 18 {
                let width = if thumb { 2 } else { 4 };
                let next = pc.wrapping_add(width) & !(width - 1);
                return stall
                    + Self::hle_swi_profile(next, width, bus.waitcnt())
                    + self.mgba_write_pc(bus, next, width) as i64;
            }
            // mGBA: `GBASwi16`：`biosStall < 18` 時唔會經 stub 的 stall loop，
            // 直接 `cycles += biosStall`，之後行正常的「45 + SWI# 讀取 +
            // return」路徑。之前我哋只加 stall，細 stall 的 SWI（例如
            // ArcTan2 的 11 cycles）會少計 ~50 cycles。
            let width = if thumb { 2 } else { 4 };
            let next = pc.wrapping_add(width) & !(width - 1);
            let returns = if thumb {
                bus.access_cost(next, 2, false) + bus.access_cost(next, 2, true)
            } else {
                bus.access_cost(next, 4, false) + bus.access_cost(next, 4, true)
            };
            return stall + 45 + bus.access_cost(pc, 2, false) as i64 + returns as i64;
        }
        let nonseq = bus.access_cost(pc, 2, false) as i64;
        let base = if thumb { 2 } else { 4 };
        45 + nonseq
            + bus.access_cost(pc, base, false) as i64
            + bus.access_cost(pc, base, true) as i64
    }

    pub fn arm_cycles(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        if bus.mgba_timing && !bus.functional {
            return self.arm_cycles_mgba(bus, pc, instr);
        }
        let cost = self.arm_cycles_calc(bus, pc, instr);
        self.set_fetch_seq(instr, false);
        cost
    }

    fn arm_cycles_calc(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        let pc = pc & !3;
        if (instr >> 25) & 0x7 == 0x5 {
            let mut off = (instr & 0x00FF_FFFF) as i32;
            if off & 0x0080_0000 != 0 {
                off -= 0x0100_0000;
            }
            let target = pc.wrapping_add(8).wrapping_add((off << 2) as u32);
            return self.fetch_cost(bus, pc, 4, false)
                + bus.access_cost(target, 4, false)
                + self.refill_seq(bus, target, 4);
        }
        if (instr >> 24) & 0xF == 0xF {
            return 2 * self.fetch_cost(bus, pc, 4, false) + 1;
        }
        if instr & 0x0FFF_FFF0 == 0x012F_FF10 {
            let target = self.regs[(instr & 0xF) as usize] & !3;
            return self.fetch_cost(bus, pc, 4, false)
                + bus.access_cost(target, 4, false)
                + self.refill_seq(bus, target, 4);
        }
        if instr & 0x0FB0_F000 == 0x0120_F000 || instr & 0x0FB0_F000 == 0x0320_F000 {
            return self.fetch_cost(bus, pc, 4, false);
        }
        if instr & 0x0FFF_0FFF == 0x010F_0000 || instr & 0x0FFF_0FFF == 0x014F_0000 {
            return self.fetch_cost(bus, pc, 4, false);
        }
        if (instr >> 25) & 0x7 == 0x4 {
            let n = (instr & 0xFFFF).count_ones().max(1);
            let rn = self.regs[((instr >> 16) & 0xF) as usize] & !3;
            if instr & (1 << 20) != 0 {
                let mut cost = self.fetch_cost(bus, pc, 4, true)
                    + self.units_cost2(bus, pc, rn, n, 4)
                    + (n - 1);
                if instr & 0x8000 != 0 {
                    cost += 2;
                } else {
                    cost += 1;
                }
                cost += self.post_delta(bus, pc, 4);
                return cost;
            }
            return self.fetch_cost(bus, pc, 4, true)
                + self.units_cost2(bus, pc, rn, n, 4)
                + bus.access_cost(rn, 4, false)
                + self.post_delta(bus, pc, 4);
        }
        if (instr >> 26) & 0x3 == 0x1 {
            let rd = (instr >> 12) & 0xF;
            let addr = self.arm_addr(bus, pc, instr);
            if instr & (1 << 20) != 0 {
                let width = if instr & (1 << 22) != 0 { 1 } else { 4 };
                let mut cost = self.fetch_cost(bus, pc, 4, true)
                    + self.data_cost(bus, pc, addr, width)
                    + 1
                    + self.post_delta(bus, pc, 4);
                if rd == 15 {
                    cost += self.fetch_cost(bus, pc, 4, false)
                        + bus.access_cost(pc, 4, false)
                        + self.refill_seq(bus, pc, 4);
                }
                return cost;
            }
            let width = if instr & (1 << 22) != 0 { 1 } else { 4 };
            let mut cost = self.fetch_cost(bus, pc, 4, true)
                + self.data_cost(bus, pc, addr, width)
                + self.post_delta(bus, pc, 4);
            if width == 4 && Self::io_word_extra(addr) {
                cost += 1;
            }
            return cost;
        }
        if instr & 0x0F80_00F0 == 0x0080_0090 {
            let rs = self.regs[((instr >> 8) & 0xF) as usize];
            let signed = instr & (1 << 22) != 0;
            return self.fetch_cost(bus, pc, 4, true)
                + Self::mul_m(rs, signed)
                + if instr & (1 << 21) != 0 { 2 } else { 1 };
        }
        if instr & 0x0FC0_00F0 == 0x0000_0090 {
            let rs = self.regs[((instr >> 8) & 0xF) as usize];
            return self.fetch_cost(bus, pc, 4, true)
                + Self::mul_m(rs, false)
                + if instr & (1 << 21) != 0 { 1 } else { 0 };
        }
        if matches!((instr >> 4) & 0xF, 0xB | 0xD | 0xF) {
            let addr = self.arm_addr_h(bus, instr);
            let width = if (instr >> 4) & 0xF == 0xD { 1 } else { 2 };
            if instr & (1 << 20) != 0 {
                let mut cost = self.fetch_cost(bus, pc, 4, true)
                    + self.data_cost(bus, pc, addr, width)
                    + 1
                    + self.post_delta(bus, pc, 4);
                if (instr >> 12) & 0xF == 15 {
                    cost += self.fetch_cost(bus, pc, 4, false)
                        + bus.access_cost(pc, 4, false)
                        + self.refill_seq(bus, pc, 4);
                }
                return cost;
            }
            return self.fetch_cost(bus, pc, 4, true)
                + self.data_cost(bus, pc, addr, 2)
                + self.post_delta(bus, pc, 4);
        }
        if instr & 0x0E00_0F90 == 0x0000_0090 {
            let addr = self.regs[((instr >> 16) & 0xF) as usize]
                .wrapping_add(self.regs[(instr & 0xF) as usize]);
            return self.fetch_cost(bus, pc, 4, true)
                + 2 * self.data_cost(bus, pc, addr, 4)
                + 1
                + self.post_delta(bus, pc, 4);
        }
        if (instr >> 26) & 0x3 == 0 {
            let rd = (instr >> 12) & 0xF;
            let mut cost = if (instr >> 25) & 1 == 0 && (instr >> 4) & 1 != 0 {
                self.fetch_cost(bus, pc, 4, true) + 1
            } else {
                self.fetch_cost(bus, pc, 4, false)
            };
            if rd == 15 {
                cost += self.fetch_cost(bus, pc, 4, false)
                    + bus.access_cost(pc, 4, false)
                    + self.refill_seq(bus, pc, 4);
            }
            return cost;
        }
        self.fetch_cost(bus, pc, 4, false)
    }

    pub fn thumb_cycles(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        if bus.mgba_timing && !bus.functional {
            return self.thumb_cycles_mgba(bus, pc, instr);
        }
        let cost = self.thumb_cycles_calc(bus, pc, instr);
        self.set_fetch_seq(instr, true);
        cost
    }

    /// mGBA 式 Thumb timing（`--mgba` 分支）：base = `1 + activeSeqCycles16`，
    /// L/S 後 `N16-S16`、branch `2+N16+S16`、LDM/STM 逐 register wait、
    /// multiply 走 `stall()`。
    fn thumb_cycles_mgba(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        let pc = pc & !1;
        let base = bus.access_cost(pc, 2, true) as i64;
        let op = (instr >> 11) & 0x1F;
        let delta = self.mgba_delta(bus, pc, 2) as i64;
        if op >= 0x1C {
            if op == 0x1D {
                return (base
                    + self.mgba_write_pc(
                        bus,
                        self.regs[14].wrapping_add((instr & 0x7FF) << 1) & !1,
                        2,
                    ) as i64) as u32;
            }
            if op == 0x1E {
                let second = bus.read16(pc.wrapping_add(2)) as u32;
                let boff = ((instr & 0x7FF) << 12) | ((second & 0x7FF) << 1);
                let signed = if boff & 0x0040_0000 != 0 {
                    (boff | !0x007F_FFFF) as i32
                } else {
                    boff as i32
                };
                let target = pc.wrapping_add(4).wrapping_add(signed as u32) & !1;
                return (base + self.mgba_write_pc(bus, target, 2) as i64) as u32;
            }
            if op == 0x1F {
                let target = self.regs[14].wrapping_add((instr & 0x7FF) << 1) & !1;
                return (base + self.mgba_write_pc(bus, target, 2) as i64) as u32;
            }
            let mut off = (instr & 0x7FF) as i32;
            if off & 0x400 != 0 {
                off -= 0x800;
            }
            let target = pc.wrapping_add(4).wrapping_add((off << 1) as u32);
            return (base + self.mgba_write_pc(bus, target, 2) as i64) as u32;
        }
        if op == 0x1B && (instr >> 8) & 0xF == 0xF {
            let number = instr & 0xFF;
            return (base + self.mgba_swi_cycles(bus, pc, number, true)).max(1) as u32;
        }
        if instr & 0xFC00 == 0x4400 {
            let op2 = (instr >> 8) & 0x3;
            let rd = (((instr >> 7) & 1) << 3) | (instr & 0x7);
            if op2 == 3 || rd == 15 {
                let target = self.regs[((instr >> 3) & 0xF) as usize];
                let width = if target & 1 != 0 { 2 } else { 4 };
                return (base + self.mgba_write_pc(bus, target & !1, width) as i64) as u32;
            }
            return base as u32;
        }
        if op == 0x1A || op == 0x1B {
            if self.condition_ok((instr >> 8) & 0xF) {
                let mut off = (instr & 0xFF) as i32;
                if off & 0x80 != 0 {
                    off -= 0x100;
                }
                let target = pc.wrapping_add(4).wrapping_add((off << 1) as u32);
                return (base + self.mgba_write_pc(bus, target, 2) as i64) as u32;
            }
            return base as u32;
        }
        if op == 0x17 || (op == 0x16 && instr & 0x400 != 0) {
            let n = (instr & 0xFF).count_ones() + if (instr >> 8) & 1 != 0 { 1 } else { 0 };
            let sp = self.regs[13];
            if op == 0x16 {
                let base_addr = sp.wrapping_sub(4 * n);
                return (base
                    + delta
                    + self.mgba_multiple_cost(bus, pc, false, base_addr & !3, n, false))
                .max(1) as u32;
            }
            let mut cost = base + delta + self.mgba_multiple_cost(bus, pc, false, sp & !3, n, true);
            if (instr >> 8) & 1 != 0 {
                cost += self.mgba_write_pc(bus, self.regs[15] & !1, 2) as i64;
            }
            return cost.max(1) as u32;
        }
        if op == 0x18 || op == 0x19 {
            let list = instr & 0xFF;
            let n = list.count_ones().max(1);
            let rb = self.regs[((instr >> 8) & 7) as usize] & !3;
            let load = (instr >> 11) & 1 == 1;
            let mut cost = base + delta + self.mgba_multiple_cost(bus, pc, false, rb, n, load);
            if load && list == 0 {
                cost += self.mgba_write_pc(bus, self.regs[15] & !1, 2) as i64;
            }
            return cost.max(1) as u32;
        }
        if op == 0x08 {
            let alu = (instr >> 6) & 0xF;
            if alu == 0xD {
                let rs = self.regs[(instr & 7) as usize];
                let wait = Self::mgba_mul_wait(rs, true, 0) as i32;
                let mut cost = base + self.mgba_stall(bus, pc, false, wait) as i64 + delta;
                if bus.prefetch_enabled() {
                    // HARDWARE: Thumb MUL 的 internal cycles 用 16-bit 觀測窗：
                    // extra = max(0, wait - activeSeqCycles16)（ARM 係 seq32）。
                    let seq16 = bus.access_cost(pc, 2, true) as i32;
                    cost += (wait - seq16).max(0) as i64;
                }
                return cost.max(1) as u32;
            }
            if matches!(alu, 0x2 | 0x3 | 0x4 | 0x7) {
                return (base + 1) as u32;
            }
            return base as u32;
        }
        if matches!(op, 0x9 | 0xB | 0xD | 0xF | 0x11 | 0x13) {
            let (addr, width) = if op == 0x9 {
                (((pc + 4) & !3) + ((instr & 0xFF) << 2), 4)
            } else if op == 0xB {
                let addr =
                    self.regs[((instr >> 3) & 7) as usize] + self.regs[((instr >> 6) & 7) as usize];
                let width = if (instr >> 10) & 1 != 0 {
                    if (instr >> 9) & 1 != 0 { 2 } else { 1 }
                } else if (instr >> 9) & 1 != 0 {
                    2
                } else {
                    4
                };
                (addr, width)
            } else if op == 0xD {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 4,
                    4,
                )
            } else if op == 0xF {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F),
                    1,
                )
            } else if op == 0x11 {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 2,
                    2,
                )
            } else {
                (self.regs[13] + ((instr & 0xFF) << 2), 4)
            };
            return (base + self.mgba_data(bus, pc, false, addr, width) as i64 + delta).max(1)
                as u32;
        }
        if matches!(op, 0xA | 0xC | 0xE | 0x10 | 0x12) {
            let (addr, width) = if op == 0xA {
                let addr =
                    self.regs[((instr >> 3) & 7) as usize] + self.regs[((instr >> 6) & 7) as usize];
                (addr, if (instr >> 9) & 1 != 0 { 2 } else { 4 })
            } else if op == 0xC {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 4,
                    4,
                )
            } else if op == 0xE {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F),
                    1,
                )
            } else if op == 0x10 {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 2,
                    2,
                )
            } else {
                (self.regs[13] + ((instr & 0xFF) << 2), 4)
            };
            return (base + self.mgba_store(bus, pc, false, addr, width) as i64 + delta).max(1)
                as u32;
        }
        base.max(1) as u32
    }

    fn thumb_cycles_calc(&mut self, bus: &mut Bus, pc: u32, instr: u32) -> u32 {
        let pc = pc & !1;
        let op = (instr >> 11) & 0x1F;
        if op >= 0x1C {
            if op == 0x1D {
                return 3 * self.fetch_cost(bus, pc & !3, 2, false) + bus.access_cost(pc, 2, false);
            }
            if op == 0x1E {
                let second = bus.read16(pc.wrapping_add(2)) as u32;
                let boff = ((instr & 0x7FF) << 12) | ((second & 0x7FF) << 1);
                let target = {
                    let signed = if boff & 0x0040_0000 != 0 {
                        (boff | !0x007F_FFFF) as i32
                    } else {
                        boff as i32
                    };
                    pc.wrapping_add(4).wrapping_add(signed as u32) & !1
                };
                return 2 * self.fetch_cost(bus, pc, 2, false)
                    + bus.access_cost(target, 2, false)
                    + self.refill_seq(bus, target, 2);
            }
            if op == 0x1F {
                let target = self.regs[14].wrapping_add((instr & 0x7FF) << 1);
                return self.fetch_cost(bus, pc, 2, false)
                    + bus.access_cost(target, 2, false)
                    + self.refill_seq(bus, target, 2);
            }
            let mut off = (instr & 0x7FF) as i32;
            if off & 0x400 != 0 {
                off -= 0x800;
            }
            let target = pc.wrapping_add(4).wrapping_add((off << 1) as u32);
            return self.fetch_cost(bus, pc, 2, false) + bus.access_cost(target, 2, false);
        }
        if op == 0x1B && (instr >> 8) & 0xF == 0xF {
            return 2 * self.fetch_cost(bus, pc, 2, false) + 1;
        }
        if instr & 0xFC00 == 0x4400 {
            let op2 = (instr >> 8) & 0x3;
            let rd = (((instr >> 7) & 1) << 3) | (instr & 0x7);
            if op2 == 3 || rd == 15 {
                let target = self.regs[((instr >> 3) & 0xF) as usize] & !1;
                let mut cost =
                    self.fetch_cost(bus, pc, 2, false) + bus.access_cost(target, 2, false);
                let page = target >> 24;
                if (0x08..=0x0D).contains(&page) {
                    cost += bus.access_cost(target.wrapping_add(2) & !1, 2, true);
                }
                return cost;
            }
            return self.fetch_cost(bus, pc, 2, false);
        }
        if op == 0x1A || op == 0x1B {
            if self.condition_ok((instr >> 8) & 0xF) {
                let mut off = (instr & 0xFF) as i32;
                if off & 0x80 != 0 {
                    off -= 0x100;
                }
                let target = pc.wrapping_add(4).wrapping_add((off << 1) as u32);
                return self.fetch_cost(bus, pc, 2, false)
                    + bus.access_cost(target, 2, false)
                    + self.refill_seq(bus, target, 2);
            }
            return self.fetch_cost(bus, pc, 2, false);
        }
        if op == 0x17 || (op == 0x16 && instr & 0x400 != 0) {
            let n = (instr & 0xFF).count_ones() + if (instr >> 8) & 1 != 0 { 1 } else { 0 };
            let sp = self.regs[13];
            if op == 0x16 {
                let base = sp.wrapping_sub(4 * n);
                if n == 0 {
                    return self.fetch_cost(bus, pc, 2, true) + 3;
                }
                return self.fetch_cost(bus, pc, 2, true)
                    + self.units_cost2(bus, pc, base, n, 4)
                    + bus.access_cost(base, 4, false);
            }
            if (instr >> 8) & 1 != 0 {
                return self.fetch_cost(bus, pc, 2, true)
                    + self.units_cost2(bus, pc, sp, n, 4)
                    + (n - 1)
                    + 2
                    + bus.access_cost(sp, 2, false);
            }
            if n == 0 {
                return self.fetch_cost(bus, pc, 2, true) + 13;
            }
            return self.fetch_cost(bus, pc, 2, true)
                + self.units_cost2(bus, pc, sp, n, 4)
                + (n - 1)
                + 1;
        }
        if op == 0x18 || op == 0x19 {
            let n = (instr & 0xFF).count_ones().max(1);
            let rb = self.regs[((instr >> 8) & 7) as usize] & !3;
            if (instr >> 11) & 1 == 0 {
                return self.fetch_cost(bus, pc, 2, true)
                    + self.units_cost2(bus, pc, rb, n, 4)
                    + bus.access_cost(rb, 4, false);
            }
            return self.fetch_cost(bus, pc, 2, true)
                + self.units_cost2(bus, pc, rb, n, 4)
                + (n - 1)
                + 1;
        }
        if op == 0x08 {
            let alu = (instr >> 6) & 0xF;
            if alu == 0xD {
                let rs = self.regs[((instr >> 3) & 7) as usize];
                return self.fetch_cost(bus, pc, 2, true) + Self::mul_m(rs, false);
            }
            if matches!(alu, 0x2 | 0x3 | 0x4 | 0x7) {
                return self.fetch_cost(bus, pc, 2, true) + 1;
            }
            return self.fetch_cost(bus, pc, 2, false);
        }
        if matches!(op, 0x9 | 0xB | 0xD | 0xF | 0x11 | 0x13) {
            let (addr, width) = if op == 0x9 {
                (((pc + 4) & !3) + ((instr & 0xFF) << 2), 4)
            } else if op == 0xB {
                let addr =
                    self.regs[((instr >> 3) & 7) as usize] + self.regs[((instr >> 6) & 7) as usize];
                let width = if (instr >> 10) & 1 != 0 {
                    if (instr >> 9) & 1 != 0 { 2 } else { 1 }
                } else if (instr >> 9) & 1 != 0 {
                    2
                } else {
                    4
                };
                (addr, width)
            } else if op == 0xD {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 4,
                    4,
                )
            } else if op == 0xF {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F),
                    1,
                )
            } else if op == 0x11 {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 2,
                    2,
                )
            } else {
                (self.regs[13] + ((instr & 0xFF) << 2), 4)
            };
            return self.fetch_cost(bus, pc, 2, true)
                + self.data_cost(bus, pc, addr, width)
                + 1
                + self.post_delta(bus, pc, 2);
        }
        if matches!(op, 0xA | 0xC | 0xE | 0x10 | 0x12) {
            let (addr, width) = if op == 0xA {
                let addr =
                    self.regs[((instr >> 3) & 7) as usize] + self.regs[((instr >> 6) & 7) as usize];
                (addr, if (instr >> 9) & 1 != 0 { 2 } else { 4 })
            } else if op == 0xC {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 4,
                    4,
                )
            } else if op == 0xE {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F),
                    1,
                )
            } else if op == 0x10 {
                (
                    self.regs[((instr >> 3) & 7) as usize] + ((instr >> 6) & 0x1F) * 2,
                    2,
                )
            } else {
                (self.regs[13] + ((instr & 0xFF) << 2), 4)
            };
            let mut cost = self.fetch_cost(bus, pc, 2, true)
                + self.data_cost(bus, pc, addr, width)
                + self.post_delta(bus, pc, 2);
            if width == 4 && Self::io_word_extra(addr) {
                cost += 1;
            }
            return cost;
        }
        self.fetch_cost(bus, pc, 2, false)
    }
}
