//! Snapshot 二進位格式（90-byte header＋九段 payload）與序列化／還原。

use crate::{Core, CoreError, SaveKind};

fn crt_kind_tag(kind: SaveKind) -> Option<&'static [u8]> {
    match kind {
        SaveKind::None => None,
        SaveKind::Sram => Some(b"SRAM"),
        SaveKind::Flash64 | SaveKind::Flash128 => Some(b"Flash"),
        SaveKind::Eeprom512 | SaveKind::Eeprom8k => Some(b"EEPROM"),
    }
}

pub const SNAPSHOT_HEADER_SIZE: usize = 90;

pub(crate) fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) struct SnapshotReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SnapshotReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(value)
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        let bytes = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        let bytes = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn u64(&mut self) -> Option<u64> {
        let bytes = self.data.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Some(u64::from_le_bytes(array))
    }

    pub(crate) fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let value = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(value)
    }

    pub(crate) fn finish(&self) -> bool {
        self.pos == self.data.len()
    }
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub(crate) fn save_state_with_hashes(
    core: &Core,
    rom_sha: [u8; 32],
    config_sha: [u8; 32],
) -> Vec<u8> {
    const CPU: [u8; 4] = *b"CPU\0";
    const BUS: [u8; 4] = *b"BUS\0";
    const PPU: [u8; 4] = *b"PPU\0";
    const DMA: [u8; 4] = *b"DMA\0";
    const TMR: [u8; 4] = *b"TMR\0";
    const IRQ: [u8; 4] = *b"IRQ\0";
    const KEY: [u8; 4] = *b"KEY\0";
    const CRT: [u8; 4] = *b"CRT\0";
    const SCH: [u8; 4] = *b"SCH\0";

    let mut irq = Vec::new();
    put_u32(&mut irq, u32::from(core.bus.ime));
    put_u32(&mut irq, core.bus.ie as u32);
    put_u32(&mut irq, core.bus.if_ as u32);

    let mut key = Vec::new();
    put_u32(
        &mut key,
        u16::from_le_bytes([core.bus.io[0x132], core.bus.io[0x133]]) as u32,
    );
    put_u16(&mut key, core.bus.keyinput);

    let mut sch = Vec::new();
    put_u64(&mut sch, core.cpu.cycles);
    put_u32(&mut sch, core.bus.ppu.frame_index as u32);

    let crt = if let Some(tag) = crt_kind_tag(core.bus.save_kind) {
        let mut buf = Vec::with_capacity(tag.len() + 1 + core.bus.sram.len());
        buf.extend_from_slice(tag);
        buf.push(0);
        buf.extend_from_slice(&core.bus.sram);
        buf
    } else {
        Vec::new()
    };

    let sections: [(&[u8; 4], Vec<u8>); 9] = [
        (&CPU, core.cpu.snapshot_section()),
        (&BUS, core.bus.snapshot_section()),
        (&PPU, core.bus.ppu.snapshot_section()),
        (&DMA, core.bus.snapshot_dma()),
        (&TMR, core.bus.snapshot_timers()),
        (&IRQ, irq),
        (&KEY, key),
        (&CRT, crt),
        (&SCH, sch),
    ];
    let mut payload = Vec::new();
    for (id, data) in sections {
        payload.extend_from_slice(id);
        put_u64(&mut payload, data.len() as u64);
        payload.extend_from_slice(&data);
    }

    let mut out = Vec::with_capacity(SNAPSHOT_HEADER_SIZE + payload.len());
    out.extend_from_slice(b"GEMU");
    put_u32(&mut out, 1);
    out.extend_from_slice(&[0, 0, 1, 0, 0, 0]);
    out.extend_from_slice(&rom_sha);
    out.extend_from_slice(&config_sha);
    put_u64(&mut out, payload.len() as u64);
    put_u32(&mut out, crc32(&payload));
    out.extend_from_slice(&payload);
    out
}

pub(crate) fn load_state(core: &mut Core, data: &[u8]) -> Result<(), CoreError> {
    if data.len() < SNAPSHOT_HEADER_SIZE || &data[0..4] != b"GEMU" {
        return Err(CoreError::SnapshotCorrupt(
            "header magic／長度不符".to_string(),
        ));
    }
    let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if version != 1 {
        return Err(CoreError::SnapshotCorrupt(format!(
            "不支援的 snapshot version {version}"
        )));
    }
    let payload_len = u64::from_le_bytes([
        data[78], data[79], data[80], data[81], data[82], data[83], data[84], data[85],
    ]) as usize;
    let payload = &data[SNAPSHOT_HEADER_SIZE..];
    if payload_len != payload.len() {
        return Err(CoreError::SnapshotCorrupt("payload 長度不符".to_string()));
    }
    let expected_crc = u32::from_le_bytes([data[86], data[87], data[88], data[89]]);
    if crc32(payload) != expected_crc {
        return Err(CoreError::SnapshotCorrupt(
            "payload CRC-32 不符".to_string(),
        ));
    }

    let mut sections: [Option<&[u8]>; 9] = [None; 9];
    let mut offset = 0usize;
    while offset < payload.len() {
        let header = payload
            .get(offset..offset + 12)
            .ok_or_else(|| CoreError::SnapshotCorrupt("section header 被截斷".to_string()))?;
        let id = &header[0..4];
        let length = u64::from_le_bytes([
            header[4], header[5], header[6], header[7], header[8], header[9], header[10],
            header[11],
        ]) as usize;
        offset += 12;
        let body = payload
            .get(offset..offset + length)
            .ok_or_else(|| CoreError::SnapshotCorrupt("section body 被截斷".to_string()))?;
        offset += length;
        let slot = match id {
            b"CPU\0" => 0,
            b"BUS\0" => 1,
            b"PPU\0" => 2,
            b"DMA\0" => 3,
            b"TMR\0" => 4,
            b"IRQ\0" => 5,
            b"KEY\0" => 6,
            b"CRT\0" => 7,
            b"SCH\0" => 8,
            _ => continue,
        };
        sections[slot] = Some(body);
    }
    let bad = |name: &str| CoreError::SnapshotCorrupt(format!("缺少必要 section {name}"));
    let cpu = sections[0].ok_or_else(|| bad("CPU"))?;
    let bus = sections[1].ok_or_else(|| bad("BUS"))?;
    let ppu = sections[2].ok_or_else(|| bad("PPU"))?;
    let dma = sections[3].ok_or_else(|| bad("DMA"))?;
    let timers = sections[4].ok_or_else(|| bad("TMR"))?;
    let irq = sections[5].ok_or_else(|| bad("IRQ"))?;
    let key = sections[6].ok_or_else(|| bad("KEY"))?;
    let crt = sections[7].ok_or_else(|| bad("CRT"))?;
    let sch = sections[8].ok_or_else(|| bad("SCH"))?;

    if let Some(expected_tag) = crt_kind_tag(core.bus.save_kind)
        && !crt.is_empty()
    {
        let sep = crt
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| CoreError::SnapshotCorrupt("CRT section 缺少 NUL 分隔符".to_string()))?;
        let (tag, rest) = crt.split_at(sep);
        let save_payload = &rest[1..];
        if tag != expected_tag {
            return Err(CoreError::SnapshotCorrupt(
                "CRT section 的 save 類型與 cartridge 不符".to_string(),
            ));
        }
        if save_payload.len() != core.bus.sram.len() {
            return Err(CoreError::SnapshotCorrupt(format!(
                "CRT section 大小不符（{} != {}）",
                save_payload.len(),
                core.bus.sram.len()
            )));
        }
        core.bus.sram.copy_from_slice(save_payload);
    }

    core.cpu
        .restore_section(cpu)
        .map_err(CoreError::SnapshotCorrupt)?;
    core.bus
        .restore_section(bus)
        .map_err(CoreError::SnapshotCorrupt)?;
    core.bus
        .ppu
        .restore_section(ppu)
        .map_err(CoreError::SnapshotCorrupt)?;
    core.bus
        .restore_dma(dma)
        .map_err(CoreError::SnapshotCorrupt)?;
    core.bus
        .restore_timers(timers)
        .map_err(CoreError::SnapshotCorrupt)?;

    let mut reader = SnapshotReader::new(irq);
    core.bus.ime = reader.u32().ok_or_else(|| bad("IRQ"))? != 0;
    core.bus.ie = reader.u32().ok_or_else(|| bad("IRQ"))? as u16;
    core.bus.if_ = reader.u32().ok_or_else(|| bad("IRQ"))? as u16;
    let mut reader = SnapshotReader::new(key);
    let keycnt = reader.u32().ok_or_else(|| bad("KEY"))?;
    core.bus.io[0x132..0x134].copy_from_slice(&(keycnt as u16).to_le_bytes());
    core.bus.keyinput = reader.u16().ok_or_else(|| bad("KEY"))?;
    let mut reader = SnapshotReader::new(sch);
    core.cpu.cycles = reader.u64().ok_or_else(|| bad("SCH"))?;
    core.bus.ppu.frame_index = reader.u32().ok_or_else(|| bad("SCH"))? as u64;
    core.cycles = core.cpu.cycles;
    core.frame_index = core.bus.ppu.frame_index;
    core.cpu.irq_pending = core.bus.ime && (core.bus.ie & core.bus.if_) != 0;
    Ok(())
}
