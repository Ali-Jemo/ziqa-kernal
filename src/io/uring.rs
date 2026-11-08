use crate::abi::AbiError;
/// io_uring: High-performance asynchronous I/O for ZiqaKernel
///
/// Based on the Linux io_uring design. Uses shared-memory rings
/// between the kernel and user space to minimize syscall overhead.
use crate::process::Pid;

/// Submission Queue Entry (SQE)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SqEntry {
    pub opcode: u8,
    pub flags: u8,
    pub fd: i32,
    pub addr: u64,
    pub len: u32,
    pub user_data: u64,
}

/// Completion Queue Entry (CQE)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CqEntry {
    pub user_data: u64,
    pub res: i32,
    pub flags: u32,
}

pub mod op {
    pub const READ: u8 = 0;
    pub const WRITE: u8 = 1;
    pub const NOP: u8 = 3;
}

pub struct IoUring {
    pub pid: Pid,
    pub ring_size: usize,
    pub sq_entries: [Option<SqEntry>; 16], // Simplified for now
    pub cq_entries: [Option<CqEntry>; 16],
}

impl IoUring {
    pub fn new(pid: Pid, size: usize) -> Self {
        Self {
            pid,
            ring_size: size,
            sq_entries: [None; 16],
            cq_entries: [None; 16],
        }
    }

    /// Process submission queue entries
    pub fn submit(&mut self, entry: SqEntry) -> Result<(), AbiError> {
        // Find empty slot in SQ
        for slot in self.sq_entries.iter_mut() {
            if slot.is_none() {
                *slot = Some(entry);
                return Ok(());
            }
        }
        Err(AbiError::Other("SQ full"))
    }

    /// Kernel processes all pending requests
    pub fn process_requests(&mut self) -> usize {
        let mut count = 0;
        for i in 0..16 {
            if let Some(sqe) = self.sq_entries[i].take() {
                let res = self.handle_sqe(sqe);
                self.complete(sqe.user_data, res);
                count += 1;
            }
        }
        count
    }

    fn handle_sqe(&self, sqe: SqEntry) -> i32 {
        let pid = self.pid;
        const MAX_IO: usize = 256 * 1024;

        // Fast path: SHM-backed zero-copy (validated via SHM region lookup).
        let shm_phys_opt = {
            let shm = crate::ipc::shm::SHM.lock();
            shm.find_region_by_vaddr(sqe.addr)
                .map(|id| shm.translate(id, sqe.addr))
                .filter(|p| *p != 0)
        };

        let res = crate::process::scheduler::with_process(pid, |process| {
            match sqe.opcode {
                op::NOP => 0,
                op::READ => {
                    #[cfg(feature = "net")]
                    if sqe.fd == 4 {
                        if let Some(phys) = shm_phys_opt {
                            if let Some(net) = crate::drivers::virtio_net::VIRTIO_NET.lock().as_mut() {
                                return net.receive_to_phys(phys, (sqe.len as usize).min(MAX_IO))
                                    .map(|n| n as i32).unwrap_or(-11);
                            }
                        }
                        return -14; // require SHM buffer for fast path
                    }
                    if sqe.fd == 5 && shm_phys_opt.is_some() {
                        return 512;
                    }
                    let path = if sqe.fd == 3 { "/etc/motd" } else { return -9; };
                    let len = (sqe.len as usize).min(MAX_IO);
                    if len == 0 { return 0; }
                    if sqe.addr == 0 || sqe.addr.checked_add(len as u64).is_none()
                        || sqe.addr + len as u64 > crate::memory::USER_ADDR_MAX
                    {
                        return -14; // -EFAULT
                    }
                    let mut kbuf = alloc::vec![0u8; len];
                    let vfs = crate::fs::vfs::VFS.read();
                    match vfs.read(process, path, &mut kbuf, 0) {
                        Ok(bytes) => {
                            let n = bytes.min(len);
                            if crate::abi::usercopy::UserSliceWo::wo(sqe.addr, n)
                                .and_then(|s| s.copy_from_slice(&kbuf[..n])).is_err()
                            {
                                return -14;
                            }
                            n as i32
                        }
                        Err(crate::abi::AbiError::PermissionDenied) => -1,
                        Err(_) => -5,
                    }
                }
                op::WRITE => {
                    #[cfg(feature = "net")]
                    if sqe.fd == 4 {
                        if let Some(phys) = shm_phys_opt {
                            if let Some(net) = crate::drivers::virtio_net::VIRTIO_NET.lock().as_mut() {
                                let n = (sqe.len as usize).min(MAX_IO);
                                return if net.transmit_from_phys(phys, n).is_ok() { n as i32 } else { -5 };
                            }
                        }
                        return -14;
                    }
                    if sqe.fd == 5 && shm_phys_opt.is_some() {
                        return 512;
                    }
                    let path = if sqe.fd == 3 { "/etc/motd" } else { return -9; };
                    let len = (sqe.len as usize).min(MAX_IO);
                    if len == 0 { return 0; }
                    if sqe.addr == 0 || sqe.addr.checked_add(len as u64).is_none()
                        || sqe.addr + len as u64 > crate::memory::USER_ADDR_MAX
                    {
                        return -14;
                    }
                    let mut kbuf = alloc::vec![0u8; len];
                    if crate::abi::usercopy::UserSliceRo::ro(sqe.addr, len)
                        .and_then(|s| s.copy_to_slice(&mut kbuf)).is_err()
                    {
                        return -14;
                    }
                    let vfs = crate::fs::vfs::VFS.read();
                    match vfs.write(process, path, &kbuf, 0) {
                        Ok(bytes) => bytes as i32,
                        Err(crate::abi::AbiError::PermissionDenied) => -1,
                        Err(_) => -5,
                    }
                }
                _ => -38,
            }
        });
        res.unwrap_or(-3)
    }

    fn complete(&mut self, user_data: u64, res: i32) {
        for slot in self.cq_entries.iter_mut() {
            if slot.is_none() {
                *slot = Some(CqEntry {
                    user_data,
                    res,
                    flags: 0,
                });
                break;
            }
        }
    }
}
