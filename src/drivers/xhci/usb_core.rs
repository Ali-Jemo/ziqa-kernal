//! USB device enumeration on top of the xHCI driver.
//!
//! Ported from ferrite `kernel/src/usb/mod.rs` (commit c763556) with the
//! sysfs/devtmpfs plumbing removed — ZiqaKernel has no equivalent VFS hooks
//! for raw USB descriptors, so enumeration logs to the console and binds
//! class drivers (HID, MSC) directly.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::Xhci;

/// Snapshot of an enumerated device, kept for class drivers and diagnostics.
#[derive(Clone)]
pub struct UsbDeviceInfo {
    pub xhci: Arc<Xhci>,
    pub slot: u8,
    pub port: u8,
    pub speed: u8,
    pub vid: u16,
    pub pid: u16,
    pub dev_class: u8,
    pub name: String,
    pub config_desc: Vec<u8>,
}

static USB_DEVS: spin::Mutex<Vec<UsbDeviceInfo>> = spin::Mutex::new(Vec::new());

/// All enumerated USB devices.
pub fn devices() -> Vec<UsbDeviceInfo> {
    USB_DEVS.lock().clone()
}

fn get_string_desc(xhci: &Arc<Xhci>, slot: u8, idx: u8) -> String {
    if idx == 0 {
        return String::new();
    }
    let mut buf = [0u8; 128];
    let setup = [0x80, 0x06, idx, 0x03, 0x09, 0x04, 128, 0x00]; // GET_DESCRIPTOR(STRING, lang 0x0409)
    let Ok(n) = xhci.control_xfer(slot, setup, true, &mut buf) else {
        return String::new();
    };
    if n < 2 || buf[1] != 0x03 {
        return String::new();
    }
    let dlen = (buf[0] as usize).min(n);
    let mut out = String::new();
    let mut i = 2;
    while i + 1 < dlen {
        let ch = u16::from_le_bytes([buf[i], buf[i + 1]]);
        if ch >= 0x20 && ch < 0x7f {
            out.push(ch as u8 as char);
        }
        i += 2;
    }
    out
}

fn speed_to_str(speed: u8) -> &'static str {
    match speed {
        2 => "1.5",
        1 => "12",
        3 => "480",
        4 => "5000",
        5 => "10000",
        _ => "12",
    }
}

fn enumerate_device(
    ctrl: &Arc<Xhci>,
    root_port: u8,
    route_string: u32,
    depth: u8,
    speed: u8,
    parent_hub_slot: u8,
    parent_port: u8,
    sys_name: String,
    next_devnum: &mut u8,
) {
    let Some(slot) = ctrl.enable_slot() else {
        return;
    };
    if !ctrl.address_device_ex(
        slot,
        root_port,
        route_string,
        speed,
        parent_hub_slot,
        parent_port,
    ) {
        return;
    }

    // Read first 8 bytes of device descriptor to check bMaxPacketSize0.
    let mut dev_desc = [0u8; 18];
    let get_dev8 = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 8, 0];
    if ctrl
        .control_xfer(slot, get_dev8, true, &mut dev_desc[..8])
        .is_err()
    {
        return;
    }
    if speed == 1 && dev_desc[7] > 8 {
        let _ = ctrl.update_ep0_mps(slot, dev_desc[7] as u16);
    }
    let get_dev18 = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 18, 0];
    if ctrl
        .control_xfer(slot, get_dev18, true, &mut dev_desc)
        .is_err()
    {
        return;
    }

    let vid = u16::from_le_bytes([dev_desc[8], dev_desc[9]]);
    let pid = u16::from_le_bytes([dev_desc[10], dev_desc[11]]);
    let dev_class = dev_desc[4];
    let mfg = get_string_desc(ctrl, slot, dev_desc[14]);
    let prod = get_string_desc(ctrl, slot, dev_desc[15]);

    // Config descriptor: 9-byte header then the full blob.
    let mut cfg_hdr = [0u8; 9];
    let get_cfg9 = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 9, 0];
    if ctrl
        .control_xfer(slot, get_cfg9, true, &mut cfg_hdr)
        .is_err()
    {
        return;
    }
    let total_len = (u16::from_le_bytes([cfg_hdr[2], cfg_hdr[3]]) as usize).clamp(9, 2048);
    let mut cfg_buf = vec![0u8; total_len];
    let get_cfg_all = [
        0x80,
        0x06,
        0x00,
        0x02,
        0x00,
        0x00,
        total_len as u8,
        (total_len >> 8) as u8,
    ];
    let Ok(cfg_got) = ctrl.control_xfer(slot, get_cfg_all, true, &mut cfg_buf) else {
        return;
    };
    cfg_buf.truncate(cfg_got);
    let cfg_val = cfg_buf.get(5).copied().unwrap_or(1);

    // SET_CONFIGURATION
    let set_cfg = [0x00, 0x09, cfg_val, 0x00, 0x00, 0x00, 0x00, 0x00];
    let _ = ctrl.control_xfer(slot, set_cfg, false, &mut []);

    let devnum = *next_devnum;
    *next_devnum = next_devnum.saturating_add(1);
    let display_name = if !prod.is_empty() {
        if !mfg.is_empty() && !prod.starts_with(&mfg) {
            format!("{} {}", mfg, prod)
        } else {
            prod.clone()
        }
    } else {
        format!("USB Device {:04x}:{:04x}", vid, pid)
    };
    crate::println!(
        "usb {}: slot {} dev {} ({} Mbps) {:04x}:{:04x} \"{}\"",
        sys_name,
        slot,
        devnum,
        speed_to_str(speed),
        vid,
        pid,
        display_name
    );

    USB_DEVS.lock().push(UsbDeviceInfo {
        xhci: ctrl.clone(),
        slot,
        port: root_port,
        speed,
        vid,
        pid,
        dev_class,
        name: display_name.clone(),
        config_desc: cfg_buf.clone(),
    });

    // External USB Hub (class 0x09): configure hub context and recurse.
    if dev_class == 0x09 && depth < 4 {
        let mut hub_desc = [0u8; 16];
        let desc_type: u8 = if speed >= 4 { 0x2A } else { 0x29 }; // SS hub vs USB2 hub
        let get_hub = [0xA0, 0x06, 0x00, desc_type, 0x00, 0x00, 16, 0x00];
        if ctrl
            .control_xfer(slot, get_hub, true, &mut hub_desc)
            .is_ok()
            && hub_desc[2] > 0
        {
            let nports = hub_desc[2].min(15);
            let pwr_ms = ((hub_desc[5] as u64) * 2).clamp(20, 200);
            if speed >= 4 {
                let set_depth = [0x20, 0x0C, depth, 0x00, 0x00, 0x00, 0x00, 0x00]; // SET_HUB_DEPTH
                let _ = ctrl.control_xfer(slot, set_depth, false, &mut []);
            }
            if ctrl.configure_hub(slot, nports, speed) {
                for hp in 1..=nports {
                    let pwr = [0x23, 0x03, 8, 0, hp, 0, 0, 0]; // SET_FEATURE(PORT_POWER)
                    let _ = ctrl.control_xfer(slot, pwr, false, &mut []);
                }
                ctrl.sleep_ms(pwr_ms);
                for hp in 1..=nports {
                    let mut st = [0u8; 4];
                    let get_st = [0xA3, 0x00, 0, 0, hp, 0, 4, 0]; // GET_PORT_STATUS
                    if ctrl.control_xfer(slot, get_st, true, &mut st).is_err() {
                        continue;
                    }
                    let status = u16::from_le_bytes([st[0], st[1]]);
                    if status & 1 == 0 {
                        continue; // PORT_CONNECTION == 0
                    }
                    // Reset downstream port when needed.
                    if status & 2 == 0 {
                        let rst = [0x23, 0x03, 4, 0, hp, 0, 0, 0]; // SET_FEATURE(PORT_RESET)
                        let _ = ctrl.control_xfer(slot, rst, false, &mut []);
                        ctrl.sleep_ms(50);
                        let clr = [0x23, 0x01, 20, 0, hp, 0, 0, 0]; // CLEAR_FEATURE(C_PORT_RESET)
                        let _ = ctrl.control_xfer(slot, clr, false, &mut []);
                        if ctrl.control_xfer(slot, get_st, true, &mut st).is_err() {
                            continue;
                        }
                    }
                    let status2 = u16::from_le_bytes([st[0], st[1]]);
                    if status2 & 2 == 0 {
                        continue; // PORT_ENABLE == 0
                    }
                    let child_speed = if speed >= 4 {
                        4 // SuperSpeed
                    } else if status2 & (1 << 9) != 0 {
                        2 // Low-Speed
                    } else if status2 & (1 << 10) != 0 {
                        3 // High-Speed
                    } else {
                        1 // Full-Speed
                    };
                    let child_route = route_string | ((hp as u32 & 0xf) << (depth * 4));
                    let (tt_slot, tt_port) = if speed == 3 && parent_hub_slot == 0 {
                        (slot, hp)
                    } else {
                        (parent_hub_slot, parent_port)
                    };
                    let child_name = format!("{}.{}", sys_name, hp);
                    enumerate_device(
                        ctrl,
                        root_port,
                        child_route,
                        depth + 1,
                        child_speed,
                        tt_slot,
                        tt_port,
                        child_name,
                        next_devnum,
                    );
                }
            }
        }
        return;
    }

    // Walk interfaces & endpoints to bind class drivers (HID & MSC).
    let mut pos = 0usize;
    let mut cur_if: Option<(u8, u8, u8, u8)> = None; // (num, class, subclass, proto)
    let mut msc_in: Option<(u8, u16)> = None;
    let mut msc_out: Option<(u8, u16)> = None;
    let mut hid_attached = false;

    while pos + 2 <= cfg_buf.len() {
        let dlen = cfg_buf[pos] as usize;
        let dtype = cfg_buf[pos + 1];
        if dlen < 2 || pos + dlen > cfg_buf.len() {
            break;
        }
        if dtype == 4 && dlen >= 9 {
            if let (Some((_, 0x08, 0x06, 0x50)), Some((ei, em)), Some((eo, om))) =
                (cur_if, msc_in, msc_out)
            {
                super::msc::attach(ctrl, slot, speed, display_name.clone(), ei, em, eo, om);
            }
            cur_if = Some((
                cfg_buf[pos + 2],
                cfg_buf[pos + 5],
                cfg_buf[pos + 6],
                cfg_buf[pos + 7],
            ));
            msc_in = None;
            msc_out = None;
            hid_attached = false;
        } else if dtype == 5 && dlen >= 7 {
            let ep_addr = cfg_buf[pos + 2];
            let attrs = cfg_buf[pos + 3] & 0x3;
            let mps = u16::from_le_bytes([cfg_buf[pos + 4], cfg_buf[pos + 5]]) & 0x7ff;
            let interval = cfg_buf[pos + 6];
            if let Some((if_num, cls, sub, proto)) = cur_if {
                if cls == 0x03 && !hid_attached && attrs == 3 && (ep_addr & 0x80) != 0 {
                    super::hid::attach(
                        ctrl,
                        slot,
                        root_port,
                        speed,
                        vid,
                        pid,
                        display_name.clone(),
                        if_num,
                        sub,
                        proto,
                        ep_addr,
                        mps,
                        interval,
                    );
                    hid_attached = true;
                }
                if cls == 0x08 && sub == 0x06 && proto == 0x50 && attrs == 2 {
                    if (ep_addr & 0x80) != 0 {
                        msc_in = Some((ep_addr, mps));
                    } else {
                        msc_out = Some((ep_addr, mps));
                    }
                }
            }
        }
        pos += dlen;
    }
    if let (Some((_, 0x08, 0x06, 0x50)), Some((ei, em)), Some((eo, om))) = (cur_if, msc_in, msc_out)
    {
        super::msc::attach(ctrl, slot, speed, display_name, ei, em, eo, om);
    }
}

/// Probe root ports and enumerate everything attached.
pub fn init() {
    let Some(ctrl) = super::init() else {
        return;
    };
    let mut next_devnum: u8 = 2;
    for port in 1..=ctrl.max_ports {
        let Some(speed) = ctrl.probe_and_reset_port(port) else {
            continue;
        };
        let sys_name = format!("1-{}", port);
        enumerate_device(&ctrl, port, 0, 0, speed, 0, 0, sys_name, &mut next_devnum);
    }
}
