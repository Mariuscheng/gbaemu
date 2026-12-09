"""gbaemu —— Python 參考實作 + Rust 原生核心的 GBA 模擬器與 RL 介面。

權威規格見 ``docs/spec/SPEC.md``，Python API 參考見 ``docs/API.md``。
"""

from __future__ import annotations

from .api_types import (
    ActionSpec,
    AudioMode,
    BootMode,
    Button,
    CPUState,
    EmulatorConfig,
    EmulatorEvent,
    EventKind,
    FrameResult,
    GBAEnvConfig,
    MemoryRange,
    MemoryRegionInfo,
    MemoryRegionKind,
    ObservationConfig,
    SaveType,
    StepResult,
    TimingMode,
    VideoMode,
)
from .emulator import Emulator
from .errors import (
    BiosChecksumError,
    BiosMissingError,
    BreakpointError,
    GbaEmuError,
    HleUnsupportedSwiError,
    InvalidConfigError,
    ReadOnlyMemoryError,
    RomInvalidError,
    SnapshotConfigMismatchError,
    SnapshotCorruptError,
    SnapshotError,
    SnapshotRomMismatchError,
    SnapshotVersionError,
    UnsupportedSaveTypeError,
)
from .native import NativeEmulator, open_emulator
from .rl.wrappers import GbaApp

__version__ = "0.1.0"
__version_info__ = (0, 1, 0)

__all__ = [
    "__version__",
    "__version_info__",
    "Emulator",
    "NativeEmulator",
    "open_emulator",
    "GbaApp",
    "EmulatorConfig",
    "StepResult",
    "FrameResult",
    "EmulatorEvent",
    "EventKind",
    "CPUState",
    "MemoryRegionInfo",
    "MemoryRegionKind",
    "MemoryRange",
    "ObservationConfig",
    "ActionSpec",
    "GBAEnvConfig",
    "TimingMode",
    "VideoMode",
    "AudioMode",
    "BootMode",
    "SaveType",
    "Button",
    "GbaEmuError",
    "InvalidConfigError",
    "RomInvalidError",
    "BiosMissingError",
    "BiosChecksumError",
    "UnsupportedSaveTypeError",
    "HleUnsupportedSwiError",
    "ReadOnlyMemoryError",
    "BreakpointError",
    "SnapshotError",
    "SnapshotCorruptError",
    "SnapshotVersionError",
    "SnapshotRomMismatchError",
    "SnapshotConfigMismatchError",
]
