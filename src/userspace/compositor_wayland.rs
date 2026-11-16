//! Legacy "Wayland-like" forwarder, now reframed as a ZDP/scene compatibility shim.
//!
//! Ziqa does **not** implement libwayland, wl_display, wl_shm pools, xdg-shell,
//! wl_seat protocol objects, DMA-BUF protocol, or X11/Hyprland/GNOME/KDE
//! compatibility. Those require a full Linux uAPI graphics/input stack.
//!
//! What the kernel transport layer **does** provide (verified end to end by
//! `userspace/zdp_demo.c` under `scripts/zdp-smoke.sh`): AF_UNIX stream
//! `socketpair`, pathname `bind`/`listen`/`connect`/`accept` with `sun_path`,
//! byte-stream `read`/`write` over those sockets, and `poll()` readiness that
//! reflects actual socket buffers. A Wayland path still needs descriptor
//! passing (`sendmsg`/`recvmsg` with `SCM_RIGHTS`, which requires fd objects
//! that can be relocated between process fd tables), Wayland object dispatch
//! (wl_shm/xdg-shell/wl_seat), and the Linux graphics/input APIs
//! Hyprland/GNOME/KDE require.
//!
//! Ziqa-native experiments use framed `zdp:` scheme sessions and compositor IPC.
//! ZDP supports copied SHM pixels, damage, and post-present acknowledgements.
//!
//! This module keeps a minimal IPC forwarder for legacy channel-2 experiments.
#![allow(dead_code)]

use crate::ipc;
use crate::process::Pid;
use alloc::sync::Arc;

/// Legacy channel-2 forwarder. Prefer `zdp:session` for new clients.
pub fn run() -> Result<(), &'static str> {
    ipc::register_channel(2, Arc::new(ipc::Channel::new()));
    const KERNEL_CHAN: u32 = 3;
    loop {
        match ipc::recv(2) {
            Ok(msg) => {
                let _ = ipc::send(KERNEL_CHAN, Pid(0), &msg.data[..msg.len]);
            }
            Err(_) => {
                crate::process::scheduler::yield_now();
            }
        }
    }
}

/// Retained for compatibility with older experiments.
#[derive(Debug)]
pub enum Message {
    CreateSurface {
        width: u32,
        height: u32,
    },
    CreateBuffer {
        surface_id: u32,
        size: usize,
    },
    Damage {
        rects: alloc::vec::Vec<(u32, u32, u32, u32)>,
    },
    Commit,
}
