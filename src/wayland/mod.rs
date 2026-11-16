//! Wayland support for ZiqaKernel
//!
//! A real (minimal) Wayland wire server lives in [`server`]. It binds
//! `/run/wayland-0`, speaks the core protocol plus xdg-shell 1, accepts
//! `wl_shm` pools backed by memfd objects, and presents buffers through the
//! existing kernel compositor. It never owns the framebuffer.
//!
//! The display stack must still obey `gui/LIVE_PATH.md`: the kernel
//! compositor (or Orbital/You Shell) owns the scanout, and the Wayland server
//! only forwards pixels over the compositor IPC channel.

use alloc::string::String;
use alloc::vec::Vec;

/// Wayland display socket path.
pub const WAYLAND_DISPLAY: &str = server::WAYLAND_DISPLAY;

/// Early boot initialization: create the runtime directory.
pub fn init() {
    crate::klog!(crate::klog::Level::Info, "Wayland support initialized");
    let _ = crate::fs::vfs::VFS.write().mkdir("/run");
}

/// Start the in-kernel Wayland server kthread. Call after the display stack
/// and compositor IPC channel are initialized.
pub fn spawn_server() {
    server::spawn_server();
}

/// Historical compatibility shim. New code should call [`spawn_server`].
pub struct WaylandCompositor {
    pub display_name: String,
    pub clients: Vec<u64>,
}

impl WaylandCompositor {
    pub fn new() -> Self {
        Self {
            display_name: String::from("wayland-0"),
            clients: Vec::new(),
        }
    }
}

impl Default for WaylandCompositor {
    fn default() -> Self {
        Self::new()
    }
}

pub mod compositor;
pub mod server;
pub mod wire;

pub use compositor::MinimalWaylandCompositor;
