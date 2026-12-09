//! USB Mass Storage (Bulk-Only Transport + SCSI Transparent Command Set).
//!
//! Ported from ferrite `kernel/src/usb/msc.rs` (commit c763556), adapted to
//! ZiqaKernel's sector-based `BlockDevice` trait and `block_registry`.
//! Registers each LUN as `/dev/sdX`-style entries via `block_registry`.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use crate::abi::AbiError;
use crate::drivers::block::BlockDevice;
use crate::drivers::xhci::{EP_BULK_IN, EP_BULK_OUT, Xhci};

const CBW_SIG: u32 = 0x4342_5355; // "USBC"
const CSW_SIG: u32 = 0x5342_5355; // "USBS"

struct UsbMsc {
    xhci: Arc<Xhci>,
    slot: u8,
    in_dci: u8,
    out_dci: u8,
    name: String,
    block_size: u32,
    num_blocks: u64,
    tag: AtomicU32,
    io_lock: Mutex<()>,
}

impl UsbMsc {
    fn scsi_cmd(&self, cdb: &[u8], data_in: bool, data: &mut [u8]) -> Result<usize, AbiError> {
        let _g = self.io_lock.lock();
        let tag = self.tag.fetch_add(1, Ordering::Relaxed) + 1;
        let mut cbw = [0u8; 31];
        cbw[0..4].copy_from_slice(&CBW_SIG.to_le_bytes());
        cbw[4..8].copy_from_slice(&tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
        cbw[12] = if data_in { 0x80 } else { 0x00 };
        cbw[13] = 0; // LUN 0
        cbw[14] = cdb.len().min(16) as u8;
        cbw[15..15 + cdb.len().min(16)].copy_from_slice(&cdb[..cdb.len().min(16)]);

        self.xhci
            .bulk_xfer(self.slot, self.out_dci, false, &mut cbw)
            .map_err(|_| AbiError::Other("usb-msc cbw"))?;
        let mut got = 0usize;
        if !data.is_empty() {
            match self.xhci.bulk_xfer(
                self.slot,
                if data_in { self.in_dci } else { self.out_dci },
                data_in,
                data,
            ) {
                Ok(n) => got = n,
                Err(_) => {
                    let dci = if data_in { self.in_dci } else { self.out_dci };
                    self.xhci.reset_endpoint(self.slot, dci);
                }
            }
        }
        let mut csw = [0u8; 13];
        if self
            .xhci
            .bulk_xfer(self.slot, self.in_dci, true, &mut csw)
            .is_err()
        {
            self.xhci.reset_endpoint(self.slot, self.in_dci);
            self.xhci
                .bulk_xfer(self.slot, self.in_dci, true, &mut csw)
                .map_err(|_| AbiError::Other("usb-msc csw"))?;
        }
        let sig = u32::from_le_bytes([csw[0], csw[1], csw[2], csw[3]]);
        let rtag = u32::from_le_bytes([csw[4], csw[5], csw[6], csw[7]]);
        let status = csw[12];
        if sig != CSW_SIG || rtag != tag || status != 0 {
            return Err(AbiError::Other("usb-msc csw status"));
        }
        Ok(got)
    }
}

impl BlockDevice for UsbMsc {
    fn read_sectors(&self, sector: u64, count: u32, buf: &mut [u8]) -> Result<(), AbiError> {
        let bs = SECTOR_SIZE;
        let want = count as usize * bs;
        if buf.len() < want {
            return Err(AbiError::OutOfBounds);
        }
        let mut rem = count as usize;
        let mut cur_lba = sector;
        let mut off = 0usize;
        // SCSI READ(10) is capped at 64 KiB per transfer upstream; chunk at
        // 128 sectors (64 KiB) to match.
        let mut scratch = vec![0u8; 64 * 1024];
        while rem > 0 {
            let cnt = rem.min(128) as u16;
            let bytes = (cnt as usize) * bs;
            let mut cdb = [0u8; 10];
            cdb[0] = 0x28; // READ(10)
            cdb[2..6].copy_from_slice(&(cur_lba as u32).to_be_bytes());
            cdb[7..9].copy_from_slice(&cnt.to_be_bytes());
            self.scsi_cmd(&cdb, true, &mut scratch[..bytes])?;
            buf[off..off + bytes].copy_from_slice(&scratch[..bytes]);
            cur_lba += cnt as u64;
            off += bytes;
            rem -= cnt as usize;
        }
        Ok(())
    }
    fn write_sectors(&self, sector: u64, count: u32, buf: &[u8]) -> Result<(), AbiError> {
        let bs = SECTOR_SIZE;
        let want = count as usize * bs;
        if buf.len() < want {
            return Err(AbiError::OutOfBounds);
        }
        let mut rem = count as usize;
        let mut cur_lba = sector;
        let mut off = 0usize;
        let mut scratch = vec![0u8; 64 * 1024];
        while rem > 0 {
            let cnt = rem.min(128) as u16;
            let bytes = (cnt as usize) * bs;
            scratch[..bytes].copy_from_slice(&buf[off..off + bytes]);
            let mut cdb = [0u8; 10];
            cdb[0] = 0x2A; // WRITE(10)
            cdb[2..6].copy_from_slice(&(cur_lba as u32).to_be_bytes());
            cdb[7..9].copy_from_slice(&cnt.to_be_bytes());
            self.scsi_cmd(&cdb, false, &mut scratch[..bytes])?;
            cur_lba += cnt as u64;
            off += bytes;
            rem -= cnt as usize;
        }
        Ok(())
    }
    fn total_sectors(&self) -> u64 {
        // block_size may differ from SECTOR_SIZE; express capacity in 512B units.
        if self.block_size == 0 {
            return 0;
        }
        self.num_blocks * (self.block_size as u64 / SECTOR_SIZE as u64)
    }
}

use crate::drivers::block::SECTOR_SIZE;

/// Attach a BOT mass-storage interface: configure both bulk endpoints, probe
/// capacity, and register the disk.
pub fn attach(
    xhci: &Arc<Xhci>,
    slot: u8,
    _speed: u8,
    product_name: String,
    ep_in: u8,
    ep_in_mps: u16,
    ep_out: u8,
    ep_out_mps: u16,
) {
    let in_dci = (ep_in & 0x0f) * 2 + 1;
    let out_dci = (ep_out & 0x0f) * 2;
    if !xhci.configure_endpoint(slot, in_dci, EP_BULK_IN, ep_in_mps.max(64), 0, _speed) {
        crate::println!("usb-msc: configure Bulk IN ep failed (slot {})", slot);
        return;
    }
    if !xhci.configure_endpoint(slot, out_dci, EP_BULK_OUT, ep_out_mps.max(64), 0, _speed) {
        crate::println!("usb-msc: configure Bulk OUT ep failed (slot {})", slot);
        return;
    }

    let tmp = UsbMsc {
        xhci: xhci.clone(),
        slot,
        in_dci,
        out_dci,
        name: product_name.clone(),
        block_size: 512,
        num_blocks: 0,
        tag: AtomicU32::new(0),
        io_lock: Mutex::new(()),
    };

    // SCSI INQUIRY (36 bytes) for a friendlier label.
    let mut inq = [0u8; 36];
    let inq_cdb = [0x12, 0, 0, 0, 36, 0];
    let mut label = product_name;
    if tmp.scsi_cmd(&inq_cdb, true, &mut inq).is_ok() {
        let vend = core::str::from_utf8(&inq[8..16]).unwrap_or("").trim();
        let prod = core::str::from_utf8(&inq[16..32]).unwrap_or("").trim();
        if !prod.is_empty() {
            label = if vend.is_empty() {
                String::from(prod)
            } else {
                format!("{} {}", vend, prod)
            };
        }
    }

    // TEST UNIT READY; clear Unit Attention with REQUEST SENSE on failure.
    let tur = [0x00u8; 6];
    if tmp.scsi_cmd(&tur, true, &mut []).is_err() {
        let mut sense = [0u8; 18];
        let _ = tmp.scsi_cmd(&[0x03, 0, 0, 0, 18, 0], true, &mut sense);
        let _ = tmp.scsi_cmd(&tur, true, &mut []);
    }

    // READ CAPACITY(10) -> last LBA + block size.
    let mut cap = [0u8; 8];
    if tmp
        .scsi_cmd(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], true, &mut cap)
        .is_err()
    {
        crate::println!("usb-msc: READ_CAPACITY_10 failed on slot {}", slot);
        return;
    }
    let last_lba = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]) as u64;
    let block_size = u32::from_be_bytes([cap[4], cap[5], cap[6], cap[7]]).max(512);

    let msc = Arc::new(UsbMsc {
        xhci: xhci.clone(),
        slot,
        in_dci,
        out_dci,
        name: label,
        block_size,
        num_blocks: last_lba + 1,
        tag: AtomicU32::new(tmp.tag.load(Ordering::Relaxed)),
        io_lock: Mutex::new(()),
    });
    let dev_name = format!("usb{}", slot);
    crate::drivers::block_registry::register(&dev_name, "usb-msc", msc);
}
