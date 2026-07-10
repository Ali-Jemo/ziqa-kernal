//! Native Ziqa GUI / compositor ABI wrappers.
//!
//! Uses a single `ZIQA_GUI_CALL` syscall with opcodes, not per-window syscalls.
//! Opcodes match `src/ipc/gui.rs::OpCode` in the kernel.

use crate::error::Result;
use crate::{nr, syscall};

/// GUI protocol opcodes — match `src/ipc/gui.rs::OpCode`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuiOp {
    Connect = 1,
    CreateSurface = 2,
    Flush = 3,
    Input = 4,
    BufferAttach = 5,
    SetPosition = 6,
    RegisterEventChannel = 7,
    Resize = 8,
    DestroySurface = 9,
    LowerSurface = 10,
    FocusNotify = 11,
    SetWindowKind = 12,
    SetCursorShape = 13,
}

impl GuiOp {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Send a GUI protocol message to the compositor via the native syscall.
///
/// The kernel copies `msg` from userspace, prepends `op`, and forwards the
/// message to the compositor's IPC channel.  Returns 0 on success.
///
/// Messages larger than 255 bytes are rejected with EINVAL.
#[inline]
pub fn call(op: GuiOp, msg: &[u8]) -> Result<()> {
    syscall::checked3(
        nr::ziqa::GUI_CALL,
        op as usize,
        msg.as_ptr() as usize,
        msg.len(),
    )?;
    Ok(())
}
