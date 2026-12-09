"""固定形狀的 RGB888 framebuffer。

規格 5.5：``VideoView.read_frame()`` 固定回傳 ``240 * 160 * 3`` bytes，
row-major、scanline 0 在前。
"""

# GBATEK: LCD I/O Display Control - 240x160 LCD（host 端固定 RGB888 輸出格式）
from __future__ import annotations

WIDTH = 240
HEIGHT = 160
BYTES_PER_PIXEL = 3
FRAME_SIZE = WIDTH * HEIGHT * BYTES_PER_PIXEL
SCANLINE_SIZE = WIDTH * BYTES_PER_PIXEL


def slice_scanline(frame: bytes | bytearray, line: int) -> bytes:
    """從 RGB888 framebuffer 切出單一 scanline（0–159）。"""

    if not 0 <= line < HEIGHT:
        raise ValueError(f"scanline 必須在 0-{HEIGHT - 1}，得到 {line}")
    start = line * SCANLINE_SIZE
    return bytes(frame[start : start + SCANLINE_SIZE])


def frame_bytes_to_array(frame: bytes):
    """將 RGB888 bytes 轉為獨立的 ``(160, 240, 3)`` ``uint8`` numpy array。"""

    try:
        import numpy as np
    except ImportError as exc:  # pragma: no cover - 開發環境有 numpy
        raise ImportError("read_frame_array() 需要 numpy") from exc
    return np.frombuffer(frame, dtype=np.uint8).reshape((HEIGHT, WIDTH, 3)).copy()


class Framebuffer:
    def __init__(self) -> None:
        self._data = bytearray(FRAME_SIZE)

    def clear(self) -> None:
        self._data[:] = bytes(FRAME_SIZE)

    def read_frame(self, *, copy: bool = True) -> bytes:
        # bytes 本身不可變；copy 參數目前不改變語意（保留 API 相容性）。
        del copy
        return bytes(self._data)

    def read_scanline(self, line: int) -> bytes:
        return slice_scanline(self._data, line)

    def write_rgb888(self, data: bytes) -> None:
        if len(data) != FRAME_SIZE:
            raise ValueError(f"framebuffer 必須是 {FRAME_SIZE} bytes，得到 {len(data)}")
        self._data[:] = data


__all__ = [
    "WIDTH",
    "HEIGHT",
    "BYTES_PER_PIXEL",
    "FRAME_SIZE",
    "SCANLINE_SIZE",
    "Framebuffer",
    "frame_bytes_to_array",
    "slice_scanline",
]
