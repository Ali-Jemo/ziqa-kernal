use crate::abi::AbiError;
use crate::scheme::{Scheme, SchemeResult};
use crate::sync::wait_queue::WaitQueue;
use spin::Mutex;
/// Maximum number of PS/2 devices (keyboard + mouse)
const SERIO_DEVICES: usize = 2;

/// Input queue for each device (keyboard=0, mouse=1)
static INPUT_QUEUES: [WaitQueue<u8>; SERIO_DEVICES] = [WaitQueue::new(), WaitQueue::new()];

/// Maximum queue size per device
const MAX_QUEUE_SIZE: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleKind {
    Device(usize),
    SchemeRoot,
}

#[derive(Clone, Copy)]
struct Handle {
    owner: crate::process::Pid,
    kind: HandleKind,
}

/// Serio scheme handle map
type HandleMap = alloc::collections::BTreeMap<usize, Handle>;

static HANDLES: Mutex<HandleMap> = Mutex::new(alloc::collections::BTreeMap::new());
static NEXT_HANDLE: Mutex<usize> = Mutex::new(1);

pub struct SerioScheme;

impl SerioScheme {
    pub const fn new() -> Self {
        Self
    }

    /// Called from interrupt handlers to push input data
    /// index: 0 = keyboard, 1 = mouse
    pub fn input(index: usize, data: u8) {
        if index >= SERIO_DEVICES {
            return;
        }

        let queue = &INPUT_QUEUES[index];
        if queue.len() < MAX_QUEUE_SIZE {
            queue.send(data);
        }
    }
}

impl Scheme for SerioScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        let kind = if path.is_empty() || path == "/" {
            HandleKind::SchemeRoot
        } else if let Ok(idx) = path.parse::<usize>() {
            if idx < SERIO_DEVICES {
                HandleKind::Device(idx)
            } else {
                return Err(AbiError::Other("InvalidPath"));
            }
        } else {
            return Err(AbiError::Other("InvalidPath"));
        };

        let owner = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let mut handles = HANDLES.lock();
        let mut next_handle = NEXT_HANDLE.lock();
        let handle = *next_handle;
        *next_handle += 1;
        handles.insert(handle, Handle { owner, kind });
        Ok(handle)
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let cur = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let handle = {
            let handles = HANDLES.lock();
            *handles
                .get(&id)
                .ok_or(AbiError::Other("BadFileDescriptor"))?
        };
        if handle.owner != cur && cur.0 != 0 {
            return Err(AbiError::PermissionDenied);
        }

        let HandleKind::Device(index) = handle.kind else {
            return Err(AbiError::Other("InvalidPath"));
        };

        if buf.is_empty() {
            return Ok(0);
        }

        let queue = &INPUT_QUEUES[index];
        let mut bytes_read = 0;

        // Non-blocking read: return what's available
        while bytes_read < buf.len() {
            if let Some(byte) = queue.receive_nonblocking() {
                buf[bytes_read] = byte;
                bytes_read += 1;
            } else {
                break;
            }
        }

        if bytes_read == 0 {
            // No data available - return EAGAIN equivalent
            return Err(AbiError::Other("Again"));
        }

        Ok(bytes_read)
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        // Device-level operation: bytes here reach raw PS/2 command ports
        // (mouse_write writes 0x60/0x64) or the shared input stream. Gate on
        // DeviceIo, matching `irq:`; an owner check alone is not authority.
        let has_cap = crate::process::scheduler::with_current_task(|proc| {
            proc.capabilities.has_permission(
                crate::capability::ResourceKind::DeviceIo,
                false,
                false,
            )
        })
        .unwrap_or(false);
        if !has_cap {
            return Err(AbiError::PermissionDenied);
        }

        let cur = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let handle = {
            let handles = HANDLES.lock();
            *handles
                .get(&id)
                .ok_or(AbiError::Other("BadFileDescriptor"))?
        };
        if handle.owner != cur && cur.0 != 0 {
            return Err(AbiError::PermissionDenied);
        }

        match handle.kind {
            HandleKind::Device(index) => {
                // Write to device (e.g., send commands to keyboard/mouse)
                // For now, just delegate to existing drivers
                for &byte in buf {
                    if index == 0 {
                        // Keyboard: push raw byte for userspace driver
                        crate::drivers::keyboard::push_raw_byte(byte);
                    } else if index == 1 {
                        // Mouse: send command byte
                        crate::drivers::ps2_mouse::mouse_write(byte);
                    }
                }
                Ok(buf.len())
            }
            HandleKind::SchemeRoot => Err(AbiError::Other("InvalidPath")),
        }
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        let cur = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let mut handles = HANDLES.lock();
        if let Some(h) = handles.get(&id) {
            if h.owner != cur && cur.0 != 0 {
                return Err(AbiError::PermissionDenied);
            }
        }
        handles.remove(&id);
        Ok(())
    }
}

/// Initialize the serio scheme and register it
pub fn init() {
    let mut registry = crate::scheme::SCHEME_REGISTRY.lock();
    registry.register("serio", alloc::boxed::Box::new(SerioScheme::new()));
}
