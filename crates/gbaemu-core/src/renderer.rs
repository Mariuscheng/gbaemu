//! PPU 軟體畫面合成（Mode 0–5、OBJ、Window、Mosaic、Blending）。

use crate::bus::Bus;

/// 一條 scanline 上可能命中的 OBJ（每條線只解析 OAM 一次）。
#[derive(Clone, Copy)]
struct LineSprite {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    affine: bool,
    double_size: bool,
    pa: i32,
    pb: i32,
    pc: i32,
    pd: i32,
    bpp8: bool,
    tile: u32,
    hflip: bool,
    vflip: bool,
    priority: u16,
    index: u16,
    palette_bank: usize,
    mosaic: u32,
    /// OBJ window（attr0 mode 2）：只參與 window mask，不當普通 sprite 畫。
    window: bool,
}

const SPRITE_SIZES: [[(u32, u32); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

/// 收集 `y` 這條 scanline 上覆蓋到的 OBJ（每條線只掃描一次 OAM）。
fn collect_line_sprites(bus: &Bus, y: u32, dispcnt: u16) -> Vec<LineSprite> {
    if dispcnt & 0x1000 == 0 {
        return Vec::new();
    }
    let mut out: Vec<LineSprite> = Vec::with_capacity(16);
    for index in 0..128usize {
        let o = index * 8;
        let attr0 = u16::from_le_bytes([bus.oam[o], bus.oam[o + 1]]);
        let affine = attr0 & 0x0100 != 0;
        if !affine && attr0 & 0x0200 != 0 {
            continue;
        }
        let shape = (attr0 >> 14) & 0x3;
        if shape == 3 {
            continue;
        }
        // HARDWARE: OBJ window（mode 2）照樣收集，之後由 `window_mask` 當 window 用。
        let window = (attr0 >> 10) & 3 == 2;
        let attr1 = u16::from_le_bytes([bus.oam[o + 2], bus.oam[o + 3]]);
        let attr2 = u16::from_le_bytes([bus.oam[o + 4], bus.oam[o + 5]]);
        let size = ((attr1 >> 14) & 0x3) as usize;
        let (w, h) = SPRITE_SIZES[shape as usize][size];
        let double_size = affine && attr0 & 0x0200 != 0;
        let mut sx = (attr1 & 0x1FF) as i32;
        if sx >= 256 {
            sx -= 512;
        }
        let mut sy = (attr0 & 0xFF) as i32;
        if sy >= 160 {
            sy -= 256;
        }
        let mosaic = if attr0 & 0x1000 != 0 {
            (((io_u16(bus, 0x4C) >> 4) & 0xF) + 1) as u32
        } else {
            1
        };
        let my = y - y % mosaic;
        let (x0, y0, disp_w, disp_h) = if double_size {
            (sx - (w as i32) / 2, sy - (h as i32) / 2, w * 2, h * 2)
        } else {
            (sx, sy, w, h)
        };
        if (my as i32) < y0 || (my as i32) >= y0 + disp_h as i32 {
            continue;
        }
        if x0 >= 240 || x0 + disp_w as i32 <= 0 {
            continue;
        }
        let (pa, pb, pc, pd) = if affine {
            let group = ((attr1 >> 9) & 0x1F) as usize;
            let param = 0x06 + group * 0x20;
            let read16 = |offset: usize| -> i32 {
                i16::from_le_bytes([bus.oam[offset], bus.oam[offset + 1]]) as i32
            };
            (
                read16(param),
                read16(param + 8),
                read16(param + 16),
                read16(param + 24),
            )
        } else {
            (0, 0, 0, 0)
        };
        out.push(LineSprite {
            x: sx,
            y: sy,
            w,
            h,
            affine,
            double_size,
            pa,
            pb,
            pc,
            pd,
            bpp8: attr0 & 0x2000 != 0,
            tile: (attr2 & 0x3FF) as u32,
            hflip: attr1 & 0x1000 != 0,
            vflip: attr1 & 0x2000 != 0,
            priority: (attr2 >> 10) & 0x3,
            index: index as u16,
            palette_bank: ((attr2 >> 12) & 0xF) as usize,
            mosaic,
            window,
        });
    }
    out
}

/// 單一 OBJ 在 (x, y) 的顏色；透明 pixel 回 `None`。
///
/// OBJ window sprite 與普通 sprite 共用像素解碼，前者只判斷非透明遮罩。
fn sprite_color_at(bus: &Bus, sprite: &LineSprite, obj_1d: bool, x: u32, y: u32) -> Option<u16> {
    let w = sprite.w;
    let h = sprite.h;
    let mosaic = sprite.mosaic;
    let mx = x - x % mosaic;
    let my = y - y % mosaic;
    let (px, py);
    if sprite.affine {
        let disp_w = if sprite.double_size { w * 2 } else { w };
        let disp_h = if sprite.double_size { h * 2 } else { h };
        let sx0 = if sprite.double_size {
            sprite.x - (w as i32) / 2
        } else {
            sprite.x
        };
        let sy0 = if sprite.double_size {
            sprite.y - (h as i32) / 2
        } else {
            sprite.y
        };
        let cx = sx0 + disp_w as i32 / 2;
        let cy = sy0 + disp_h as i32 / 2;
        let dx = mx as i32 - cx;
        let dy = my as i32 - cy;
        let tex_x = ((sprite.pa * dx + sprite.pb * dy) >> 8) + (w as i32) / 2;
        let tex_y = ((sprite.pc * dx + sprite.pd * dy) >> 8) + (h as i32) / 2;
        if tex_x < 0 || tex_y < 0 || tex_x as u32 >= w || tex_y as u32 >= h {
            return None;
        }
        px = tex_x as u32;
        py = tex_y as u32;
    } else {
        let dx = mx as i32 - sprite.x;
        let dy = my as i32 - sprite.y;
        if dx < 0 || dy < 0 || dx as u32 >= w || dy as u32 >= h {
            return None;
        }
        let mut fx = dx as u32;
        let mut fy = dy as u32;
        if sprite.hflip {
            fx = w - 1 - fx;
        }
        if sprite.vflip {
            fy = h - 1 - fy;
        }
        px = fx;
        py = fy;
    }
    let step = if sprite.bpp8 { 2u32 } else { 1u32 };
    let tile_index = if obj_1d {
        sprite.tile + (py / 8) * (w / 8) * step + (px / 8) * step
    } else {
        sprite.tile + (py / 8) * 32 + (px / 8) * step
    };
    let color_index = if sprite.bpp8 {
        let address = 0x10000 + (tile_index & 0x3FE) * 32 + (py % 8) * 8 + (px % 8);
        bus.vram[address as usize]
    } else {
        let address = 0x10000 + (tile_index & 0x3FF) * 32 + (py % 8) * 4 + (px % 8) / 2;
        let byte = bus.vram[address as usize];
        (byte >> (((px % 8) & 1) * 4)) & 0x0F
    };
    if color_index == 0 {
        return None;
    }
    let palette_index = if sprite.bpp8 {
        0x100 + color_index as usize
    } else {
        0x100 + sprite.palette_bank * 16 + color_index as usize
    };
    Some(u16::from_le_bytes([
        bus.palette[palette_index * 2],
        bus.palette[palette_index * 2 + 1],
    ]))
}

fn sprite_pixel_in(
    bus: &Bus,
    x: u32,
    y: u32,
    dispcnt: u16,
    sprites: &[LineSprite],
) -> Option<(u16, u16)> {
    let obj_1d = dispcnt & 0x0040 != 0;
    let mut best_priority = 5u16;
    let mut best_index = 256u16;
    let mut best_color = 0u16;
    for sprite in sprites {
        if sprite.window {
            continue;
        }
        if let Some(color) = sprite_color_at(bus, sprite, obj_1d, x, y)
            && (sprite.priority, sprite.index) < (best_priority, best_index)
        {
            best_priority = sprite.priority;
            best_index = sprite.index;
            best_color = color;
        }
    }
    if best_index == 256 {
        None
    } else {
        Some((best_priority, best_color))
    }
}

/// (x, y) 是否在任何 OBJ window sprite 的不透明 pixel 內。
fn obj_window_inside(bus: &Bus, x: u32, y: u32, dispcnt: u16, sprites: &[LineSprite]) -> bool {
    if sprites.is_empty() {
        return false;
    }
    let obj_1d = dispcnt & 0x0040 != 0;
    sprites
        .iter()
        .any(|sprite| sprite_color_at(bus, sprite, obj_1d, x, y).is_some())
}

fn io_u16(bus: &Bus, offset: usize) -> u16 {
    u16::from_le_bytes([bus.io[offset], bus.io[offset + 1]])
}

/// 真機 window 範圍判斷。高位 byte = X1/Y1（左上）、低位 byte = X2/Y2（右下）。
/// GBATEK：「X2>240 或 X1>X2 都當成 X2=240」，Y 軸同理（Y2=160）。
fn window_inside(h: u16, v: u16, x: u32, y: u32) -> bool {
    let mut x1 = ((h >> 8) & 0xFF) as u32;
    let mut x2 = (h & 0xFF) as u32;
    if x2 > 240 {
        x2 = 240;
    }
    if x1 > x2 {
        x2 = 240;
    }
    let mut y1 = ((v >> 8) & 0xFF) as u32;
    let mut y2 = (v & 0xFF) as u32;
    if y2 > 160 {
        y2 = 160;
    }
    if y1 > y2 {
        y2 = 160;
    }
    x1 = x1.min(240);
    y1 = y1.min(160);
    x1 <= x && x < x2 && y1 <= y && y < y2
}

fn window_mask(bus: &Bus, x: u32, y: u32, dispcnt: u16, window_sprites: &[LineSprite]) -> u16 {
    if dispcnt & 0xE000 == 0 {
        return 0x3F;
    }
    let winin = io_u16(bus, 0x48);
    let winout = io_u16(bus, 0x4A);
    // GBATEK: 暫存器順序：0x040 WIN0H、0x042 WIN1H、0x044 WIN0V、0x046 WIN1V。
    // WININ 低 6 bit = WIN0 內可見 layers、bit8-13 = WIN1 內；
    // WINOUT 低 6 bit = 兩個 window 外、bit8-13 = OBJ window 內。
    // 優先順序固定 WIN0 > WIN1 > OBJ window > 窗外（GBATEK Video/Windows；
    // mGBA 以 window priority 0/1/2/3 實作）。
    if dispcnt & 0x2000 != 0 && window_inside(io_u16(bus, 0x40), io_u16(bus, 0x44), x, y) {
        return winin & 0x3F;
    }
    if dispcnt & 0x4000 != 0 && window_inside(io_u16(bus, 0x42), io_u16(bus, 0x46), x, y) {
        return (winin >> 8) & 0x3F;
    }
    if dispcnt & 0x8000 != 0 && obj_window_inside(bus, x, y, dispcnt, window_sprites) {
        return (winout >> 8) & 0x3F;
    }
    winout & 0x3F
}

fn mix_rgb555(bottom: u16, top: u16, eva: u16, evb: u16) -> u16 {
    let br = (bottom & 0x1F) as u32;
    let bg = ((bottom >> 5) & 0x1F) as u32;
    let bb = ((bottom >> 10) & 0x1F) as u32;
    let tr = (top & 0x1F) as u32;
    let tg = ((top >> 5) & 0x1F) as u32;
    let tb = ((top >> 10) & 0x1F) as u32;
    let r = ((tr * eva as u32 + br * evb as u32) >> 4).min(31);
    let g = ((tg * eva as u32 + bg * evb as u32) >> 4).min(31);
    let b = ((tb * eva as u32 + bb * evb as u32) >> 4).min(31);
    (r | (g << 5) | (b << 10)) as u16
}

fn fade_rgb555(value: u16, amount: u16, fade_in: bool) -> u16 {
    let r = (value & 0x1F) as u32;
    let g = ((value >> 5) & 0x1F) as u32;
    let b = ((value >> 10) & 0x1F) as u32;
    let evy = (amount as u32).min(16);
    // GBATEK: BLDY - Brightness Increase: I + ((31 - I) * EVY) / 16；
    // Brightness Decrease: I - (I * EVY) / 16。
    let (r, g, b) = if fade_in {
        (
            r + (((31 - r) * evy) >> 4),
            g + (((31 - g) * evy) >> 4),
            b + (((31 - b) * evy) >> 4),
        )
    } else {
        (
            r - ((r * evy) >> 4),
            g - ((g * evy) >> 4),
            b - ((b * evy) >> 4),
        )
    };
    (r | (g << 5) | (b << 10)) as u16
}

fn write_rgb555(framebuffer: &mut [u8], pixel: usize, value: u16) {
    let r = (value & 0x1F) as u8;
    let g = ((value >> 5) & 0x1F) as u8;
    let b = ((value >> 10) & 0x1F) as u8;
    let out = pixel * 3;
    framebuffer[out] = (r << 3) | (r >> 2);
    framebuffer[out + 1] = (g << 3) | (g >> 2);
    framebuffer[out + 2] = (b << 3) | (b >> 2);
}

fn render_mode0(bus: &Bus, framebuffer: &mut [u8], y0: u32, y1: u32) {
    const TEXT_SIZES: [(u32, u32); 4] = [(32, 32), (64, 32), (32, 64), (64, 64)];
    const AFFINE_SIZES: [u32; 4] = [128, 256, 512, 1024];
    let dispcnt = bus.ppu.dispcnt;
    let mode = dispcnt & 0x7;
    let backdrop = u16::from_le_bytes([bus.palette[0], bus.palette[1]]);
    let blend_control = io_u16(bus, 0x50);
    // GBATEK: BLDCNT：bit6-7 是 2-bit 效果模式（0=none、1=alpha、2=變亮、3=變暗）。
    let effect = (blend_control >> 6) & 0x3;
    let second_targets = (blend_control >> 8) & 0x3F;
    let alpha = io_u16(bus, 0x52);
    let eva = (alpha & 0x1F).min(16);
    let evb = ((alpha >> 8) & 0x1F).min(16);
    let fade_amount = (io_u16(bus, 0x54) & 0x1F).min(16);
    let windows_enabled = dispcnt & 0xE000 != 0;
    for y in y0..y1 {
        let mut line_sprites = collect_line_sprites(bus, y, dispcnt);
        let window_sprites: Vec<LineSprite> =
            line_sprites.iter().copied().filter(|s| s.window).collect();
        line_sprites.retain(|s| !s.window);
        for x in 0..240u32 {
            let mask = if windows_enabled {
                window_mask(bus, x, y, dispcnt, &window_sprites)
            } else {
                0x3F
            };
            let mut best_priority = 5u16;
            let mut best_order = 4u16;
            let mut best_color = backdrop;
            let mut best_sprite = false;
            let mut second_priority = 5u16;
            let mut second_order = 5u16;
            let mut second_color = backdrop;
            let mut second_sprite = false;
            macro_rules! consider {
                ($priority:expr, $order:expr, $color:expr, $sprite:expr) => {{
                    let priority: u16 = $priority;
                    let order: u16 = $order;
                    let color: u16 = $color;
                    let sprite: bool = $sprite;
                    if (priority, order) < (best_priority, best_order) {
                        second_priority = best_priority;
                        second_order = best_order;
                        second_color = best_color;
                        second_sprite = best_sprite;
                        best_priority = priority;
                        best_order = order;
                        best_color = color;
                        best_sprite = sprite;
                    } else if (priority, order) < (second_priority, second_order) {
                        second_priority = priority;
                        second_order = order;
                        second_color = color;
                        second_sprite = sprite;
                    }
                }};
            }
            // GBATEK: Video/OBJ "Priority"：OBJ 與 BG 同 priority 時 OBJ 在上層，
            // 所以 OBJ 用 <= 比較（同 priority 直接搶贏 BG0-3）。
            macro_rules! consider_obj {
                ($priority:expr, $color:expr) => {{
                    let priority: u16 = $priority;
                    let color: u16 = $color;
                    if (priority, 0u16) <= (best_priority, best_order) {
                        second_priority = best_priority;
                        second_order = best_order;
                        second_color = best_color;
                        second_sprite = best_sprite;
                        best_priority = priority;
                        best_order = 0;
                        best_color = color;
                        best_sprite = true;
                    } else if (priority, 0u16) < (second_priority, second_order) {
                        second_priority = priority;
                        second_order = 0;
                        second_color = color;
                        second_sprite = true;
                    }
                }};
            }
            for bg in 0..4u16 {
                if dispcnt & (1 << (8 + bg)) == 0 || mask & (1 << bg) == 0 {
                    continue;
                }
                let cnt = io_u16(bus, 0x008 + bg as usize * 2);
                let priority = cnt & 0x3;
                let mosaic = if cnt & 0x40 != 0 {
                    ((io_u16(bus, 0x4C) & 0xF) + 1) as u32
                } else {
                    1
                };
                let mx = x - x % mosaic;
                let my = y - y % mosaic;
                let affine = (mode == 1 && bg == 2) || (mode == 2 && bg >= 2);
                if affine {
                    let char_base = ((cnt >> 2) & 0x3) as u32 * 0x4000;
                    let screen_base = ((cnt >> 8) & 0x1F) as u32 * 0x800;
                    let size = AFFINE_SIZES[((cnt >> 14) & 0x3) as usize];
                    let wrap = cnt & 0x2000 != 0;
                    let base = 0x020 + (bg as usize - 2) * 0x10;
                    let read_s16 = |offset: usize| -> i32 {
                        i16::from_le_bytes([bus.io[offset], bus.io[offset + 1]]) as i32
                    };
                    let pa = read_s16(base) as i64;
                    let pb = read_s16(base + 2) as i64;
                    let pc = read_s16(base + 4) as i64;
                    let pd = read_s16(base + 6) as i64;
                    let ref_x = i32::from_le_bytes([
                        bus.io[base + 8],
                        bus.io[base + 9],
                        bus.io[base + 10],
                        bus.io[base + 11],
                    ]) as i64;
                    let ref_y = i32::from_le_bytes([
                        bus.io[base + 12],
                        bus.io[base + 13],
                        bus.io[base + 14],
                        bus.io[base + 15],
                    ]) as i64;
                    let tex_x = (ref_x + mx as i64 * pa + my as i64 * pb) >> 8;
                    let tex_y = (ref_y + mx as i64 * pc + my as i64 * pd) >> 8;
                    let (sx, sy) = if wrap {
                        (
                            tex_x.rem_euclid(size as i64) as u32,
                            tex_y.rem_euclid(size as i64) as u32,
                        )
                    } else {
                        if tex_x < 0 || tex_y < 0 || tex_x >= size as i64 || tex_y >= size as i64 {
                            continue;
                        }
                        (tex_x as u32, tex_y as u32)
                    };
                    // GBATEK: GBA LCD Video Controller - VRAM（BG VRAM 為前 64 KiB）
                    let map = (screen_base as usize + ((sy / 8) * (size / 8) + (sx / 8)) as usize)
                        & 0xFFFF;
                    let tile = bus.vram[map] as usize;
                    let address =
                        char_base as usize + tile * 64 + ((sy % 8) * 8 + (sx % 8)) as usize;
                    let color_index = if address < 0x10000 {
                        bus.vram[address] as usize
                    } else {
                        0
                    };
                    if color_index == 0 {
                        continue;
                    }
                    let color = u16::from_le_bytes([
                        bus.palette[color_index * 2],
                        bus.palette[color_index * 2 + 1],
                    ]);
                    consider!(priority, bg, color, false);
                    continue;
                }
                let char_base = ((cnt >> 2) & 0x3) as u32 * 0x4000;
                let screen_base = ((cnt >> 8) & 0x1F) as u32 * 0x800;
                let size = ((cnt >> 14) & 0x3) as usize;
                let (tiles_x, tiles_y) = TEXT_SIZES[size];
                let width_px = tiles_x * 8;
                let height_px = tiles_y * 8;
                let hofs = io_u16(bus, 0x010 + bg as usize * 4) as u32;
                let vofs = io_u16(bus, 0x012 + bg as usize * 4) as u32;
                let sx = (mx + hofs) % width_px;
                let sy = (my + vofs) % height_px;
                let tx = sx / 8;
                let ty = sy / 8;
                let blocks = tiles_x / 32;
                let block = (tx / 32) + (ty / 32) * blocks;
                let map_offset = block * 0x800 + ((ty % 32) * 32 + (tx % 32)) * 2;
                // GBATEK: GBA LCD Video Controller - VRAM（BG map 回繞於 64 KiB 內，tile 越界回傳透明）
                let map = (screen_base as usize + map_offset as usize) & 0xFFFF;
                let tile = u16::from_le_bytes([bus.vram[map], bus.vram[map + 1]]);
                let mut px = sx % 8;
                let mut py = sy % 8;
                let tile_index = (tile & 0x3FF) as usize;
                let color_index = if cnt & 0x0080 != 0 {
                    if tile & 0x0400 != 0 {
                        px = 7 - px;
                    }
                    if tile & 0x0800 != 0 {
                        py = 7 - py;
                    }
                    let address = char_base as usize + tile_index * 64 + (py * 8 + px) as usize;
                    if address < 0x10000 {
                        bus.vram[address]
                    } else {
                        0
                    }
                } else {
                    if tile & 0x0400 != 0 {
                        px = 7 - px;
                    }
                    if tile & 0x0800 != 0 {
                        py = 7 - py;
                    }
                    let address = char_base as usize + tile_index * 32 + (py * 4 + px / 2) as usize;
                    if address < 0x10000 {
                        let byte = bus.vram[address];
                        (byte >> ((px & 1) * 4)) & 0x0F
                    } else {
                        0
                    }
                };
                if color_index == 0 {
                    continue;
                }
                let palette_index = if cnt & 0x0080 != 0 {
                    color_index as usize
                } else {
                    (((tile >> 12) & 0xF) as usize) * 16 + color_index as usize
                };
                let color = u16::from_le_bytes([
                    bus.palette[palette_index * 2],
                    bus.palette[palette_index * 2 + 1],
                ]);
                consider!(priority, bg, color, false);
            }
            if mask & 0x10 != 0
                && let Some((sprite_priority, sprite_color)) =
                    sprite_pixel_in(bus, x, y, dispcnt, &line_sprites)
            {
                consider_obj!(sprite_priority, sprite_color);
            }
            let mut value = if best_priority == 5 {
                backdrop
            } else {
                best_color
            };
            if mask & 0x20 != 0 && best_priority != 5 {
                let target = if best_sprite {
                    0x10
                } else {
                    1u16 << best_order
                };
                if effect == 1 && blend_control & target != 0 {
                    if second_priority != 5 {
                        let second_target = if second_sprite {
                            0x10
                        } else {
                            1u16 << second_order
                        };
                        if second_targets & second_target != 0 {
                            value = mix_rgb555(second_color, value, eva, evb);
                        } else if second_targets & 0x20 != 0 {
                            value = mix_rgb555(backdrop, value, eva, evb);
                        }
                    } else if second_targets & 0x20 != 0 {
                        value = mix_rgb555(backdrop, value, eva, evb);
                    }
                } else if (effect == 2 || effect == 3) && blend_control & target != 0 {
                    value = fade_rgb555(value, fade_amount, effect == 2);
                }
            }
            write_rgb555(framebuffer, (y * 240 + x) as usize, value);
        }
    }
}

/// BG Mode 3/4/5：bitmap 以 BG2 實作，再疊 OBJ 與 alpha/fade/window。
///
/// GBATEK: mode 4 的 index 0 透明；mode 5 只有 160x128；OBJ 與 BG 同
/// priority 時 OBJ 在上層（Video/OBJ "Priority"）。
fn render_bitmap_mode(bus: &Bus, framebuffer: &mut [u8], mode: u32, y0: u32, y1: u32) {
    let dispcnt = bus.ppu.dispcnt;
    if dispcnt & 0x80 != 0 {
        let start = (y0 * 240 * 3) as usize;
        let end = (y1 * 240 * 3) as usize;
        framebuffer[start..end].fill(0xFF);
        return;
    }
    let page = if dispcnt & 0x10 != 0 { 0xA000 } else { 0 };
    let bg_priority = io_u16(bus, 0x00A) & 0x3;
    let blend_control = io_u16(bus, 0x050);
    let effect = (blend_control >> 6) & 0x3;
    let second_targets = (blend_control >> 8) & 0x3F;
    let alpha = io_u16(bus, 0x052);
    let eva = (alpha & 0x1F).min(16);
    let evb = ((alpha >> 8) & 0x1F).min(16);
    let fade_amount = (io_u16(bus, 0x054) & 0x1F).min(16);
    let backdrop = u16::from_le_bytes([bus.palette[0], bus.palette[1]]);
    let targets = blend_control & 0x3F;
    let bg2_on = dispcnt & 0x0400 != 0;
    let obj_on = dispcnt & 0x1000 != 0;
    let windows_enabled = dispcnt & 0xE000 != 0;
    let bg_target = 1u16 << 2;
    let obj_target = 0x10u16;
    for y in y0..y1 {
        let mut line_sprites = if obj_on {
            collect_line_sprites(bus, y, dispcnt)
        } else {
            Vec::new()
        };
        let window_sprites: Vec<LineSprite> =
            line_sprites.iter().copied().filter(|s| s.window).collect();
        line_sprites.retain(|s| !s.window);
        for x in 0..240u32 {
            let mask = if windows_enabled {
                window_mask(bus, x, y, dispcnt, &window_sprites)
            } else {
                0x3F
            };
            let bg_value: Option<u16> = if !bg2_on || mask & 0x04 == 0 {
                None
            } else if mode == 4 {
                let index = bus.vram[(page + y * 240 + x) as usize] as usize;
                if index == 0 {
                    None
                } else {
                    Some(u16::from_le_bytes([
                        bus.palette[index * 2],
                        bus.palette[index * 2 + 1],
                    ]))
                }
            } else if mode == 5 {
                if x >= 160 || y >= 128 {
                    None
                } else {
                    let address = (page + (y * 160 + x) * 2) as usize;
                    Some(u16::from_le_bytes([
                        bus.vram[address],
                        bus.vram[address + 1],
                    ]))
                }
            } else {
                let address = ((y * 240 + x) * 2) as usize;
                Some(u16::from_le_bytes([
                    bus.vram[address],
                    bus.vram[address + 1],
                ]))
            };
            let sprite = if mask & 0x10 != 0 {
                sprite_pixel_in(bus, x, y, dispcnt, &line_sprites)
            } else {
                None
            };
            let (value, top_target, bottom, bottom_target) = match (sprite, bg_value) {
                (Some((priority, color)), Some(bg)) if priority <= bg_priority => {
                    (color, obj_target, Some(bg), bg_target)
                }
                (Some((_priority, color)), Some(bg)) => (bg, bg_target, Some(color), obj_target),
                (Some((_priority, color)), None) => (color, obj_target, None, 0),
                (None, Some(bg)) => (bg, bg_target, None, 0),
                (None, None) => (backdrop, 0, None, 0),
            };
            let mut value = value;
            if top_target != 0 && targets & top_target != 0 {
                if effect == 1 {
                    if let Some(bottom) = bottom {
                        if second_targets & bottom_target != 0 {
                            value = mix_rgb555(bottom, value, eva, evb);
                        } else if second_targets & 0x20 != 0 {
                            value = mix_rgb555(backdrop, value, eva, evb);
                        }
                    } else if second_targets & 0x20 != 0 {
                        value = mix_rgb555(backdrop, value, eva, evb);
                    }
                } else if effect == 2 || effect == 3 {
                    value = fade_rgb555(value, fade_amount, effect == 2);
                }
            }
            write_rgb555(framebuffer, (y * 240 + x) as usize, value);
        }
    }
}

/// 繪製 scanline `y0..y1`；每次 frame 的 HBlank 事件逐線呼叫，
/// 讓 mid-frame 的 DISPCNT/BGxCNT/OAM 變更即時反映（與 Python 行為一致）。
pub(crate) fn render_scanlines(bus: &Bus, framebuffer: &mut [u8], y0: u32, y1: u32) {
    let mode = bus.ppu.dispcnt & 0x7;
    // GBATEK: DISPCNT bit7：force blank 時 LCD 顯示白色，優先於任何 BG／OBJ。
    // 必須在 mode dispatch 之前處理，否則 Mode 0 會用 backdrop／BG 畫黑。
    if bus.ppu.dispcnt & 0x80 != 0 {
        let start = (y0 * 240 * 3) as usize;
        let end = (y1 * 240 * 3) as usize;
        framebuffer[start..end].fill(0xFF);
        return;
    }
    if (3..=5).contains(&mode) {
        render_bitmap_mode(bus, framebuffer, mode as u32, y0, y1);
    } else if mode <= 2 {
        render_mode0(bus, framebuffer, y0, y1);
    } else {
        let start = (y0 * 240 * 3) as usize;
        let end = (y1 * 240 * 3) as usize;
        framebuffer[start..end].fill(0);
    }
}
