//! Timer0–3 prescaler、cascade 溢位、IRQ 與 snapshot。

use crate::{SnapshotReader, put_u32, put_u64};

use super::Bus;

impl Bus {
    pub(super) fn timer_decode(offset: u32) -> Option<(usize, bool)> {
        if !(0x100..=0x10F).contains(&offset) {
            return None;
        }
        let relative = offset - 0x100;
        Some(((relative / 4) as usize, relative % 4 >= 2))
    }

    pub(super) fn read_timer16(&self, offset: u32) -> u16 {
        let Some((index, control)) = Self::timer_decode(offset) else {
            return 0;
        };
        if control {
            self.timer_control[index]
        } else {
            self.timer_counter[index] >> ((offset & 2) * 8)
        }
    }

    pub(super) fn write_timer16(&mut self, offset: u32, value: u16) {
        let Some((index, control)) = Self::timer_decode(offset) else {
            return;
        };
        if !control {
            self.timer_reload[index] = value;
            return;
        }
        let was_running = self.timer_running[index];
        self.timer_control[index] = value;
        self.timer_prescaler[index] = [1, 64, 256, 1024][(value & 3) as usize];
        self.timer_cascade[index] = value & 0x04 != 0 && index > 0;
        self.timer_irq[index] = value & 0x40 != 0;
        self.timer_pending[index] = 0;
        let running = value & 0x80 != 0;
        self.timer_running[index] = running;
        if running && !was_running {
            self.timer_counter[index] = self.timer_reload[index];
            self.timer_start_pending[index] = if self.timer_wide_write { 2 } else { 0 };
        } else if !running {
            self.timer_start_pending[index] = 0;
        }
    }

    pub(super) fn write_timer32(&mut self, offset: u32, value: u32) {
        self.timer_wide_write = true;
        self.write_timer16(offset, value as u16);
        self.write_timer16(offset.wrapping_add(2), (value >> 16) as u16);
        self.timer_wide_write = false;
    }

    fn add_timer(&mut self, index: usize, increments: u32) {
        let mut value = self.timer_counter[index] as u32 + increments;
        let mut overflows = 0u32;
        while value > 0xFFFF {
            value = self.timer_reload[index] as u32 + (value - 0x10000);
            overflows += 1;
        }
        self.timer_counter[index] = value as u16;
        for _ in 0..overflows {
            if self.timer_irq[index] {
                self.if_ |= 1 << (3 + index);
                self.irq_seen |= 1 << (3 + index);
            }
            self.sound_timer_overflow(index);
            if index + 1 < 4 && self.timer_running[index + 1] && self.timer_cascade[index + 1] {
                self.add_timer(index + 1, 1);
            }
        }
    }

    pub fn tick_timers(&mut self, cycles: u32) {
        for index in 0..4 {
            // HARDWARE: 起動中的 timer 只計本條指令扣掉 offset 之後的 cycles。
            let cycles = if self.timer_start_pending[index] != 0 {
                let skip = self.timer_start_pending[index];
                self.timer_start_pending[index] = 0;
                cycles.saturating_sub(skip)
            } else {
                cycles
            };
            if !self.timer_running[index] || self.timer_cascade[index] {
                continue;
            }
            self.timer_pending[index] = self.timer_pending[index].wrapping_add(cycles);
            let prescaler = self.timer_prescaler[index].max(1);
            let increments = self.timer_pending[index] / prescaler;
            self.timer_pending[index] %= prescaler;
            if increments != 0 {
                self.add_timer(index, increments);
            }
        }
    }

    pub fn snapshot_timers(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for index in 0..4 {
            put_u32(&mut out, self.timer_counter[index] as u32);
            put_u32(&mut out, self.timer_reload[index] as u32);
            put_u32(&mut out, self.timer_control[index] as u32);
            put_u64(&mut out, self.timer_pending[index] as u64);
            put_u32(&mut out, self.timer_prescaler[index]);
            out.push(u8::from(self.timer_cascade[index]));
            out.push(u8::from(self.timer_irq[index]));
            out.push(u8::from(self.timer_running[index]));
        }
        out
    }

    pub fn restore_timers(&mut self, data: &[u8]) -> Result<(), String> {
        let mut reader = SnapshotReader::new(data);
        for index in 0..4 {
            self.timer_counter[index] = reader.u32().ok_or("TMR snapshot 被截斷")? as u16;
            self.timer_reload[index] = reader.u32().ok_or("TMR snapshot 被截斷")? as u16;
            self.timer_control[index] = reader.u32().ok_or("TMR snapshot 被截斷")? as u16;
            self.timer_pending[index] = reader.u64().ok_or("TMR snapshot 被截斷")? as u32;
            self.timer_prescaler[index] = reader.u32().ok_or("TMR snapshot 被截斷")?;
            self.timer_cascade[index] = reader.u8().ok_or("TMR snapshot 被截斷")? != 0;
            self.timer_irq[index] = reader.u8().ok_or("TMR snapshot 被截斷")? != 0;
            self.timer_running[index] = reader.u8().ok_or("TMR snapshot 被截斷")? != 0;
        }
        if !reader.finish() {
            return Err("TMR snapshot 長度不符".to_string());
        }
        Ok(())
    }
}
