//! DMA0–3 暫存器、即時／VBlank／HBlank／FIFO 傳輸與 snapshot。

use crate::{SnapshotReader, put_u32};

use super::Bus;

impl Bus {
    pub(super) fn dma_decode(offset: u32) -> Option<(usize, u8)> {
        if !(0xB0..=0xDF).contains(&offset) {
            return None;
        }
        let relative = offset - 0xB0;
        let index = (relative / 0x0C) as usize;
        if index > 3 {
            return None;
        }
        let field = match relative % 0x0C {
            0..=3 => 0,
            4..=7 => 1,
            8 | 9 => 2,
            10 | 11 => 3,
            _ => return None,
        };
        Some((index, field))
    }

    fn dma_count_value(index: usize, value: u16) -> u32 {
        if value == 0 {
            if index == 3 { 0x10000 } else { 0x4000 }
        } else {
            value as u32
        }
    }

    pub(super) fn read_dma16(&self, offset: u32) -> u16 {
        let Some((index, field)) = Self::dma_decode(offset) else {
            return 0;
        };
        match field {
            0 => (self.dma_sad[index] >> ((offset & 2) * 8)) as u16,
            1 => (self.dma_dad[index] >> ((offset & 2) * 8)) as u16,
            2 => self.dma_cnt_l[index],
            _ => self.dma_cnt_h[index],
        }
    }

    pub(super) fn write_dma16(&mut self, offset: u32, value: u16) {
        let Some((index, field)) = Self::dma_decode(offset) else {
            return;
        };
        if self.sound_debug && self.dma_write_log.len() < 200_000 {
            self.dma_write_log
                .push((self.sound.samples, offset, value as u32));
        }
        match field {
            0 => {
                let shift = (offset & 2) * 8;
                self.dma_sad[index] = ((self.dma_sad[index] & !(0xFFFF << shift))
                    | ((value as u32) << shift))
                    & Self::DMA_SRC_MASK[index];
            }
            1 => {
                let shift = (offset & 2) * 8;
                let merged = (self.dma_dad[index] & !(0xFFFF << shift)) | ((value as u32) << shift);
                self.dma_dest_invalid[index] = index < 3 && merged >= 0x0800_0000;
                self.dma_dad[index] = merged & Self::DMA_DST_MASK[index];
            }
            2 => self.dma_cnt_l[index] = value,
            _ => {
                // mGBA: `GBADMAWriteCNT_HI`：DMA0–2 只保留 0xF7E0、DMA3 0xFFE0
                // （suite「I/O read tests」DMAxCNT_HI 的讀回值）。
                let value = value & if index < 3 { 0xF7E0 } else { 0xFFE0 };
                let previous = self.dma_cnt_h[index];
                self.dma_cnt_h[index] = value;
                if value & 0x8000 == 0 {
                    self.dma_active[index] = false;
                    self.dma_pending.retain(|&pending| pending != index as u8);
                    return;
                }
                if previous & 0x8000 == 0 {
                    self.dma_source[index] = self.dma_sad[index];
                    self.dma_dest[index] = self.dma_dad[index];
                    self.dma_count[index] = Self::dma_count_value(index, self.dma_cnt_l[index]);
                    self.dma_active[index] = true;
                    if (value >> 12) & 3 == 0 && !self.dma_pending.contains(&(index as u8)) {
                        self.dma_pending.push(index as u8);
                        if !self.functional {
                            self.dma_startup = 3;
                        }
                    }
                }
            }
        }
    }

    pub(super) fn write_dma32(&mut self, offset: u32, value: u32) {
        let Some((_, field)) = Self::dma_decode(offset) else {
            return;
        };
        if self.sound_debug && self.dma_write_log.len() < 200_000 {
            self.dma_write_log.push((self.sound.samples, offset, value));
        }
        if field == 0 {
            let index = (offset - 0xB0) as usize / 0x0C;
            self.dma_sad[index] = value & Self::DMA_SRC_MASK[index];
            return;
        }
        if field == 1 {
            let index = (offset - 0xB0) as usize / 0x0C;
            self.dma_dest_invalid[index] = index < 3 && value >= 0x0800_0000;
            self.dma_dad[index] = value & Self::DMA_DST_MASK[index];
            return;
        }
        self.write_dma16(offset, value as u16);
        self.write_dma16(offset.wrapping_add(2), (value >> 16) as u16);
    }

    /// DMA 位址遮罩（mGBA `DMA_SRC_MASK` / `DMA_DST_MASK`）：DMA0–2 的
    /// bit27 被清掉，所以 0x08xxxxxx（ROM）同 0x0Exxxxxx（SRAM）會鏡射到
    /// 0x00xxxxxx（BIOS/open bus）同 0x06xxxxxx（VRAM）——呢個就係 suite
    /// 「DMA0 讀 ROM/SRAM」實際行為，唔需要額外封鎖。
    /// bit0 保留（寫入值原樣讀返，同硬體／mGBA 一致）；傳輸本身喺啟動時另做
    /// 寬度對齊（`width_mask`）。
    const DMA_SRC_MASK: [u32; 4] = [0x07FF_FFFF, 0x0FFF_FFFF, 0x0FFF_FFFF, 0x0FFF_FFFF];
    const DMA_DST_MASK: [u32; 4] = [0x07FF_FFFF, 0x07FF_FFFF, 0x07FF_FFFF, 0x0FFF_FFFF];

    fn dma_step(control: u8) -> i32 {
        match control {
            0 => 1,
            1 => -1,
            2 => 0,
            _ => 1,
        }
    }

    /// 執行所有 pending DMA；回傳 Python reference 的 cycle 成本。
    pub fn service_dma(&mut self) -> u32 {
        let mut total = 0;
        while !self.dma_pending.is_empty() {
            let index = self.dma_pending.remove(0) as usize;
            total += self.run_dma(index);
        }
        total
    }

    pub(super) fn run_fifo_dma(&mut self, index: usize) -> u32 {
        let dest = self.dma_dad[index];
        let control = self.dma_cnt_h[index];
        self.fifo_refilling = true;
        for _ in 0..4 {
            let source = self.dma_source[index];
            let value = self.read32(source);
            self.write32(dest, value);
            self.dma_source[index] = source.wrapping_add(4);
        }
        self.fifo_refilling = false;
        // GBATEK: Sound FIFO DMA：每次 refill 固定 4 words（16 bytes），mGBA
        // `GBAAudioSampleFIFO` 亦係 `nextCount = 4`。真正決定「FIFO 見底時
        // 會唔會再 refill」嘅係 DMA 嘅 repeat bit（bit9）：clear 就喺呢次
        // transfer 之後清 enable，FIFO 播完 16 bytes 就自然停（one-shot SFX）；
        // set 就保持 enable，等下一個 FIFO request。
        if control & 0x0200 == 0 {
            self.dma_count[index] = 0;
            self.dma_active[index] = false;
            self.dma_cnt_h[index] = control & !0x8000;
            if control & 0x4000 != 0 {
                self.if_ |= 1 << (8 + index);
                self.irq_seen |= 1 << (8 + index);
            }
        } else {
            self.check_fifo_dma_after_refill();
        }
        10
    }

    pub(super) fn run_dma(&mut self, index: usize) -> u32 {
        if !self.dma_active[index] {
            return 0;
        }
        let control = self.dma_cnt_h[index];
        if (control >> 12) & 3 == 3 && (index == 1 || index == 2) {
            return self.run_fifo_dma(index);
        }
        let width = if control & (1 << 10) != 0 { 4 } else { 2 };
        let count = self.dma_count[index];
        if count == 0 {
            self.dma_active[index] = false;
            return 0;
        }
        // mGBA: 在 DMA 啟動時 `nextSource &= -width; nextDest &= -width;`
        // （GBADMAWriteCNT_HI）；SRAM 都一樣，所以 DMA 由 SRAM+2 讀 32-bit
        // 會讀 SRAM[0]（suite SRAM load DMA 未對齊列）。
        let width_mask = if width == 4 { !3 } else { !1 };
        self.dma_source[index] &= width_mask;
        self.dma_dest[index] &= width_mask;
        let src_control = ((control >> 7) & 3) as u8;
        // mGBA: `GBADMAWriteCNT_HI`：source 一旦落喺 ROM 區（0x08xxxxxx–0x0Dxxxxxx）
        // 就強制 `sourceOffset = width`，即無視 fixed／decrement 控制一路遞增
        // （suite「=ROM」嘅 Imm H／Imm W 同「-ROM」測試）。
        let src_rom_forced = (0x0800_0000..0x0E00_0000).contains(&self.dma_source[index]);
        if src_control == 3 && !src_rom_forced {
            self.dma_active[index] = false;
            return 0;
        }
        // mGBA: `GBADMAService`：只有 source >= EWRAM（0x02000000）先會真正讀取；
        // 其他（BIOS、open bus）沿用該通道上一次搬運值 `info->latch`。
        // 16-bit 讀入後複製成 32-bit latch；寫出時再一次過由 latch 取 lane。
        let dst_control = ((control >> 5) & 3) as u8;
        let src_step = (Self::dma_step(src_control) as i64) * (width as i64);
        let dst_step = (Self::dma_step(dst_control) as i64) * (width as i64);
        // Python: EEPROM 寫入串流：DMA 去 0x0D000000 時，位址寬度要按 transfer 長度判斷
        // （同 Python `devices/dma.py` 的 `begin_stream(count)`）。
        if self.save_kind.is_eeprom() && Self::eeprom_covers(self.dma_dest[index]) {
            self.eeprom_left = Some(count);
        }
        let src_start = self.dma_source[index];
        let dst_start = self.dma_dest[index];
        for _ in 0..count {
            let source = self.dma_source[index];
            let dest = self.dma_dest[index];
            if width == 4 {
                if source >= 0x0200_0000 {
                    let address = if (0x0E00_0000..=0x0FFF_FFFF).contains(&source) {
                        source
                    } else {
                        source & !3
                    };
                    self.dma_latch[index] = self.read32(address);
                }
                if !self.dma_dest_invalid[index] {
                    self.write32(dest, self.dma_latch[index]);
                }
            } else {
                if source >= 0x0200_0000 {
                    let address = if (0x0E00_0000..=0x0FFF_FFFF).contains(&source) {
                        source
                    } else {
                        source & !1
                    };
                    let half = self.read16(address) as u32;
                    self.dma_latch[index] = half | (half << 16);
                }
                let shift = (dest & 2) * 8;
                if !self.dma_dest_invalid[index] {
                    self.write16(dest, (self.dma_latch[index] >> shift) as u16);
                }
            }
            // HARDWARE: ROM 區強制遞增（見上面 `src_rom_forced` 註解）：一旦搬運途中
            // 離開 ROM 區就回復原本的 src control。
            let src_in_rom = (0x0800_0000..0x0E00_0000).contains(&source);
            let step = if src_in_rom { width as i64 } else { src_step };
            self.dma_source[index] = (self.dma_source[index] as i64 + step) as u32;
            self.dma_dest[index] = (self.dma_dest[index] as i64 + dst_step) as u32;
        }

        let (src_cost, dst_cost) = if self.functional {
            (1, 1)
        } else {
            (
                self.access_cost(src_start, width, false) + self.video_wait(src_start, width),
                self.access_cost(dst_start, width, false) + self.video_wait(dst_start, width),
            )
        };
        let mut cycles = src_cost + dst_cost;
        if count > 1 {
            let (src_seq, dst_seq) = if self.functional {
                (1, 1)
            } else {
                (
                    self.access_cost(src_start, width, true) + self.video_wait(src_start, width),
                    self.access_cost(dst_start, width, true) + self.video_wait(dst_start, width),
                )
            };
            cycles += (count - 1) * (src_seq + dst_seq);
        }
        let both_gamepak = (0x08..=0x0D).contains(&(src_start >> 24))
            && (0x08..=0x0D).contains(&(dst_start >> 24));
        cycles += if both_gamepak { 0 } else { 2 };
        // suite: Game Pak DMA 的 first-access rounding：WAITCNT 的 WS0 first (bits 2-3)
        // 係 0 時 hardware 有效 wait 會少 1（seq=1、prefetch off），first=1 時
        // 則視乎 seq／prefetch 多 1。呢個係 suite Timing DMA ROM 測試
        // 校準出嚟的 ±1（只影響 timed 模式）。
        if !self.functional {
            let waitcnt = self.waitcnt();
            let first_idx = (waitcnt >> 2) & 0x3;
            let seq_bit = (waitcnt >> 4) & 1 != 0;
            let prefetch = self.prefetch_enabled();
            let src_rom = (0x08..=0x0D).contains(&(src_start >> 24));
            let dst_rom = (0x08..=0x0D).contains(&(dst_start >> 24));
            if both_gamepak {
                if first_idx == 1 {
                    if !(seq_bit && !prefetch) {
                        cycles += 1;
                    }
                } else if seq_bit && !prefetch {
                    cycles -= 1;
                }
            } else if dst_rom && !src_rom && prefetch && !seq_bit {
                cycles += 1;
            } else if src_rom && !dst_rom && prefetch && seq_bit {
                // HARDWARE: 對稱的 from-ROM rounding（P.S／PNS 兩個 config）。
                cycles += 1;
            }
        }

        self.dma_count[index] = 0;
        if control & 0x0200 != 0 {
            self.dma_count[index] = Self::dma_count_value(index, self.dma_cnt_l[index]);
            self.dma_source[index] = self.dma_sad[index];
            if dst_control == 3 {
                self.dma_dest[index] = self.dma_dad[index];
            }
        } else {
            self.dma_active[index] = false;
            self.dma_cnt_h[index] = control & !0x8000;
            if control & 0x4000 != 0 {
                self.if_ |= 1 << (8 + index);
                self.irq_seen |= 1 << (8 + index);
            }
        }
        cycles
    }

    pub fn snapshot_dma(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for index in 0..4 {
            put_u32(&mut out, self.dma_sad[index]);
            put_u32(&mut out, self.dma_dad[index]);
            put_u32(&mut out, self.dma_cnt_l[index] as u32);
            put_u32(&mut out, self.dma_cnt_h[index] as u32);
            put_u32(&mut out, self.dma_source[index]);
            put_u32(&mut out, self.dma_dest[index]);
            put_u32(&mut out, self.dma_count[index]);
            put_u32(&mut out, self.dma_cnt_h[index] as u32);
            out.push(u8::from(self.dma_active[index]));
            out.push(((self.dma_cnt_h[index] >> 14) & 1) as u8);
        }
        out.push(self.dma_pending.len().min(4) as u8);
        for index in 0..4 {
            out.push(*self.dma_pending.get(index).unwrap_or(&0));
        }
        out
    }

    pub fn restore_dma(&mut self, data: &[u8]) -> Result<(), String> {
        let mut reader = SnapshotReader::new(data);
        for index in 0..4 {
            self.dma_sad[index] = reader.u32().ok_or("DMA snapshot 被截斷")?;
            self.dma_dad[index] = reader.u32().ok_or("DMA snapshot 被截斷")?;
            self.dma_cnt_l[index] = reader.u32().ok_or("DMA snapshot 被截斷")? as u16;
            self.dma_cnt_h[index] = reader.u32().ok_or("DMA snapshot 被截斷")? as u16;
            self.dma_source[index] = reader.u32().ok_or("DMA snapshot 被截斷")?;
            self.dma_dest[index] = reader.u32().ok_or("DMA snapshot 被截斷")?;
            self.dma_count[index] = reader.u32().ok_or("DMA snapshot 被截斷")?;
            let control = reader.u32().ok_or("DMA snapshot 被截斷")?;
            self.dma_cnt_h[index] = control as u16;
            self.dma_active[index] = reader.u8().ok_or("DMA snapshot 被截斷")? != 0;
            let _irq = reader.u8().ok_or("DMA snapshot 被截斷")?;
        }
        let pending_len = reader.u8().ok_or("DMA snapshot 被截斷")? as usize;
        let mut pending = Vec::new();
        for index in 0..4u8 {
            let value = reader.u8().ok_or("DMA snapshot 被截斷")?;
            if index < pending_len as u8 && value < 4 {
                pending.push(value);
            }
        }
        self.dma_pending = pending;
        if !reader.finish() {
            return Err("DMA snapshot 長度不符".to_string());
        }
        Ok(())
    }
}
