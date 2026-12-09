//! 卡匣備份記憶體（SRAM／Flash／EEPROM）簽章偵測與讀寫狀態機。

use super::{Bus, SRAM_START};

/// 卡匣備份記憶體類型（由 ROM 簽章偵測，順序同 Python
/// `memory/savedata.py::detect_save` 一致）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveKind {
    None,
    Sram,
    Flash64,
    Flash128,
    Eeprom512,
    Eeprom8k,
}

impl SaveKind {
    pub fn is_eeprom(self) -> bool {
        matches!(self, SaveKind::Eeprom512 | SaveKind::Eeprom8k)
    }
}

fn rom_contains(haystack: &[u8], needle: &[u8]) -> bool {
    find_bytes(haystack, needle).is_some()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 由 ROM 內容偵測存檔類型。序列 EEPROM 仲未實作（0x0D000000 協定），
/// 所以含 `EEPROM_V` 的 ROM 暫時當冇 save（讀 0xFF、寫入忽略）。
pub(crate) fn detect_save_kind(rom: &[u8]) -> SaveKind {
    if let Some(index) = find_bytes(rom, b"EEPROM_V") {
        let tail = rom.get(index + 8..index + 12).unwrap_or(&[]);
        let small = tail.starts_with(b"11") || tail.starts_with(b"120");
        return if small {
            SaveKind::Eeprom512
        } else {
            SaveKind::Eeprom8k
        };
    }
    if rom_contains(rom, b"SRAM_V") || rom_contains(rom, b"SRAM_F_V") {
        return SaveKind::Sram;
    }
    if rom_contains(rom, b"FLASH1M_V") {
        return SaveKind::Flash128;
    }
    if rom_contains(rom, b"FLASH512_V") || rom_contains(rom, b"FLASH_V") {
        return SaveKind::Flash64;
    }
    SaveKind::None
}

impl Bus {
    pub(super) fn save_offset(address: u32) -> usize {
        ((address - SRAM_START) as usize) & 0xFFFF
    }

    fn flash_offset(&self, offset: usize) -> usize {
        ((self.flash_bank as usize) * 0x10000 + (offset & 0xFFFF)) % self.sram.len()
    }

    pub(super) fn read_save8(&self, offset: usize) -> u8 {
        match self.save_kind {
            // Python: 冇 save backend 時 bus 自己有一個 64 KiB SRAM
            // buffer（寫入會保留），所以 None 要照舊 mirror。
            SaveKind::None => self.sram[offset & 0xFFFF],
            SaveKind::Sram => self.sram[offset & 0x7FFF],
            SaveKind::Eeprom512 | SaveKind::Eeprom8k => 0xFF,
            SaveKind::Flash64 | SaveKind::Flash128 => {
                if self.flash_id_mode {
                    if offset & 1 == 0 {
                        if self.sram.len() > 0x10000 {
                            0x62
                        } else {
                            0xBF
                        }
                    } else if self.sram.len() > 0x10000 {
                        0x13
                    } else {
                        0xD4
                    }
                } else {
                    self.sram[self.flash_offset(offset)]
                }
            }
        }
    }

    pub(super) fn write_save8(&mut self, offset: usize, value: u8) {
        match self.save_kind {
            SaveKind::None => {
                let index = offset & 0xFFFF;
                self.sram[index] = value;
            }
            SaveKind::Sram => {
                let index = offset & 0x7FFF;
                self.sram[index] = value;
            }
            SaveKind::Flash64 | SaveKind::Flash128 => self.flash_write8(offset, value),
            SaveKind::Eeprom512 | SaveKind::Eeprom8k => {}
        }
    }

    /// Flash 命令序列（同 Python `SaveFlash.write8` 一致）。
    fn flash_write8(&mut self, offset: usize, value: u8) {
        let o = offset & 0xFFFF;
        if self.flash_id_mode {
            if self.flash_seq == 0 && o == 0x5555 && value == 0xAA {
                self.flash_seq = 1;
            } else if self.flash_seq == 1 && o == 0x2AAA && value == 0x55 {
                self.flash_seq = 2;
            } else if self.flash_seq == 2 && o == 0x5555 && value == 0xF0 {
                self.flash_id_mode = false;
                self.flash_seq = 0;
            }
            return;
        }
        if self.flash_seq == 0 {
            if o == 0x5555 && value == 0xAA {
                self.flash_seq = 1;
            } else if self.sram.len() > 0x10000 && o == 0 {
                self.flash_bank = value & 1;
            }
            return;
        }
        if self.flash_seq == 1 {
            self.flash_seq = if o == 0x2AAA && value == 0x55 { 2 } else { 0 };
            return;
        }
        if self.flash_seq == 2 {
            if o == 0x5555 && value == 0x90 {
                self.flash_id_mode = true;
                self.flash_seq = 0;
            } else if o == 0x5555 && value == 0x80 {
                self.flash_seq = 3;
            } else if o == 0x5555 && value == 0xA0 {
                self.flash_seq = 5;
            } else {
                self.flash_seq = 0;
            }
            return;
        }
        if self.flash_seq == 3 {
            self.flash_seq = if o == 0x5555 && value == 0xAA { 4 } else { 0 };
            return;
        }
        if self.flash_seq == 4 {
            self.flash_seq = if o == 0x2AAA && value == 0x55 { 6 } else { 0 };
            return;
        }
        if self.flash_seq == 6 {
            if o == 0x5555 && value == 0x10 {
                self.sram.fill(0xFF);
            } else if value == 0x30 {
                let base = self.flash_offset(offset) & !0xFFF;
                let end = (base + 0x1000).min(self.sram.len());
                self.sram[base..end].fill(0xFF);
            }
            self.flash_seq = 0;
            return;
        }
        if self.flash_seq == 5 {
            let index = self.flash_offset(offset);
            self.sram[index] &= value;
            self.flash_seq = 0;
        }
    }

    pub(super) fn eeprom_covers(address: u32) -> bool {
        (0x0D00_0000..0x0E00_0000).contains(&address)
    }

    fn eeprom_n_addr(&self) -> u32 {
        if self.sram.len() == 0x200 { 6 } else { 14 }
    }

    fn eeprom_reset_cmd(&mut self) {
        self.eeprom_bits = 0;
        self.eeprom_mode = 0;
        self.eeprom_addr = 0;
        self.eeprom_buf = 0;
    }

    fn eeprom_commit_page(&mut self) {
        let pages = self.sram.len() / 8;
        let page = (self.eeprom_addr & (pages as u32 - 1)) as usize;
        for k in 0..8 {
            self.sram[page * 8 + k] = ((self.eeprom_buf >> (8 * k)) & 0xFF) as u8;
        }
        self.eeprom_reset_cmd();
    }

    /// 每個 EEPROM 讀取回傳一個 bit（0／1）；閒置時回 1（Ready）。
    pub(super) fn eeprom_read_bit(&mut self) -> u8 {
        if !self.eeprom_reading {
            return 1;
        }
        let c = self.eeprom_read_count;
        self.eeprom_read_count += 1;
        if c < 4 {
            return 0;
        }
        if c < 68 {
            let page = self.eeprom_read_page as usize;
            let mut word = 0u64;
            for k in 0..8 {
                word |= (self.sram[page * 8 + k] as u64) << (8 * k);
            }
            return ((word >> (63 - (c - 4))) & 1) as u8;
        }
        self.eeprom_reading = false;
        1
    }

    pub(super) fn eeprom_write_bit(&mut self, bit: u8) {
        let bit = bit & 1;
        let left = self.eeprom_left;
        if let Some(value) = left
            && value > 0
        {
            self.eeprom_left = Some(value - 1);
        }
        if self.eeprom_reading {
            self.eeprom_reading = false;
        }
        match left {
            Some(value) if value > 0 => self.eeprom_write_bit_stream(bit, value),
            _ => self.eeprom_write_bit_fixed(bit),
        }
    }

    /// DMA 串流：位址寬度動態（同 Python `write_bit` 的 `_left` 分支）。
    fn eeprom_write_bit_stream(&mut self, bit: u8, left: u32) {
        if self.eeprom_bits == 0 {
            self.eeprom_cmd = bit;
            self.eeprom_bits = 1;
            return;
        }
        if self.eeprom_bits == 1 {
            if self.eeprom_cmd == 1 && bit == 1 {
                self.eeprom_mode = 1;
            } else if self.eeprom_cmd == 1 && bit == 0 {
                self.eeprom_mode = 2;
            } else {
                self.eeprom_reset_cmd();
                return;
            }
            self.eeprom_bits = 2;
            self.eeprom_addr = 0;
            self.eeprom_buf = 0;
            return;
        }
        if self.eeprom_mode == 2 {
            if left > 65 {
                self.eeprom_addr = (self.eeprom_addr << 1) | bit as u32;
                self.eeprom_bits = self.eeprom_bits.saturating_add(1);
                return;
            }
            if left > 1 {
                self.eeprom_buf = (self.eeprom_buf << 1) | bit as u64;
                return;
            }
            if left == 1 {
                self.eeprom_commit_page();
            }
            return;
        }
        if self.eeprom_mode == 1 {
            if left > 1 {
                self.eeprom_addr = (self.eeprom_addr << 1) | bit as u32;
                self.eeprom_bits = self.eeprom_bits.saturating_add(1);
                return;
            }
            // HARDWARE: left == 1：'0' 終止位 → 進入讀取輸出
            self.eeprom_reading = true;
            self.eeprom_read_count = 0;
            let pages = self.sram.len() / 8;
            self.eeprom_read_page = self.eeprom_addr & (pages as u32 - 1);
            self.eeprom_reset_cmd();
            return;
        }
        self.eeprom_reset_cmd();
    }

    /// 單一存取（CPU 直寫）：固定位址寬度（512B = 6 bit、8KB = 14 bit）。
    fn eeprom_write_bit_fixed(&mut self, bit: u8) {
        if self.eeprom_bits == 0 {
            self.eeprom_cmd = bit;
            self.eeprom_bits = 1;
            return;
        }
        if self.eeprom_bits == 1 {
            if self.eeprom_cmd == 1 && bit == 1 {
                self.eeprom_mode = 1;
            } else if self.eeprom_cmd == 1 && bit == 0 {
                self.eeprom_mode = 2;
            } else {
                self.eeprom_reset_cmd();
                return;
            }
            self.eeprom_bits = 2;
            self.eeprom_addr = 0;
            self.eeprom_buf = 0;
            return;
        }
        if self.eeprom_mode == 1 {
            if (self.eeprom_bits as u32) < 2 + self.eeprom_n_addr() {
                self.eeprom_addr = (self.eeprom_addr << 1) | bit as u32;
                self.eeprom_bits += 1;
                return;
            }
            self.eeprom_reading = true;
            self.eeprom_read_count = 0;
            let pages = self.sram.len() / 8;
            self.eeprom_read_page = self.eeprom_addr & (pages as u32 - 1);
            self.eeprom_reset_cmd();
            return;
        }
        if self.eeprom_mode == 2 {
            if (self.eeprom_bits as u32) < 2 + self.eeprom_n_addr() {
                self.eeprom_addr = (self.eeprom_addr << 1) | bit as u32;
                self.eeprom_bits += 1;
                return;
            }
            if (self.eeprom_bits as u32) < 2 + self.eeprom_n_addr() + 64 {
                self.eeprom_buf = (self.eeprom_buf << 1) | bit as u64;
                self.eeprom_bits += 1;
                return;
            }
            self.eeprom_commit_page();
            return;
        }
        self.eeprom_reset_cmd();
    }
}
