//! Compatibility wrapper for the old Wayland stub.
//!
//! The real implementation is [`super::server`]. `MinimalWaylandCompositor`
//! remains only so out-of-tree callers of the feature still link; it starts
//! the wire server instead of running the old busy loop.

pub struct MinimalWaylandCompositor;

impl MinimalWaylandCompositor {
    pub fn new() -> Self {
        Self
    }

    /// Spawn the real server kthread. Returns immediately; the caller should
    /// keep its own thread/process alive if it needs to observe shutdown.
    pub fn run(&mut self) {
        crate::wayland::server::spawn_server();
    }
}

impl Default for MinimalWaylandCompositor {
    fn default() -> Self {
        Self
    }
}
