//! BIOS SWI 0x00–0x2A 的 Rust HLE 實作與數學查表 helper。

use crate::bus::Bus;

use super::{Cpu, CpuError, MODE_SVC};

fn sintab(index: u32) -> i32 {
    let angle = (index & 0xFF) as f64 * 2.0 * std::f64::consts::PI / 256.0;
    (angle.sin() * 256.0).floor() as i32
}

fn q8(value: i32) -> i32 {
    let quotient = value.div_euclid(256);
    let remainder = value.rem_euclid(256);
    if remainder > 128 || (remainder == 128 && quotient % 2 != 0) {
        quotient + 1
    } else {
        quotient
    }
}

/// BIOS SWI 0x09：ArcTan 的 0x474 多項式（Q2.14）。
/// 回傳 (r0 結果, r1 中間值, r3 多項式值)；suite 會逐項檢查。
fn biostan_parts(value: u32) -> (u32, u32, u32) {
    let r0 = value as i32;
    let mut r1 = (r0.wrapping_mul(r0)) >> 14;
    r1 = r1.wrapping_neg();
    let mut r3 = 0xA9i32;
    for add in [0x390i32, 0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        r3 = ((r3.wrapping_mul(r1)) >> 14).wrapping_add(add);
    }
    let result = ((r3.wrapping_mul(r0)) >> 16) as u32;
    (result, r1 as u32, r3 as u32)
}

/// BIOS 除法的向零截斷；避免 INT_MIN / -1 的 i32 overflow。
fn trunc_div(numerator: i32, denominator: i32) -> i32 {
    (numerator as i64 / denominator as i64) as i32
}

/// BIOS SWI 0x0A：ArcTan2 的象限演算法；回傳 (r0, r1)。
fn biosatan2_parts(x: u32, y: u32) -> (u32, u32) {
    let x = x as i32;
    let y = y as i32;
    if y == 0 {
        return (if x < 0 { 0x8000 } else { 0 }, 0);
    }
    if x == 0 {
        return (if y < 0 { 0xC000 } else { 0x4000 }, y as u32);
    }
    let r2 = (x as u32).wrapping_shl(14);
    let r3 = (y as u32).wrapping_shl(14);
    if y > 0 {
        if x > 0 {
            if x < y {
                let (atan, r1, _) = biostan_parts(trunc_div(r2 as i32, y) as u32);
                return ((0x4000u32).wrapping_sub(atan), r1);
            }
            let (atan, r1, _) = biostan_parts(trunc_div(r3 as i32, x) as u32);
            return (atan, r1);
        }
        if x.wrapping_neg() < y {
            let (atan, r1, _) = biostan_parts(trunc_div(r2 as i32, y) as u32);
            return ((0x4000u32).wrapping_sub(atan), r1);
        }
        let (atan, r1, _) = biostan_parts(trunc_div(r3 as i32, x) as u32);
        return ((0x8000u32).wrapping_add(atan), r1);
    }
    if x > 0 {
        if x < y.wrapping_neg() {
            let (atan, r1, _) = biostan_parts(trunc_div(r2 as i32, y) as u32);
            return ((0xC000u32).wrapping_sub(atan), r1);
        }
        let (atan, r1, _) = biostan_parts(trunc_div(r3 as i32, x) as u32);
        return ((0x10000u32).wrapping_add(atan), r1);
    }
    if x.wrapping_neg() > y.wrapping_neg() {
        let (atan, r1, _) = biostan_parts(trunc_div(r3 as i32, x) as u32);
        return ((0x8000u32).wrapping_add(atan), r1);
    }
    let (atan, r1, _) = biostan_parts(trunc_div(r2 as i32, y) as u32);
    ((0xC000u32).wrapping_sub(atan), r1)
}

impl Cpu {
    pub(super) fn hle_swi(&mut self, bus: &mut Bus, number: u8) -> Result<(), CpuError> {
        // Python: `Arm7Tdmi.swi()` 會真正 enter SVC exception、dispatch HLE、
        // 再由 SPSR/LR 返回；banked SVC LR/SPSR 因此會留低最後一次 SWI 的值。
        // Rust 之前直接 dispatch，snapshot 的 bank2 LR／SPSR 永遠係 0。
        // `step_arm`／`step_thumb` 已經將 `regs[15]` 前進到下一條指令
        // （ARM +4、Thumb +2），所以例外 LR 直接用 `regs[15]`；Python
        // `swi()` 係喺 PC 未前進時用 `r[15] + lr_offset`，兩者結果一樣。
        let return_addr = self.regs[15];
        self.enter_exception(MODE_SVC, 0x0000_0008, return_addr);
        let result = self.hle_swi_dispatch(bus, number);
        let target = self.regs[14];
        self.exception_return(target);
        result
    }

    fn hle_swi_dispatch(&mut self, bus: &mut Bus, number: u8) -> Result<(), CpuError> {
        match number {
            0x01 => {
                let flags = self.regs[0];
                if flags & 0x01 != 0 {
                    bus.ewram.fill(0);
                }
                if flags & 0x02 != 0 {
                    bus.iwram[..0x7E00].fill(0);
                }
                if flags & 0x04 != 0 {
                    bus.palette.fill(0);
                }
                if flags & 0x08 != 0 {
                    bus.vram.fill(0);
                }
                if flags & 0x10 != 0 {
                    bus.oam.fill(0);
                }
                if flags & 0x20 != 0 {
                    for offset in 0x120..0x134 {
                        bus.write8(0x0400_0000 + offset, 0);
                    }
                }
                if flags & 0x40 != 0 {
                    for offset in 0x060..0x0A9 {
                        bus.write8(0x0400_0000 + offset, 0);
                    }
                }
                if flags & 0x80 != 0 {
                    for offset in (0x000u32..0x060)
                        .chain(0x0A9u32..0x120)
                        .chain(0x200u32..0x20A)
                    {
                        bus.write8(0x0400_0000 + offset, 0);
                    }
                    // mGBA: BIOS RegisterRamReset 的 IO 復位值：BG2/BG3 affine matrix
                    // = identity（唔係 0）。mGBA `GBASwi16` case 0x01 同款。
                    for offset in [0x20u32, 0x26, 0x30, 0x36] {
                        bus.write16(0x0400_0000 + offset, 0x0100);
                    }
                    bus.timer_counter = [0; 4];
                    bus.timer_reload = [0; 4];
                    bus.timer_control = [0; 4];
                    bus.timer_prescaler = [1; 4];
                    bus.timer_cascade = [false; 4];
                    bus.timer_irq = [false; 4];
                    bus.timer_pending = [0; 4];
                    bus.timer_running = [false; 4];
                    bus.dma_sad = [0; 4];
                    bus.dma_dad = [0; 4];
                    bus.dma_cnt_l = [0; 4];
                    bus.dma_cnt_h = [0; 4];
                    bus.dma_source = [0; 4];
                    bus.dma_dest = [0; 4];
                    bus.dma_count = [0; 4];
                    bus.dma_active = [false; 4];
                    bus.dma_pending.clear();
                }
                bus.write16(0x0400_0000, 0x0080);
                Ok(())
            }
            0x06 | 0x07 => {
                let (numerator, denominator) = if number == 0x06 {
                    (self.regs[0] as i32, self.regs[1] as i32)
                } else {
                    (self.regs[1] as i32, self.regs[0] as i32)
                };
                let (quotient, remainder) = if denominator == 0 {
                    (if numerator < 0 { -1i32 } else { 1i32 }, numerator)
                } else {
                    // HARDWARE: INT_MIN / -1 在 i32 會 overflow；用 i64 截斷後取低 32 bits。
                    (
                        (numerator as i64 / denominator as i64) as i32,
                        (numerator as i64 % denominator as i64) as i32,
                    )
                };
                self.regs[0] = quotient as u32;
                self.regs[1] = remainder as u32;
                self.regs[3] = quotient.unsigned_abs();
                Ok(())
            }
            0x08 => {
                self.regs[0] = self.regs[0].isqrt() & 0xFFFF;
                Ok(())
            }
            0x09 => {
                let (r0, r1, r3) = biostan_parts(self.regs[0]);
                self.regs[0] = r0;
                self.regs[1] = r1;
                self.regs[3] = r3;
                Ok(())
            }
            0x0A => {
                let (r0, r1) = biosatan2_parts(self.regs[0], self.regs[1]);
                self.regs[0] = r0;
                self.regs[1] = r1;
                self.regs[3] = 0x170;
                Ok(())
            }
            0x02 | 0x03 | 0x27 => {
                self.halted = true;
                self.wait_irq = 0;
                Ok(())
            }
            0x04 | 0x05 => {
                // GBATEK: BIOS IntrWait／VBlankIntrWait：IME=1、可選清除
                // [03007FF8] 的 check flag、清走目標 flag 的 sticky 記錄，
                // 然後 HALT。Python `hle.swi_impl._intr_wait()` 同款。
                let flags = if number == 0x05 {
                    self.regs[0] = 1;
                    self.regs[1] = 1;
                    1u16
                } else {
                    (self.regs[1] & 0x3FFF) as u16
                };
                bus.ime = true;
                let already = bus.if_ & flags != 0;
                if self.regs[0] == 0 && already {
                    return Ok(());
                }
                if self.regs[0] == 1 {
                    let ram = bus.read16(0x0300_7FF8);
                    bus.write16(0x0300_7FF8, ram & !flags);
                }
                bus.irq_seen &= !flags;
                self.halted = true;
                self.wait_irq = flags;
                Ok(())
            }
            0x0D => {
                self.regs[0] = 0xBAAE_187F;
                Ok(())
            }
            0x1F => {
                const MIDI_WORD: [u32; 12] = [
                    0x8000_0000,
                    0x879C_7C97,
                    0x8FAC_D61E,
                    0x9837_F052,
                    0xA145_17CC,
                    0xAADC_0848,
                    0xB504_F334,
                    0xBFC8_86BB,
                    0xCB2F_F52A,
                    0xD744_FCCB,
                    0xE411_F03A,
                    0xF1A1_BF39,
                ];
                let mut key = self.regs[1] & 0xFF;
                let fraction = self.regs[2] & 0xFF;
                let mut value_fraction = fraction << 24;
                if key > 0xB2 {
                    value_fraction = 0xFF00_0000;
                    key = 0xB2;
                }
                let midi_val = |midi_key: u32| -> u32 {
                    let packed = ((14 - midi_key / 12) << 4) | (midi_key % 12);
                    MIDI_WORD[(packed & 0xF) as usize] >> (packed >> 4)
                };
                let low = midi_val(key);
                let high = midi_val(key + 1);
                let delta =
                    (((high.wrapping_sub(low)) as u64 * value_fraction as u64) >> 32) as u32;
                self.regs[0] = low.wrapping_add(delta);
                Ok(())
            }
            0x0E => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let count = self.regs[2];
                for index in 0..count {
                    let src = source.wrapping_add(index * 20);
                    let x0 = bus.read32(src);
                    let y0 = bus.read32(src.wrapping_add(4));
                    let dx = bus.read16(src.wrapping_add(8)) as i16 as i32;
                    let dy = bus.read16(src.wrapping_add(10)) as i16 as i32;
                    let sx = bus.read16(src.wrapping_add(12)) as i16 as i32;
                    let sy = bus.read16(src.wrapping_add(14)) as i16 as i32;
                    let angle = (bus.read16(src.wrapping_add(16)) >> 8) as u32;
                    let sin = sintab(angle);
                    let cos = sintab(angle.wrapping_add(64));
                    let pa = q8(cos * sx);
                    let pb = q8(-sin * sx);
                    let pc = q8(sin * sy);
                    let pd = q8(cos * sy);
                    let dst = dest.wrapping_add(index * 16);
                    bus.write16(dst, pa as u16);
                    bus.write16(dst.wrapping_add(2), pb as u16);
                    bus.write16(dst.wrapping_add(4), pc as u16);
                    bus.write16(dst.wrapping_add(6), pd as u16);
                    bus.write32(
                        dst.wrapping_add(8),
                        x0.wrapping_sub((pa as u32).wrapping_mul(dx as u32))
                            .wrapping_sub((pb as u32).wrapping_mul(dy as u32)),
                    );
                    bus.write32(
                        dst.wrapping_add(12),
                        y0.wrapping_sub((pc as u32).wrapping_mul(dx as u32))
                            .wrapping_sub((pd as u32).wrapping_mul(dy as u32)),
                    );
                }
                Ok(())
            }
            0x0F => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let count = self.regs[2];
                let offset = self.regs[3];
                for index in 0..count {
                    let src = source.wrapping_add(index * 6);
                    let sx = bus.read16(src) as i16 as i32;
                    let sy = bus.read16(src.wrapping_add(2)) as i16 as i32;
                    let angle = (bus.read16(src.wrapping_add(4)) >> 8) as u32;
                    let sin = sintab(angle);
                    let cos = sintab(angle.wrapping_add(64));
                    let dst = dest.wrapping_add(index * offset * 4);
                    bus.write16(dst, q8(cos * sx) as u16);
                    bus.write16(dst.wrapping_add(offset), q8(-sin * sx) as u16);
                    bus.write16(dst.wrapping_add(offset * 2), q8(sin * sy) as u16);
                    bus.write16(dst.wrapping_add(offset * 3), q8(cos * sy) as u16);
                }
                Ok(())
            }
            0x13 => {
                let source = self.regs[0] & !3;
                let dest = self.regs[1];
                let header = bus.read32(source);
                let mut size = header & 0xF;
                if size == 0 {
                    size = 8;
                }
                if size == 1 || 32 % size != 0 {
                    return Ok(());
                }
                let length = (header >> 8) as usize;
                let tree_size = bus.read8(source.wrapping_add(4)) as u32;
                let tree = source.wrapping_add(5);
                let bits = source.wrapping_add(4 + (tree_size + 1) * 2);
                let words = length.div_ceil(4);
                let mask = (1u32 << size) - 1;
                let mut bit_position = 0u32;
                let mut pointer = tree;
                let mut node = bus.read8(pointer);
                let mut out_dest = dest;
                for _ in 0..words {
                    let mut word = 0u32;
                    let mut shift = 0u32;
                    // HARDWARE: Huffman code 是變長：填滿 32 output bits 才寫一個 word。
                    while shift < 32 {
                        let bit_word = bus.read32(bits.wrapping_add((bit_position >> 5) * 4));
                        let bit = (bit_word >> (31 - (bit_position & 31))) & 1;
                        bit_position += 1;
                        let is_data = (node >> (7 - bit)) & 1;
                        let child = (pointer & !1) + ((node & 0x3F) as u32) * 2 + 2 + bit;
                        node = bus.read8(child);
                        if is_data != 0 {
                            word |= ((node as u32) & mask) << shift;
                            shift += size;
                            pointer = tree;
                            node = bus.read8(pointer);
                        } else {
                            pointer = child;
                        }
                    }
                    bus.write32(out_dest, word);
                    out_dest = out_dest.wrapping_add(4);
                }
                self.regs[0] = bits.wrapping_add(words as u32 * 4);
                self.regs[1] = out_dest;
                Ok(())
            }
            0x10 => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let info = self.regs[2];
                let length = bus.read16(info) as usize;
                let src_width = bus.read8(info.wrapping_add(2)) as u32;
                let dst_width = bus.read8(info.wrapping_add(3)) as u32;
                let raw_offset = bus.read32(info.wrapping_add(4));
                let zero_flag = raw_offset & 0x8000_0000 != 0;
                let offset = raw_offset & 0x7FFF_FFFF;
                let src_width = src_width.clamp(1, 32);
                let dst_width = dst_width.clamp(1, 32);
                let per_byte = (8 / src_width).max(1) as usize;
                let src_mask = if src_width == 32 {
                    u32::MAX
                } else {
                    (1u32 << src_width) - 1
                };
                let dst_mask = if dst_width == 32 {
                    u32::MAX
                } else {
                    (1u32 << dst_width) - 1
                };
                let mut units = Vec::new();
                for index in 0..length {
                    let value = bus.read8(source.wrapping_add(index as u32));
                    for slot in 0..per_byte {
                        units.push((value as u32 >> (slot as u32 * src_width)) & src_mask);
                    }
                }
                let mut word: u64 = 0;
                let mut bit_position: u32 = 0;
                let mut words = Vec::new();
                for unit in units {
                    let value = if unit != 0 || zero_flag {
                        unit.wrapping_add(offset) & dst_mask
                    } else {
                        0
                    };
                    word |= (value as u64) << bit_position;
                    bit_position += dst_width;
                    while bit_position >= 32 {
                        words.push(word as u32);
                        word >>= 32;
                        bit_position -= 32;
                    }
                }
                if bit_position > 0 {
                    words.push(word as u32);
                }
                for (index, value) in words.iter().enumerate() {
                    bus.write32(dest.wrapping_add(index as u32 * 4), *value);
                }
                Ok(())
            }
            0x16 | 0x17 => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let length = (bus.read32(source) >> 8) as usize;
                let mut accumulator = 0u8;
                let mut out = Vec::with_capacity(length);
                for index in 0..length {
                    accumulator =
                        accumulator.wrapping_add(bus.read8(source.wrapping_add(4 + index as u32)));
                    out.push(accumulator);
                }
                for (index, pair) in out.chunks(2).enumerate() {
                    let value = pair[0] as u16 | ((pair.get(1).copied().unwrap_or(0) as u16) << 8);
                    bus.write16(dest.wrapping_add(index as u32 * 2), value);
                }
                Ok(())
            }
            0x18 => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let length = (bus.read32(source) >> 8) as usize;
                let mut accumulator = 0u16;
                for index in 0..length / 2 {
                    accumulator = accumulator
                        .wrapping_add(bus.read16(source.wrapping_add(4 + index as u32 * 2)));
                    bus.write16(dest.wrapping_add(index as u32 * 2), accumulator);
                }
                Ok(())
            }
            0x19 => {
                let old = bus.read16(0x0400_0088);
                let level = if self.regs[0] == 0 { 0x000 } else { 0x200 };
                bus.write16(0x0400_0088, (old & !0x3FF) | level);
                Ok(())
            }
            0x11 | 0x12 => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let mut out = Vec::new();
                let length = (bus.read32(source) >> 8) as usize;
                let mut cursor = source.wrapping_add(4);
                while out.len() < length {
                    let mut flags = bus.read8(cursor);
                    cursor = cursor.wrapping_add(1);
                    for _ in 0..8 {
                        if out.len() >= length {
                            break;
                        }
                        if flags & 0x80 != 0 {
                            let first = bus.read8(cursor);
                            let second = bus.read8(cursor.wrapping_add(1));
                            cursor = cursor.wrapping_add(2);
                            let count = ((first >> 4) as usize) + 3;
                            let displacement = (((first & 0x0F) as usize) << 8) | second as usize;
                            for _ in 0..count {
                                let index = out.len().wrapping_sub(displacement + 1);
                                out.push(out[index]);
                            }
                        } else {
                            out.push(bus.read8(cursor));
                            cursor = cursor.wrapping_add(1);
                        }
                        flags = flags.wrapping_shl(1);
                    }
                }
                if number == 0x12 {
                    // Python: VRAM 係 16-bit 匯流排：每兩個解壓 byte 要 pack 成一個
                    // halfword（同 Python `_flush16`；奇數尾 byte 寫低 8 bit）。
                    for (index, pair) in out.chunks(2).enumerate() {
                        let value =
                            pair[0] as u16 | ((pair.get(1).copied().unwrap_or(0) as u16) << 8);
                        bus.write16(dest.wrapping_add(index as u32 * 2), value);
                    }
                } else {
                    for (index, value) in out.iter().enumerate() {
                        bus.write8(dest.wrapping_add(index as u32), *value);
                    }
                }
                Ok(())
            }
            0x14 | 0x15 => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let mut out = Vec::new();
                let length = (bus.read32(source) >> 8) as usize;
                let mut cursor = source.wrapping_add(4);
                while out.len() < length {
                    let flag = bus.read8(cursor);
                    cursor = cursor.wrapping_add(1);
                    if flag & 0x80 != 0 {
                        let count = ((flag & 0x7F) as usize) + 3;
                        let value = bus.read8(cursor);
                        cursor = cursor.wrapping_add(1);
                        for _ in 0..count {
                            out.push(value);
                        }
                    } else {
                        let count = ((flag & 0x7F) as usize) + 1;
                        for _ in 0..count {
                            out.push(bus.read8(cursor));
                            cursor = cursor.wrapping_add(1);
                        }
                    }
                }
                out.truncate(length);
                if number == 0x15 {
                    // HARDWARE: 同 0x12：VRAM 每個 halfword 放兩個 byte。
                    for (index, pair) in out.chunks(2).enumerate() {
                        let value =
                            pair[0] as u16 | ((pair.get(1).copied().unwrap_or(0) as u16) << 8);
                        bus.write16(dest.wrapping_add(index as u32 * 2), value);
                    }
                } else {
                    for (index, value) in out.iter().enumerate() {
                        bus.write8(dest.wrapping_add(index as u32), *value);
                    }
                }
                Ok(())
            }
            0x0B => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let control = self.regs[2];
                let count = control & 0x1F_FFFF;
                let fill = control & (1 << 24) != 0;
                let word = control & (1 << 26) != 0;
                // suite: Game Pak SRAM 係 8-bit 匯流排：BIOS 嘅 wide access 唔會先對齊，
                // bus 會喺原始位址讀/寫單一 byte（suite SRAM swi rows）。
                let raw = |address: u32| (0x0E00_0000..=0x0FFF_FFFF).contains(&address);
                // suite: 真 BIOS 由 BIOSo/unmapped（< EWRAM）copy 出嚟係 0
                // （suite「BIOS load」/「Out-of-bounds load」swi rows）。
                let bad_source = source < 0x0200_0000;
                if word {
                    if fill {
                        let value = if bad_source {
                            0
                        } else if raw(source) {
                            bus.read32(source)
                        } else {
                            bus.read32(source & !3)
                        };
                        for index in 0..count {
                            let dst = dest.wrapping_add(index * 4);
                            bus.write32(if raw(dst) { dst } else { dst & !3 }, value);
                        }
                    } else {
                        for index in 0..count {
                            let src = source.wrapping_add(index * 4);
                            let value = if bad_source {
                                0
                            } else {
                                bus.read32(if raw(src) { src } else { src & !3 })
                            };
                            let dst = dest.wrapping_add(index * 4);
                            bus.write32(if raw(dst) { dst } else { dst & !3 }, value);
                        }
                    }
                } else if fill {
                    let value = if bad_source {
                        0
                    } else if source & 1 != 0 {
                        bus.read8(source) as u16
                    } else {
                        bus.read16(if raw(source) { source } else { source & !1 })
                    };
                    for index in 0..count {
                        let dst = dest.wrapping_add(index * 2);
                        bus.write16(if raw(dst) { dst } else { dst & !1 }, value);
                    }
                } else {
                    for index in 0..count {
                        let src = source.wrapping_add(index * 2);
                        let value = if bad_source {
                            0
                        } else if src & 1 != 0 {
                            bus.read8(src) as u16
                        } else {
                            bus.read16(if raw(src) { src } else { src & !1 })
                        };
                        let dst = dest.wrapping_add(index * 2);
                        bus.write16(if raw(dst) { dst } else { dst & !1 }, value);
                    }
                }
                Ok(())
            }
            0x25 => Ok(()),
            0x0C => {
                let source = self.regs[0];
                let dest = self.regs[1];
                let control = self.regs[2];
                let mut count = control & 0x1F_FFFF;
                if count == 0 {
                    count = 0x10_0000;
                }
                count = (count + 7) & !7;
                let fill = control & (1 << 24) != 0;
                // HARDWARE: 同 CpuSet：SRAM 用原始位址（8-bit 匯流排，單 byte 讀寫）；
                // 來源 < EWRAM（BIOS/unmapped）copy 出嚟係 0。
                let raw = |address: u32| (0x0E00_0000..=0x0FFF_FFFF).contains(&address);
                let bad_source = source < 0x0200_0000;
                if fill {
                    let value = if bad_source {
                        0
                    } else if raw(source) {
                        bus.read32(source)
                    } else {
                        bus.read32(source & !3)
                    };
                    for index in 0..count {
                        let dst = dest.wrapping_add(index * 4);
                        bus.write32(if raw(dst) { dst } else { dst & !3 }, value);
                    }
                } else {
                    for index in 0..count {
                        let src = source.wrapping_add(index * 4);
                        let value = if bad_source {
                            0
                        } else {
                            bus.read32(if raw(src) { src } else { src & !3 })
                        };
                        let dst = dest.wrapping_add(index * 4);
                        bus.write32(if raw(dst) { dst } else { dst & !3 }, value);
                    }
                }
                Ok(())
            }
            _ => Err(CpuError::HleUnsupported(number)),
        }
    }
}
