//! ARM（32-bit）指令解碼與執行。

use crate::bus::Bus;

use super::{CPSR_C, CPSR_MODE_MASK, CPSR_N, CPSR_T, CPSR_V, CPSR_Z, Cpu, CpuError};

impl Cpu {
    pub(super) fn step_arm(&mut self, bus: &mut Bus, pc: u32) -> Result<u32, CpuError> {
        let instr = bus.fetch32(pc);
        self.regs[15] = pc.wrapping_add(8);
        let cond = instr >> 28;
        if cond == 0xF {
            return Err(CpuError::Unsupported {
                pc,
                opcode: instr,
                thumb: false,
            });
        }
        if !self.condition_ok(cond) {
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 1;
            return Ok(1);
        }

        if (instr >> 25) & 0x7 == 0x5 {
            let mut off = instr & 0x00FF_FFFF;
            if off & 0x0080_0000 != 0 {
                off |= 0xFF00_0000;
            }
            off <<= 2;
            if instr & (1 << 24) != 0 {
                self.regs[14] = pc.wrapping_add(4);
            }
            self.regs[15] = pc.wrapping_add(8).wrapping_add(off) & !3;
            return Ok(2);
        }

        if instr & 0x0FFF_FFF0 == 0x012F_FF10 {
            let target = self.regs[(instr & 0xF) as usize];
            if target & 1 != 0 {
                self.cpsr |= CPSR_T;
                self.regs[15] = target & !1;
            } else {
                self.cpsr &= !CPSR_T;
                self.regs[15] = target & !3;
            }
            self.cycles += 3;
            return Ok(3);
        }

        if instr & 0x0FC0_00F0 == 0x0000_0090 {
            let rd = ((instr >> 16) & 0xF) as usize;
            let rn = ((instr >> 12) & 0xF) as usize;
            let rs = ((instr >> 8) & 0xF) as usize;
            let rm = (instr & 0xF) as usize;
            let rm_value = self.regs[rm];
            let rs_value = self.regs[rs];
            let accumulate = instr & (1 << 21) != 0;
            let accum = if accumulate { self.regs[rn] } else { 0 };
            let mut result = rm_value.wrapping_mul(rs_value);
            if accumulate {
                result = result.wrapping_add(accum);
            }
            self.regs[rd] = result;
            if instr & (1 << 20) != 0 {
                // suite: ARM7TDMI：N/Z 由 32-bit 結果；C 由 Booth multiplier carry
                // （ARM 文件寫 UNPREDICTABLE，但硬件行為固定；suite 以此為準）。
                let carry = if Self::mul_m(rs_value, true) == 4 {
                    Self::multiply_carry_simple(rs_value)
                } else {
                    Self::multiply_carry_lo(rm_value, rs_value, accum)
                };
                self.nz(result);
                self.set_flag(CPSR_C, carry);
            }
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 2;
            return Ok(2);
        }

        // HARDWARE: MRS / MSR（必須在 data processing 之前：TST/CMP 的 S=0 編碼與此重疊）
        if instr & 0x0FFF_0FFF == 0x010F_0000 || instr & 0x0FFF_0FFF == 0x014F_0000 {
            let rd = ((instr >> 12) & 0xF) as usize;
            self.regs[rd] = if instr & (1 << 22) != 0 {
                self.spsr
            } else {
                self.cpsr
            };
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 1;
            return Ok(1);
        }
        if instr & 0x0FB0_F000 == 0x0120_F000 || instr & 0x0FB0_F000 == 0x0320_F000 {
            let value = if instr & (1 << 25) != 0 {
                let imm = instr & 0xFF;
                let rot = ((instr >> 8) & 0xF) * 2;
                if rot == 0 { imm } else { imm.rotate_right(rot) }
            } else {
                self.regs[(instr & 0xF) as usize]
            };
            let mask = (instr >> 16) & 0xF;
            let target_spsr = instr & (1 << 22) != 0;
            let mut new = if target_spsr { self.spsr } else { self.cpsr };
            if mask & 0x8 != 0 {
                new = (new & 0x00FF_FFFF) | (value & 0xFF00_0000);
            }
            if mask & 0x1 != 0 {
                if target_spsr {
                    // HARDWARE: SPSR 的 execution-state bits（包括 T）在 exception mode
                    // 係可寫嘅。LeafGreen 的 IRQ handler 會保存 SPSR_irq 再
                    // 開 nested IRQ，最後用 `MSR SPSR_fsxc, r0` 還原成 0x3F
                    // （SYS+Thumb）；若呢度夾硬保留舊 T（0x1F），BIOS 0x13C
                    // 的 `SUBS PC,LR,#4` 就會返去 ARM 狀態執行 Thumb code。
                    new = (new & 0xFFFF_FF00) | (value & 0xFF);
                } else {
                    // GBATEK: CPSR 的 T bit 只能由 BX 等切換，MSR 寫入時保留。
                    new = (new & 0xFFFF_FF00) | (value & 0xDF) | (new & CPSR_T);
                }
            }
            if target_spsr {
                self.spsr = new;
            } else {
                let old_mode = self.cpsr & CPSR_MODE_MASK;
                let new_mode = new & CPSR_MODE_MASK;
                if new_mode != old_mode {
                    self.switch_mode(new_mode);
                }
                self.cpsr = new;
            }
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 1;
            return Ok(1);
        }

        // HARDWARE: Data processing（bit4=1 僅在 bit7=0 時是 register shift；
        // bit7=1 屬於 halfword/signed transfer、MUL、SWP，交由後面的解碼）
        if (instr >> 26) & 0x3 == 0
            && (instr & (1 << 25) != 0 || instr & (1 << 4) == 0 || instr & (1 << 7) == 0)
        {
            let op = (instr >> 21) & 0xF;
            let s = instr & (1 << 20) != 0;
            let rn = ((instr >> 16) & 0xF) as usize;
            let rd = ((instr >> 12) & 0xF) as usize;
            let carry_in = self.cpsr & CPSR_C != 0;
            let (op2, shifter_carry) = if instr & (1 << 25) != 0 {
                let imm = instr & 0xFF;
                let rot = ((instr >> 8) & 0xF) * 2;
                if rot == 0 {
                    (imm, carry_in)
                } else {
                    let v = imm.rotate_right(rot);
                    (v, (v >> 31) & 1 != 0)
                }
            } else {
                self.operand2(instr, carry_in)
            };
            // mGBA: ARM7TDMI：data processing 讀 R15 一般係 instr+8；但如果
            // operand2 用咗 register-specified shift（bit25=0、bit4=1），
            // Rn=PC 都讀 instr+12（mGBA 同 suite「Shifter tests」都係咁）。
            let a = if rn == 15 {
                if instr & (1 << 25) == 0 && instr & (1 << 4) != 0 {
                    pc.wrapping_add(12)
                } else {
                    pc.wrapping_add(8)
                }
            } else {
                self.regs[rn]
            };
            let result: u32;
            let mut write = true;
            let mut logical = false;
            match op {
                0x0 => {
                    result = a & op2;
                    logical = true;
                }
                0x1 => {
                    result = a ^ op2;
                    logical = true;
                }
                0x2 => {
                    result = a.wrapping_sub(op2);
                }
                0x3 => {
                    result = op2.wrapping_sub(a);
                }
                0x4 => {
                    result = a.wrapping_add(op2);
                }
                0x5 => {
                    result = a.wrapping_add(op2).wrapping_add(u32::from(carry_in));
                }
                0x6 => {
                    result = a.wrapping_sub(op2).wrapping_sub(u32::from(!carry_in));
                }
                0x7 => {
                    result = op2.wrapping_sub(a).wrapping_sub(u32::from(!carry_in));
                }
                0x8 => {
                    result = a & op2;
                    write = false;
                    logical = true;
                }
                0x9 => {
                    result = a ^ op2;
                    write = false;
                    logical = true;
                }
                0xA => {
                    result = a.wrapping_sub(op2);
                    write = false;
                }
                0xB => {
                    result = a.wrapping_add(op2);
                    write = false;
                }
                0xC => {
                    result = a | op2;
                    logical = true;
                }
                0xD => {
                    result = op2;
                    logical = true;
                }
                0xE => {
                    result = a & !op2;
                    logical = true;
                }
                0xF => {
                    result = !op2;
                    logical = true;
                }
                _ => {
                    return Err(CpuError::Unsupported {
                        pc,
                        opcode: instr,
                        thumb: false,
                    });
                }
            }
            if s || (0x8..=0xB).contains(&op) {
                self.nz(result);
                if logical {
                    self.set_flag(CPSR_C, shifter_carry);
                } else if op == 0x2 || op == 0xA {
                    self.set_flag(CPSR_C, a >= op2);
                    self.set_flag(CPSR_V, ((a ^ op2) & (a ^ result) & 0x8000_0000) != 0);
                } else if op == 0x3 {
                    self.set_flag(CPSR_C, op2 >= a);
                    self.set_flag(CPSR_V, ((op2 ^ a) & (op2 ^ result) & 0x8000_0000) != 0);
                } else if op == 0x4 || op == 0xB {
                    self.set_flag(CPSR_C, result < a);
                    self.set_flag(CPSR_V, ((a ^ result) & (op2 ^ result) & 0x8000_0000) != 0);
                } else if op == 0x5 {
                    let wide = a as u64 + op2 as u64 + u64::from(carry_in);
                    self.set_flag(CPSR_C, wide > 0xFFFF_FFFF);
                    self.set_flag(CPSR_V, ((a ^ result) & (op2 ^ result) & 0x8000_0000) != 0);
                } else if op == 0x6 {
                    let borrow = u32::from(!carry_in);
                    self.set_flag(CPSR_C, (a as u64) >= (op2 as u64 + borrow as u64));
                    self.set_flag(CPSR_V, ((a ^ op2) & (a ^ result) & 0x8000_0000) != 0);
                } else if op == 0x7 {
                    let borrow = u32::from(!carry_in);
                    self.set_flag(CPSR_C, (op2 as u64) >= (a as u64 + borrow as u64));
                    self.set_flag(CPSR_V, ((op2 ^ a) & (op2 ^ result) & 0x8000_0000) != 0);
                }
            }
            if write {
                if rd == 15 {
                    if s {
                        self.exception_return(result);
                    } else {
                        self.regs[15] = result & !3;
                    }
                } else {
                    self.regs[rd] = result;
                    self.regs[15] = pc.wrapping_add(4);
                }
            } else {
                self.regs[15] = pc.wrapping_add(4);
            }
            self.cycles += 1;
            return Ok(1);
        }

        // HARDWARE: LDR / STR（bit25=0 immediate offset；bit4 只是 imm12 的一部分）
        if (instr >> 26) & 0x3 == 1 {
            let rd = ((instr >> 12) & 0xF) as usize;
            let rn = ((instr >> 16) & 0xF) as usize;
            let load = instr & (1 << 20) != 0;
            let byte = instr & (1 << 22) != 0;
            let add = instr & (1 << 23) != 0;
            let pre = instr & (1 << 24) != 0;
            let writeback = !pre || instr & (1 << 21) != 0;
            let offset = self.arm_transfer_offset(instr);
            let base = if rn == 15 {
                pc.wrapping_add(8)
            } else {
                self.regs[rn]
            };
            let addr = if add {
                base.wrapping_add(offset)
            } else {
                base.wrapping_sub(offset)
            };
            let effective = if pre { addr } else { base };
            if load {
                let value = if byte {
                    self.read_byte(bus, effective)
                } else {
                    self.read_word(bus, effective)
                };
                if rd == 15 {
                    self.regs[15] = value & !3;
                } else {
                    self.regs[rd] = value;
                    self.regs[15] = pc.wrapping_add(4);
                }
            } else {
                let value = if rd == 15 {
                    self.regs[15].wrapping_add(4)
                } else {
                    self.regs[rd]
                };
                if byte {
                    bus.write8(effective, value as u8);
                } else {
                    bus.write32(effective, value);
                }
                self.regs[15] = pc.wrapping_add(4);
            }
            if writeback && rn != 15 && !(load && rd == rn) {
                self.regs[rn] = addr;
            }
            let cost = if load { 3 } else { 2 };
            return Ok(cost);
        }

        if instr & 0x0E00_0090 == 0x0000_0090 && matches!((instr >> 4) & 0xF, 0xB | 0xD | 0xF) {
            let rd = ((instr >> 12) & 0xF) as usize;
            let rn = ((instr >> 16) & 0xF) as usize;
            let load = instr & (1 << 20) != 0;
            let add = instr & (1 << 23) != 0;
            let pre = instr & (1 << 24) != 0;
            let writeback = !pre || instr & (1 << 21) != 0;
            let imm = instr & (1 << 22) != 0;
            let offset = if imm {
                ((instr >> 4) & 0xF0) | (instr & 0xF)
            } else {
                self.regs[(instr & 0xF) as usize]
            };
            let base = if rn == 15 {
                pc.wrapping_add(8)
            } else {
                self.regs[rn]
            };
            let addr = if add {
                base.wrapping_add(offset)
            } else {
                base.wrapping_sub(offset)
            };
            let effective = if pre { addr } else { base };
            let h = (instr >> 5) & 0x3;
            if load {
                let value = match h {
                    0b01 => self.read_half(bus, effective),
                    0b10 => {
                        let v = self.read_byte(bus, effective);
                        if v & 0x80 != 0 { v | 0xFFFF_FF00 } else { v }
                    }
                    _ => {
                        if effective & 1 != 0 {
                            let v = self.read_byte(bus, effective);
                            if v & 0x80 != 0 { v | 0xFFFF_FF00 } else { v }
                        } else {
                            let v = self.read_half(bus, effective);
                            if v & 0x8000 != 0 { v | 0xFFFF_0000 } else { v }
                        }
                    }
                };
                if rd == 15 {
                    self.regs[15] = value & !3;
                } else {
                    self.regs[rd] = value;
                    self.regs[15] = pc.wrapping_add(4);
                }
            } else {
                let value = if rd == 15 {
                    self.regs[15].wrapping_add(4)
                } else {
                    self.regs[rd]
                };
                self.write_half(bus, effective, value as u16);
                self.regs[15] = pc.wrapping_add(4);
            }
            if writeback && rn != 15 && !(load && rd == rn) {
                self.regs[rn] = addr;
            }
            self.cycles += 3;
            return Ok(3);
        }

        // HARDWARE: SWP / SWPB（mask 唔包含 bit 22；下面用 bit 22 區分 byte／word）
        if instr & 0x0FB0_0FF0 == 0x0100_0090 {
            let rn = ((instr >> 16) & 0xF) as usize;
            let rd = ((instr >> 12) & 0xF) as usize;
            let rm = (instr & 0xF) as usize;
            let addr = self.regs[rn];
            if instr & (1 << 22) != 0 {
                let old = self.read_byte(bus, addr);
                bus.write8(addr, self.regs[rm] as u8);
                self.regs[rd] = old;
            } else {
                let old = self.read_word(bus, addr);
                bus.write32(addr, self.regs[rm]);
                self.regs[rd] = old;
            }
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 3;
            return Ok(3);
        }

        if (instr >> 25) & 0x7 == 0x4 {
            let rn = ((instr >> 16) & 0xF) as usize;
            let load = instr & (1 << 20) != 0;
            let add = instr & (1 << 23) != 0;
            let pre = instr & (1 << 24) != 0;
            let writeback = instr & (1 << 21) != 0;
            let s_bit = instr & (1 << 22) != 0;
            let mask = instr & 0xFFFF;
            let n = mask.count_ones();
            let base = if rn == 15 {
                pc.wrapping_add(8)
            } else {
                self.regs[rn]
            };
            let user_bank = s_bit && !(load && mask & 0x8000 != 0);

            // Python: 空清單（ARMv4 未定義；Python reference 有明確模型）
            if mask == 0 {
                if load {
                    self.regs[15] = bus.read32(base) & !3;
                } else {
                    let addr = if pre {
                        if add {
                            base.wrapping_add(4)
                        } else {
                            base.wrapping_sub(0x40)
                        }
                    } else if add {
                        base
                    } else {
                        base.wrapping_sub(0x3C)
                    };
                    bus.write32(addr, pc.wrapping_add(12));
                }
                if writeback && rn != 15 {
                    self.regs[rn] = if add {
                        base.wrapping_add(0x40)
                    } else {
                        base.wrapping_sub(0x40)
                    };
                }
                if !load {
                    self.regs[15] = pc.wrapping_add(4);
                }
                return Ok(if load { 3 } else { 2 });
            }

            let start = if !pre && add {
                base
            } else if pre && add {
                base.wrapping_add(4)
            } else if pre && !add {
                base.wrapping_sub(4 * n)
            } else {
                base.wrapping_sub(4 * n).wrapping_add(4)
            };
            let new_base = if add {
                base.wrapping_add(4 * n)
            } else {
                base.wrapping_sub(4 * n)
            };
            let first_reg = mask.trailing_zeros() as usize;
            let mut addr = start;
            for reg in 0..16 {
                if mask & (1 << reg) == 0 {
                    continue;
                }
                if load {
                    let value = self.read_word(bus, addr);
                    if reg == 15 {
                        self.regs[15] = value & if self.cpsr & CPSR_T != 0 { !1 } else { !3 };
                    } else if user_bank && (8..=14).contains(&reg) {
                        self.user_set(reg, value);
                    } else {
                        self.regs[reg] = value;
                    }
                } else {
                    let value = if reg == rn {
                        if first_reg == rn { base } else { new_base }
                    } else if user_bank && (8..=14).contains(&reg) {
                        self.user_get(reg)
                    } else if reg == 15 {
                        self.regs[15].wrapping_add(4)
                    } else {
                        self.regs[reg]
                    };
                    bus.write32(addr, value);
                }
                addr = addr.wrapping_add(4);
            }
            if writeback && !(load && mask & (1 << rn) != 0) {
                self.regs[rn] = new_base;
            }
            if load && s_bit && mask & 0x8000 != 0 {
                // HARDWARE: LDM^：例外返回，CPSR ← SPSR。
                let new_cpsr = self.spsr;
                let new_mode = new_cpsr & CPSR_MODE_MASK;
                self.save_current_bank();
                self.switch_mode(new_mode);
                self.cpsr = new_cpsr;
            } else if !(load && mask & 0x8000 != 0) {
                self.regs[15] = pc.wrapping_add(4);
            }
            return Ok(if load { 3 + n } else { 2 + n });
        }

        if instr & 0x0F80_00F0 == 0x0080_0090 {
            let rdhi = ((instr >> 16) & 0xF) as usize;
            let rdlo = ((instr >> 12) & 0xF) as usize;
            let rs = ((instr >> 8) & 0xF) as usize;
            let rm = (instr & 0xF) as usize;
            let signed = instr & (1 << 22) != 0;
            let accumulate = instr & (1 << 21) != 0;
            let rm_value = self.regs[rm];
            let rs_value = self.regs[rs];
            let accum_lo = if accumulate { self.regs[rdlo] } else { 0 };
            let accum_hi = if accumulate { self.regs[rdhi] } else { 0 };
            let mut product: u64 = if signed {
                ((rm_value as i32 as i64) * (rs_value as i32 as i64)) as u64
            } else {
                (rm_value as u64) * (rs_value as u64)
            };
            if accumulate {
                product = product.wrapping_add(((accum_hi as u64) << 32) | accum_lo as u64);
            }
            self.regs[rdlo] = product as u32;
            self.regs[rdhi] = (product >> 32) as u32;
            if instr & (1 << 20) != 0 {
                // HARDWARE: N/Z 由完整 64-bit 結果；C 由 Booth multiplier（同 MUL 的算法）。
                let carry = if Self::mul_m(rs_value, signed) == 4 {
                    Self::multiply_carry_hi(rm_value, rs_value, accum_hi, signed)
                } else {
                    Self::multiply_carry_lo(rm_value, rs_value, accum_lo)
                };
                self.set_flag(CPSR_N, product & (1 << 63) != 0);
                self.set_flag(CPSR_Z, product == 0);
                self.set_flag(CPSR_C, carry);
            }
            self.regs[15] = pc.wrapping_add(4);
            self.cycles += 3;
            return Ok(3);
        }

        if (instr >> 24) & 0xF == 0xF {
            let number = ((instr >> 16) & 0xFF) as u8;
            self.regs[15] = pc.wrapping_add(4);
            self.hle_swi(bus, number)?;
            self.cycles += 3;
            return Ok(3);
        }

        Err(CpuError::Unsupported {
            pc,
            opcode: instr,
            thumb: false,
        })
    }
}
