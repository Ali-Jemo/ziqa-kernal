pub mod gui;
/// Anonymous shared-memory file objects backing the Linux `memfd_create`
/// syscall and Wayland `wl_shm` pools.
pub mod memfd;
/// Inter-Process Communication (IPC) for ZiqaKernel
///
/// Simple synchronous message-passing channels.
/// Each channel has a fixed-size ring buffer; no heap allocation required.
pub mod shm;
pub mod signal;
pub mod zdp;

use crate::process::Pid;
use crate::sync::WaitCondition;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};
use spin::{Mutex, RwLock};

/// Maximum bytes in a single IPC message
pub const MSG_MAX: usize = 256;
/// Ring buffer capacity (number of messages)
const RING_CAP: usize = 16;
/// Maximum number of channels in the global table
const MAX_CHANNELS: usize = 32;

/// A single IPC message
#[derive(Clone, Copy)]
pub struct Message {
    pub sender: Pid,
    pub len: usize,
    pub data: [u8; MSG_MAX],
}

impl Message {
    pub fn new(sender: Pid, data: &[u8]) -> Self {
        let len = data.len().min(MSG_MAX);
        let mut buf = [0u8; MSG_MAX];
        buf[..len].copy_from_slice(&data[..len]);
        Self {
            sender,
            len,
            data: buf,
        }
    }
}

/// IPC error
#[derive(Debug)]
pub enum IpcError {
    Full,
    Empty,
    InvalidChannel,
}

/// Internal state of a channel
struct ChannelInner {
    ring: [Option<Message>; RING_CAP],
    head: usize,
    tail: usize,
}

pub struct Channel {
    inner: Mutex<ChannelInner>,
    /// Open `PipeWrite` fds across all processes. Read returns EOF only when
    /// this hits zero and the ring is empty (Linux pipe semantics).
    writers: AtomicUsize,
    readers: AtomicUsize,
    read_wait: WaitCondition,
}

impl Channel {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ChannelInner {
                ring: [None; RING_CAP],
                head: 0,
                tail: 0,
            }),
            writers: AtomicUsize::new(0),
            readers: AtomicUsize::new(0),
            read_wait: WaitCondition::new(),
        }
    }

    pub fn add_writer(&self) {
        self.writers.fetch_add(1, Ordering::SeqCst);
    }

    pub fn add_reader(&self) {
        self.readers.fetch_add(1, Ordering::SeqCst);
    }

    pub fn drop_writer(&self) {
        let prev = self.writers.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            // Last writer gone: wake blocked readers so they observe EOF.
            self.read_wait.notify();
        }
    }

    pub fn drop_reader(&self) {
        let _ = self.readers.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn writer_count(&self) -> usize {
        self.writers.load(Ordering::SeqCst)
    }

    pub fn send(&self, msg: Message) -> Result<(), IpcError> {
        let mut inner = self.inner.lock();
        let next_head = (inner.head + 1) % RING_CAP;
        if next_head == inner.tail {
            return Err(IpcError::Full);
        }
        let head = inner.head;
        inner.ring[head] = Some(msg);
        inner.head = next_head;
        drop(inner);
        self.read_wait.notify();
        Ok(())
    }

    pub fn recv(&self) -> Result<Message, IpcError> {
        let mut inner = self.inner.lock();
        if inner.head == inner.tail {
            return Err(IpcError::Empty);
        }
        let tail = inner.tail;
        let msg = inner.ring[tail].take().ok_or(IpcError::Empty)?;
        inner.tail = (inner.tail + 1) % RING_CAP;
        Ok(msg)
    }

    /// Inspect the oldest queued message without consuming it (`tee`).
    pub fn peek(&self) -> Result<Message, IpcError> {
        let inner = self.inner.lock();
        if inner.head == inner.tail {
            return Err(IpcError::Empty);
        }
        inner.ring[inner.tail].clone().ok_or(IpcError::Empty)
    }

    /// Non-destructive emptiness check for poll(2).
    pub fn is_empty(&self) -> bool {
        let inner = self.inner.lock();
        inner.head == inner.tail
    }

    /// Non-destructive fullness check for poll(2) writability.
    pub fn is_full(&self) -> bool {
        let inner = self.inner.lock();
        (inner.head + 1) % RING_CAP == inner.tail
    }

    pub fn wait_readable(&self) {
        self.read_wait.wait("pipe_read");
    }
}

pub fn get_channel(id: usize) -> Result<Arc<Channel>, IpcError> {
    if id == 0 || id > MAX_CHANNELS {
        return Err(IpcError::InvalidChannel);
    }
    IPC.read().get(id as u32).ok_or(IpcError::InvalidChannel)
}

pub fn register_channel(id: usize, chan: Arc<Channel>) {
    // Zero is reserved by the GPU-channel ABI; valid IDs are 1..=MAX_CHANNELS.
    if id > 0 && id <= MAX_CHANNELS {
        IPC.write().channels[id - 1] = Some(chan);
    }
}

pub struct ChannelTable {
    channels: [Option<Arc<Channel>>; MAX_CHANNELS],
}

impl ChannelTable {
    pub const fn new() -> Self {
        const NONE_CHAN: Option<Arc<Channel>> = None;
        Self {
            channels: [NONE_CHAN; MAX_CHANNELS],
        }
    }

    pub fn create(&mut self) -> Option<u32> {
        for (i, slot) in self.channels.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(Arc::new(Channel::new()));
                return Some((i + 1) as u32);
            }
        }
        None
    }

    pub fn get(&self, id: u32) -> Option<Arc<Channel>> {
        if id == 0 || id as usize > MAX_CHANNELS {
            return None;
        }
        self.channels[(id - 1) as usize].clone()
    }

    pub fn destroy(&mut self, id: u32) -> bool {
        if id == 0 || id as usize > MAX_CHANNELS {
            return false;
        }
        let slot = &mut self.channels[(id - 1) as usize];
        if slot.is_some() {
            *slot = None;
            true
        } else {
            false
        }
    }
}

pub static IPC: RwLock<ChannelTable> = RwLock::new(ChannelTable::new());

pub fn create_channel() -> Option<u32> {
    IPC.write().create()
}

pub fn destroy_channel(id: u32) {
    IPC.write().destroy(id);
}

pub fn send(channel_id: u32, sender: Pid, data: &[u8]) -> Result<(), IpcError> {
    let chan = IPC.read().get(channel_id).ok_or(IpcError::InvalidChannel)?;
    chan.send(Message::new(sender, data))
}

pub fn recv(channel_id: u32) -> Result<Message, IpcError> {
    let chan = IPC.read().get(channel_id).ok_or(IpcError::InvalidChannel)?;
    chan.recv()
}

/// Peek at the oldest queued pipe message without consuming it.
pub fn peek(channel_id: u32) -> Result<Message, IpcError> {
    let chan = IPC.read().get(channel_id).ok_or(IpcError::InvalidChannel)?;
    chan.peek()
}

/// Blocking pipe read helper: returns `Ok(msg)`, `Ok(None)` for EOF, or
/// `Err(InvalidChannel)`.
pub fn recv_pipe_blocking(channel_id: u32) -> Result<Option<Message>, IpcError> {
    let chan = IPC.read().get(channel_id).ok_or(IpcError::InvalidChannel)?;
    loop {
        match chan.recv() {
            Ok(msg) => return Ok(Some(msg)),
            Err(IpcError::Empty) => {
                if chan.writer_count() == 0 {
                    return Ok(None); // EOF
                }
                chan.wait_readable();
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn pipe_add_writer(channel_id: u32) {
    if let Some(c) = IPC.read().get(channel_id) {
        c.add_writer();
    }
}

pub fn pipe_add_reader(channel_id: u32) {
    if let Some(c) = IPC.read().get(channel_id) {
        c.add_reader();
    }
}

pub fn pipe_drop_writer(channel_id: u32) {
    if let Some(c) = IPC.read().get(channel_id) {
        c.drop_writer();
    }
}

pub fn pipe_drop_reader(channel_id: u32) {
    if let Some(c) = IPC.read().get(channel_id) {
        c.drop_reader();
    }
}

/// Non-destructive empty check for poll(2); unknown channels report empty.
pub fn channel_is_empty(channel_id: u32) -> bool {
    IPC.read()
        .get(channel_id)
        .map(|c| c.is_empty())
        .unwrap_or(true)
}

/// Non-destructive full check for poll(2); unknown channels report full.
pub fn channel_is_full(channel_id: u32) -> bool {
    IPC.read()
        .get(channel_id)
        .map(|c| c.is_full())
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_lookup_tracks_dynamic_and_registered_channels() {
        let id = create_channel().unwrap();
        let channel = get_channel(id as usize).unwrap();
        send(id, Pid(1), b"x").unwrap();
        assert_eq!(channel.recv().unwrap().data[0], b'x');
        destroy_channel(id);
        assert!(get_channel(id as usize).is_err());
        assert!(get_channel(0).is_err());
        let channel = Arc::new(Channel::new());
        register_channel(0, channel.clone());
        register_channel(MAX_CHANNELS + 1, channel);
    }
}
