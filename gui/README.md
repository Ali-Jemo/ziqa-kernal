# ZiqaKernel graphical paths

The repository has several distinct display paths; their features and runtime
results are not interchangeable:

- **YOU Shell:** Rust UI in `you-shell-core`, with the kernel adapter in
  `src/you_shell_checkpoint.rs`, selected by `you-shell-checkpoint`.
- **Orbital:** the Redox-derived compositor under `orbital-master`. `make run-gui`
  builds and starts this path, not YOU Shell. See
  [Orbital integration](orbital-master/ZIQA_INTEGRATION.md).
- **Kernel compositor:** `src/userspace/compositor.rs` handles shared-memory
  surfaces and legacy channel-3 IPC when its display path is selected.
- **Weston:** experimental Linux-userspace DRM/Wayland bring-up, separate
  from the three paths above. See the local `third_party/WAYLAND.md` when
  that file is available.

See [GUI live paths](LIVE_PATH.md) for feature gates and the distinction
between implementation, historical experiments, and a usable desktop. Omarchy
and Hyprland are bring-up targets; a working Omarchy desktop is not established
by the existence of Linux ABI or DRM code.
