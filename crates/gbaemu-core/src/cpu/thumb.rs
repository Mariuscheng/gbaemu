//! THUMB（16-bit）指令解碼與執行。

use crate::bus::Bus;

use super::{CPSR_C, CPSR_T, CPSR_V, Cpu, CpuError};

impl Cpu {
    pub(super) fn step_thumb(&mut self, bus: &mut Bus, pc: u32) -> Result<u32, CpuError> {
        let instr = bus.read16(pc) as u32;
        self.regs[15] = pc.wrapping_add(4);
        self.cycles += 1;
        // HARDWARE: format 1: move shifted register（00000/00001/00010；00011 是 add/sub）
        if (instr >> 11) & 0x1F <= 2 {
            let op = (instr >> 11) & 0x3;
            let offset = (instr >> 6) & 0x1F;
            let rs = ((instr >> 3) & 0x7) as usize;
            let rd = (instr & 0x7) as usize;
            let (value, carry) = self.shift(self.regs[rs], op, offset, self.cpsr & CPSR_C != 0);
            self.regs[rd] = value;
            self.nz(value);
            self.set_flag(CPSR_C, carry);
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 11) == 0x3 {
            let rd = (instr & 0x7) as usize;
            let rs = ((instr >> 3) & 0x7) as usize;
            let rn = ((instr >> 6) & 0x7) as usize;
            let immediate = (instr >> 10) & 1 != 0;
            let sub = (instr >> 9) & 1 != 0;
            let a = self.regs[rs];
            let b = if immediate { rn as u32 } else { self.regs[rn] };
            let result = if sub {
                a.wrapping_sub(b)
            } else {
                a.wrapping_add(b)
            };
            self.regs[rd] = result;
            self.nz(result);
            self.set_flag(CPSR_C, if sub { a >= b } else { result < a });
            self.set_flag(
                CPSR_V,
                if sub {
                    ((a ^ b) & (a ^ result) & 0x8000_0000) != 0
                } else {
                    ((a ^ result) & (b ^ result) & 0x8000_0000) != 0
                },
            );
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 13) & 0x7 == 0x1 {
            let op = (instr >> 11) & 0x3;
            let rd = ((instr >> 8) & 0x7) as usize;
            let imm = instr & 0xFF;
            let a = self.regs[rd];
            let (result, write) = match op {
                0 => (imm, true),
                1 => (a.wrapping_sub(imm), false),
                2 => (a.wrapping_add(imm), true),
                _ => (a.wrapping_sub(imm), true),
            };
            if write {
                self.regs[rd] = result;
            }
            self.nz(result);
            if op != 0 {
                if op == 1 || op == 3 {
                    self.set_flag(CPSR_C, a >= imm);
                    self.set_flag(CPSR_V, ((a ^ imm) & (a ^ result) & 0x8000_0000) != 0);
                } else {
                    self.set_flag(CPSR_C, result < a);
                    self.set_flag(CPSR_V, ((a ^ result) & (imm ^ result) & 0x8000_0000) != 0);
                }
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 11) & 0x1F == 0x09 {
            let rd = ((instr >> 8) & 0x7) as usize;
            let addr = (pc.wrapping_add(4) & !3).wrapping_add((instr & 0xFF) << 2);
            self.regs[rd] = self.read_word(bus, addr);
            self.regs[15] = pc.wrapping_add(2);
            return Ok(3);
        }
        // HARDWARE: format 16: conditional branch（cond=0xF 是 SWI，交由 format 17）
        if (instr >> 12) & 0xF == 0xD && (instr >> 8) & 0xF != 0xF {
            let cond = (instr >> 8) & 0xF;
            if self.condition_ok(cond) {
                let mut off = (instr & 0xFF) as i32;
                if off & 0x80 != 0 {
                    off -= 0x100;
                }
                self.regs[15] = pc.wrapping_add(4).wrapping_add((off as u32) << 1) & !1;
                self.cycles += 1;
                return Ok(2);
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        // HARDWARE: format 18: unconditional branch
        if (instr >> 11) & 0x1F == 0x1C {
            let mut off = (instr & 0x7FF) as i32;
            if off & 0x400 != 0 {
                off -= 0x800;
            }
            self.regs[15] = pc.wrapping_add(4).wrapping_add((off as u32) << 1) & !1;
            self.cycles += 1;
            return Ok(2);
        }
        if (instr >> 10) & 0x3F == 0x10 {
            let op = (instr >> 6) & 0xF;
            let rs = ((instr >> 3) & 0x7) as usize;
            let rd = (instr & 0x7) as usize;
            let a = self.regs[rd];
            let b = self.regs[rs];
            let carry = self.cpsr & CPSR_C != 0;
            // HARDWARE: Thumb 移位：raw=0 完全不動 C；ROR 的 32 倍數則 C=bit31。
            if (2..=4).contains(&op) || op == 0x7 {
                let raw = b & 0xFF;
                let (result, carry_out) = if raw == 0 {
                    (a, None)
                } else if op == 0x7 {
                    let amount = raw & 0x1F;
                    if amount == 0 {
                        (a, Some((a >> 31) & 1 != 0))
                    } else {
                        (a.rotate_right(amount), Some((a >> (amount - 1)) & 1 != 0))
                    }
                } else {
                    let (value, c) = self.shift(a, op - 2, raw, carry);
                    (value, Some(c))
                };
                self.regs[rd] = result;
                self.nz(result);
                if let Some(c) = carry_out {
                    self.set_flag(CPSR_C, c);
                }
                self.regs[15] = pc.wrapping_add(2);
                return Ok(1);
            }
            let (result, write, logical) = match op {
                0x0 => (a & b, true, true),
                0x1 => (a ^ b, true, true),
                0x2 => {
                    let (v, c) = self.shift(a, 0, b & 0xFF, carry);
                    self.set_flag(CPSR_C, c);
                    (v, true, false)
                }
                0x3 => {
                    let (v, c) = self.shift(a, 1, b & 0xFF, carry);
                    self.set_flag(CPSR_C, c);
                    (v, true, false)
                }
                0x4 => {
                    let (v, c) = self.shift(a, 2, b & 0xFF, carry);
                    self.set_flag(CPSR_C, c);
                    (v, true, false)
                }
                0x5 => (
                    a.wrapping_add(b).wrapping_add(u32::from(carry)),
                    true,
                    false,
                ),
                0x6 => (
                    a.wrapping_sub(b).wrapping_sub(u32::from(!carry)),
                    true,
                    false,
                ),
                0x7 => {
                    let (v, c) = self.shift(a, 3, b & 0xFF, carry);
                    self.set_flag(CPSR_C, c);
                    (v, true, false)
                }
                0x8 => (a & b, false, true),
                0x9 => (0u32.wrapping_sub(b), true, false),
                0xA => (a.wrapping_sub(b), false, false),
                0xB => (a.wrapping_add(b), false, false),
                0xC => (a | b, true, true),
                0xD => (a.wrapping_mul(b), true, false),
                0xE => (a & !b, true, true),
                _ => (!b, true, true),
            };
            if op != 0x2 && op != 0x3 && op != 0x4 && op != 0x7 {
                self.nz(result);
            }
            if logical && op != 0x2 && op != 0x3 && op != 0x4 && op != 0x7 {
                self.set_flag(CPSR_C, carry);
            }
            if op == 0x5 || op == 0x6 || op == 0x9 || op == 0xA || op == 0xB {
                // suite: NEG (0x9) 係 `0 - b`：C = no borrow = (b == 0)。
                // 之前用 `result < a`（a 係 rd 舊值）令 suite 的
                // `rsbs; adcs` 0/1 比較永遠得 0（列表全紅）。
                let carry_out = match op {
                    0x6 | 0xA => a >= b,
                    0x9 => b == 0,
                    _ => result < a,
                };
                self.set_flag(CPSR_C, carry_out);
                let overflow = match op {
                    0x5 | 0xB => ((a ^ result) & (b ^ result) & 0x8000_0000) != 0,
                    0x6 | 0xA => ((a ^ b) & (a ^ result) & 0x8000_0000) != 0,
                    _ => b == 0x8000_0000,
                };
                self.set_flag(CPSR_V, overflow);
            }
            if write {
                self.regs[rd] = result;
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 10) & 0x3F == 0x11 {
            let op = (instr >> 8) & 0x3;
            let h1 = (instr >> 7) & 1;
            let h2 = (instr >> 6) & 1;
            let rs = (((instr >> 3) & 0x7) | (h2 << 3)) as usize;
            let rd = ((instr & 0x7) | (h1 << 3)) as usize;
            if op == 3 {
                let target = self.regs[rs];
                if target & 1 != 0 {
                    self.cpsr |= CPSR_T;
                    self.regs[15] = target & !1;
                } else {
                    self.cpsr &= !CPSR_T;
                    self.regs[15] = target & !3;
                }
                self.cycles += 2;
                return Ok(2);
            }
            let a = self.regs[rd];
            let b = self.regs[rs];
            match op {
                0 => self.regs[rd] = a.wrapping_add(b),
                1 => {
                    let r = a.wrapping_sub(b);
                    self.nz(r);
                    self.set_flag(CPSR_C, a >= b);
                }
                _ => {
                    self.regs[rd] = b;
                    if rd == 15 {
                        self.regs[15] &= !1;
                    }
                }
            }
            self.regs[15] = if rd == 15 {
                self.regs[15]
            } else {
                pc.wrapping_add(2)
            };
            return Ok(1);
        }
        // HARDWARE: format 7: load/store register offset（bits 11-9 是 op3，不是 L/B 位）
        if (instr >> 12) & 0xF == 0x5 {
            let rd = (instr & 0x7) as usize;
            let rb = ((instr >> 3) & 0x7) as usize;
            let ro = ((instr >> 6) & 0x7) as usize;
            let addr = self.regs[rb].wrapping_add(self.regs[ro]);
            match (instr >> 9) & 0x7 {
                0 => bus.write32(addr, self.regs[rd]),
                1 => self.write_half(bus, addr, self.regs[rd] as u16),
                2 => bus.write8(addr, self.regs[rd] as u8),
                3 => {
                    let v = self.read_byte(bus, addr);
                    self.regs[rd] = if v & 0x80 != 0 { v | 0xFFFF_FF00 } else { v };
                }
                4 => self.regs[rd] = self.read_word(bus, addr),
                5 => self.regs[rd] = self.read_half(bus, addr),
                6 => self.regs[rd] = self.read_byte(bus, addr),
                _ => {
                    let v = if addr & 1 != 0 {
                        let byte = self.read_byte(bus, addr);
                        if byte & 0x80 != 0 {
                            byte | 0xFFFF_FF00
                        } else {
                            byte
                        }
                    } else {
                        let half = self.read_half(bus, addr);
                        if half & 0x8000 != 0 {
                            half | 0xFFFF_0000
                        } else {
                            half
                        }
                    };
                    self.regs[rd] = v;
                }
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(3);
        }
        if (instr >> 13) & 0x7 == 0x3 {
            let rd = (instr & 0x7) as usize;
            let rb = ((instr >> 3) & 0x7) as usize;
            let off = (instr >> 6) & 0x1F;
            let byte = instr & (1 << 12) != 0;
            let addr = self.regs[rb].wrapping_add(if byte { off } else { off << 2 });
            if instr & (1 << 11) != 0 {
                self.regs[rd] = if byte {
                    self.read_byte(bus, addr)
                } else {
                    self.read_word(bus, addr)
                };
            } else if byte {
                bus.write8(addr, self.regs[rd] as u8);
            } else {
                bus.write32(addr, self.regs[rd]);
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(if instr & (1 << 11) != 0 { 3 } else { 2 });
        }
        if (instr >> 12) & 0xF == 0x8 {
            let rd = (instr & 0x7) as usize;
            let rb = ((instr >> 3) & 0x7) as usize;
            let addr = self.regs[rb].wrapping_add(((instr >> 6) & 0x1F) << 1);
            if instr & (1 << 11) != 0 {
                self.regs[rd] = self.read_half(bus, addr);
            } else {
                self.write_half(bus, addr, self.regs[rd] as u16);
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(if instr & (1 << 11) != 0 { 3 } else { 2 });
        }
        if (instr >> 12) & 0xF == 0x9 {
            let rd = ((instr >> 8) & 0x7) as usize;
            let addr = self.regs[13].wrapping_add((instr & 0xFF) << 2);
            if instr & (1 << 11) != 0 {
                self.regs[rd] = self.read_word(bus, addr);
            } else {
                bus.write32(addr, self.regs[rd]);
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(if instr & (1 << 11) != 0 { 3 } else { 2 });
        }
        if (instr >> 12) & 0xF == 0xA {
            let rd = ((instr >> 8) & 0x7) as usize;
            let base = if instr & (1 << 11) != 0 {
                self.regs[13]
            } else {
                pc.wrapping_add(4) & !3
            };
            self.regs[rd] = base.wrapping_add((instr & 0xFF) << 2);
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 8) & 0xFF == 0xB0 {
            let imm = (instr & 0x7F) << 2;
            if instr & (1 << 7) != 0 {
                self.regs[13] = self.regs[13].wrapping_sub(imm);
            } else {
                self.regs[13] = self.regs[13].wrapping_add(imm);
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(1);
        }
        if (instr >> 12) & 0xF == 0xB && instr & (1 << 10) != 0 {
            let load = instr & (1 << 11) != 0;
            let mut mask = instr & 0xFF;
            if instr & (1 << 8) != 0 {
                mask |= if load { 1 << 15 } else { 1 << 14 };
            }
            let n = mask.count_ones();
            if load {
                let mut addr = self.regs[13];
                for reg in 0..16 {
                    if mask & (1 << reg) == 0 {
                        continue;
                    }
                    let value = self.read_word(bus, addr);
                    if reg == 15 {
                        self.regs[15] = value & !1;
                    } else {
                        self.regs[reg] = value;
                    }
                    addr = addr.wrapping_add(4);
                }
                self.regs[13] = self.regs[13].wrapping_add(4 * n);
            } else {
                let mut addr = self.regs[13].wrapping_sub(4 * n);
                self.regs[13] = addr;
                for (reg, &value) in self.regs.iter().enumerate() {
                    if mask & (1 << reg) == 0 {
                        continue;
                    }
                    bus.write32(addr, value);
                    addr = addr.wrapping_add(4);
                }
            }
            if !(load && mask & 0x8000 != 0) {
                self.regs[15] = pc.wrapping_add(2);
            }
            return Ok(if load { 5 + n } else { 2 + n });
        }
        if (instr >> 12) & 0xF == 0xC {
            let rb = ((instr >> 8) & 0x7) as usize;
            let load = instr & (1 << 11) != 0;
            let list = instr & 0xFF;
            let mut addr = self.regs[rb];
            for reg in 0..8 {
                if list & (1 << reg) == 0 {
                    continue;
                }
                if load {
                    self.regs[reg] = self.read_word(bus, addr);
                } else {
                    bus.write32(addr, self.regs[reg]);
                }
                addr = addr.wrapping_add(4);
            }
            if !load || list & (1 << rb) == 0 {
                self.regs[rb] = addr;
            }
            self.regs[15] = pc.wrapping_add(2);
            return Ok(if load {
                3 + list.count_ones()
            } else {
                2 + list.count_ones()
            });
        }
        if (instr >> 12) & 0xF == 0xD && (instr >> 8) & 0xF == 0xF {
            self.regs[15] = pc.wrapping_add(2);
            self.hle_swi(bus, (instr & 0xFF) as u8)?;
            self.cycles += 2;
            return Ok(2);
        }
        // HARDWARE: format 19: BL（一個 instruction，讀取第二個 halfword）
        if (instr >> 11) & 0x1F == 0x1E {
            let second = bus.read16(pc.wrapping_add(2)) as u32;
            let off = ((instr & 0x7FF) << 12) | ((second & 0x7FF) << 1);
            let signed = if off & 0x0040_0000 != 0 {
                (off | !0x007F_FFFF) as i32
            } else {
                off as i32
            };
            self.regs[14] = pc.wrapping_add(4) | 1;
            self.regs[15] = pc.wrapping_add(4).wrapping_add(signed as u32) & !1;
            return Ok(3);
        }
        Err(CpuError::Unsupported {
            pc,
            opcode: instr,
            thumb: true,
        })
    }
}
