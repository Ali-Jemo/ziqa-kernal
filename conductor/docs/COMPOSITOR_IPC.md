# Compositor IPC Protocol

The kernel compositor manages graphical surfaces for userspace clients. Two transports exist:

1. **Legacy channel-3 IPC** (`src/ipc/gui.rs`, `userspace/compositor.rs`) — used by the in-kernel compositor in non-orbital builds.
2. **ZDP display protocol** (`src/ipc/zdp.rs`, `src/scheme/display.rs`) — newer session-scoped protocol exposed as the `zdp` / `ziqa_display` schemes; see "ZDP" below.

## Legacy Channel-3 Protocol

Messages are sent as raw bytes: `[opcode_byte][payload_bytes]` (packed `#[repr(C)]` structs, `crate::ipc::Message`, max 256 bytes).

## OpCodes

Source of truth: `OpCode` enum in `src/ipc/gui.rs`.

|OpCode|Payload struct|Direction|Description|
|---|---|---|---|
|1|`ConnectMsg { pid: u64 }`|C→S|Client connects to compositor.|
|2|`CreateSurfaceMsg { surface_id: u32, width: u32, height: u32 }`|C→S|Request surface creation.|
|3|`FlushMsg { surface_id: u32, x, y, width, height }`|C→S|Mark surface dirty region for repaint.|
|4|`InputMsg { kind: u8, code: u32, x: i32, y: i32 }`|S→C|Input event forwarded to client (`kind`: 1=Key, 2=Mouse; `x`/`y` are signed).|
|5|`BufferAttachMsg { surface_id: u32, shm_id: u32, width: u32, height: u32 }`|C→S|Attach SHM buffer to surface.|
|6|`SetPositionMsg { surface_id: u32, x: i32, y: i32 }`|C→S|Set surface position on screen.|
|7|`RegisterEventChannelMsg { surface_id: u32, event_channel_id: u32 }`|C→S|Register a per-surface event channel.|
|8|`ResizeMsg { surface_id: u32, width: u32, height: u32 }`|C→S|Request surface resize; client must re-allocate SHM and re-attach.|
|9|`DestroySurfaceMsg { surface_id: u32 }`|C→S|Client-initiated surface destruction.|
|10|`LowerSurfaceMsg { surface_id: u32 }`|C→S|Move surface one step down in z-order.|
|11|`FocusNotifyMsg { focused_id: u32 }`|S→C|Focus change notification (`0` = nothing focused).|
|12|`SetWindowKindMsg { surface_id: u32, kind: u8 }`|C→S|Window kind: 0=Floating, 1=Tiled, 2=Dialog, 3=Popup.|
|13|`SetCursorShapeMsg { surface_id: u32, shape: u8 }`|C→S|Cursor shape: 0=Default, 1=Text, 2=Hidden.|

## Input Forwarding (Channel 4)

The compositor broadcasts input events to channel ID 4. Clients can poll this channel to receive keyboard (`kind=1`) and mouse (`kind=2`) events.

## ZDP Display Protocol

`src/ipc/zdp.rs` + `src/scheme/display.rs` implement a session-scoped display protocol on top of the `zdp`/`ziqa_display` schemes:

- **Wire format:** 16-byte little-endian header `{ magic: "ZDP1", version: 1, kind: u16, len: u32, seq: u32 }` followed by a typed LE payload. Fifteen payload types cover Hello/caps negotiation, surface create/damage/commit, `BufferLease` attach (validated via `SHM.validate_surface` before a `BufferAttach` is sent to the compositor), `PresentAck` gating (acked only after `note_frame_presented()` records real framebuffer output), and seat events (key/pointer/focus, per-surface 32-event quota, global 256 cap).
- **Security:** `open` requires the `IpcChannel` write capability; all ops pass an owner check; client SHM is copied into compositor-owned storage — client frames are never retained.
- **Smoke test:** `userspace/zdp_demo.c` exercises open→Hello→caps→SHM→surface→lease→damage→commit→PresentAck→seat-poll→destroy plus AF_UNIX socket probes; `scripts/zdp-smoke.sh` drives it.

## Runtime Demos

`nwm-test` is the shell-facing smoke test for the native window manager path. It draws the text-mode desktop into VGA memory and mirrors changed cells into the active linear framebuffer before flushing the framebuffer driver. That keeps the demo visible in QEMU GTK even when the hardware path is BGA/LFB instead of a pure text console.

The demo is intentionally foreground-driven: its frame pacing uses kernel uptime polling instead of sleeping PID 0, so it does not block the shell scheduler handoff or hide the prompt after the demo exits.
