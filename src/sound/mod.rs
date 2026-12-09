//! ALSA: the sound core. Cards with PCM devices, the character devices
//! Ported from ferrite `kernel/src/sound/mod.rs` (commit c763556).
//! under /dev/snd (major 116, Linux's static minor scheme), and
//! /proc/asound. Drivers (virtio_snd today, Intel HDA later) describe their
//! streams through `pcm::Backend` and register a `Card`; everything user
//! space sees (the control and PCM ioctls, the ring buffer, pointers and
//! states) lives in ctl.rs and pcm.rs.
pub mod ctl;
pub mod errno;
pub mod params;
pub mod pcm;
pub mod time;
pub mod uaccess;
pub mod virtio;
pub mod virtio_snd;
pub mod wait;

use crate::sound::errno::*;
use crate::sound::wait::WaitQueue;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use pcm::Substream;

pub const MAJOR: u64 = 116;
/// SNDRV_DEVICE_TYPE_*: minor = card * 32 + type (+ device)
const MINOR_CONTROL: u64 = 0;
const MINOR_PCM_PLAYBACK: u64 = 16;
const MINOR_PCM_CAPTURE: u64 = 24;

pub const PLAYBACK: usize = 0;
pub const CAPTURE: usize = 1;

/// One PCM device: up to one substream per direction.
pub struct Pcm {
    pub device: u32,
    pub id: String,
    pub name: String,
    pub dev_class: u32,
    pub dev_subclass: u32,
    pub streams: [Option<Arc<Substream>>; 2],
}

pub struct Card {
    pub number: u32,
    pub id: String,
    pub driver: String,
    pub shortname: String,
    pub longname: String,
    pub mixername: String,
    pub components: String,
    pub pcms: Vec<Pcm>,
}

static CARDS: spin::Mutex<Vec<Arc<Card>>> = spin::Mutex::new(Vec::new());
pub fn card(n: u32) -> Option<Arc<Card>> {
    CARDS.lock().iter().find(|c| c.number == n).cloned()
}
pub fn next_card_number() -> u32 {
    CARDS.lock().len() as u32
}

/// snd_card_set_id from the short name: its last word, letters and digits only.
pub fn card_id_from_name(name: &str) -> String {
    let last = name
        .split(' ')
        .filter(|w| !w.is_empty())
        .last()
        .unwrap_or("Card");
    let id: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(15)
        .collect();
    if id.is_empty() { "Default".into() } else { id }
}

/// A sleeping lock for process context (Linux's mutex): serialises the
/// operations that call into a driver and may wait for the device.
pub struct Mutex {
    locked: AtomicBool,
    wq: WaitQueue,
}
pub struct MutexGuard<'a>(&'a Mutex);
impl Mutex {
    pub const fn new() -> Mutex {
        Mutex {
            locked: AtomicBool::new(false),
            wq: WaitQueue::new(),
        }
    }
    pub fn lock(&self) -> MutexGuard<'_> {
        crate::sound::wait::wait_uninterruptible(&[&self.wq], || {
            self.locked
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .ok()
                .map(|_| ())
        });
        MutexGuard(self)
    }
}
impl Drop for MutexGuard<'_> {
    fn drop(&mut self) {
        self.0.locked.store(false, Ordering::Release);
        self.0.wq.wake_one();
    }
}

/// Resolve a `/dev/snd/...` path opened through the VFS to its `snd:` scheme
/// path. Returns `Some("snd:<rest>")` for sound nodes, `None` otherwise.
pub fn scheme_path_for_dev(path: &str) -> Option<String> {
    path.strip_prefix("/dev/snd/").map(|rest| {
        let mut s = String::from("snd:");
        s.push_str(rest);
        s
    })
}

/// Parse a `snd:` scheme path into the card and sub-device identity.
/// `snd:controlC<n>` → (n, MINOR_CONTROL); `snd:pcmC<n>D<d>p` → (n, 16+d);
/// `snd:pcmC<n>D<d>c` → (n, 24+d).
pub fn parse_path(path: &str) -> Option<(u32, u64)> {
    let rest = path.strip_prefix("snd:")?;
    if let Some(num) = rest.strip_prefix("controlC") {
        return num.parse::<u32>().ok().map(|n| (n, MINOR_CONTROL));
    }
    if let Some(num) = rest.strip_prefix("pcmC") {
        // pcmC<n>D<d>{p|c}
        let c_end = num.find('D')?;
        let card_n: u32 = num[..c_end].parse().ok()?;
        let tail = &num[c_end + 1..];
        let d_end = tail.find(|c: char| !c.is_ascii_digit())?;
        let dev: u32 = tail[..d_end].parse().ok()?;
        let dir = tail[d_end..].as_bytes();
        let minor = match dir {
            b"p" => MINOR_PCM_PLAYBACK + dev as u64,
            b"c" => MINOR_PCM_CAPTURE + dev as u64,
            _ => return None,
        };
        return Some((card_n, minor));
    }
    None
}

/// Look up the `Arc<Substream>` a `snd:` PCM path names.
pub fn substream_for(path: &str) -> Option<Arc<Substream>> {
    let (card_n, minor) = parse_path(path)?;
    let c = card(card_n)?;
    let t = (minor % 32) as u64;
    let dev = if t >= MINOR_PCM_CAPTURE {
        (CAPTURE, t - MINOR_PCM_CAPTURE)
    } else {
        (PLAYBACK, t - MINOR_PCM_PLAYBACK)
    };
    c.pcms
        .iter()
        .find(|p| p.device == dev.1 as u32)
        .and_then(|p| p.streams[dev.0].clone())
}

/// Probe sound hardware. Called once at boot after PCI is up.
pub fn init() {
    virtio_snd::probe();
}

/// Drain virtio-sound completions. PCM waits call this so a missing MSI
/// still moves the hardware pointer. Safe to call before `probe`.
pub fn poll_devices() {
    virtio_snd::poll();
}

/// True when `path` is an existing `/dev/snd/...` node.
pub fn dev_node_exists(path: &str) -> bool {
    let Some(scheme) = scheme_path_for_dev(path) else {
        return false;
    };
    let Some((n, minor)) = parse_path(&scheme) else {
        return false;
    };
    if card(n).is_none() {
        return false;
    }
    if minor % 32 == MINOR_CONTROL {
        return true;
    }
    substream_for(&scheme).is_some()
}

/// `(mode, encoded rdev, major, minor)` for `/dev/snd/...` or `snd:...`.
/// `/dev/snd/...` is reported only when the node exists. An open `snd:` fd
/// is reported from the path alone.
pub fn node_rdev(path: &str) -> Option<(u32, u64, u32, u32)> {
    let owned;
    let scheme: &str = if let Some(s) = scheme_path_for_dev(path) {
        if !dev_node_exists(path) {
            return None;
        }
        owned = s;
        owned.as_str()
    } else if path.starts_with("snd:") {
        path
    } else {
        return None;
    };
    let (card_n, minor) = parse_path(scheme)?;
    let min = card_n * 32 + minor as u32;
    let maj = MAJOR as u32;
    // glibc `makedev`: low 8 bits of the minor sit in the low byte, the rest
    // shift up past the 12-bit major.
    let encoded = ((maj as u64 & 0xfff) << 8) | (min as u64 & 0xff) | ((min as u64 & !0xff) << 12);
    Some((0o020660, encoded, maj, min))
}

/// Make a card visible: registers it and prints the /dev/snd node names the
/// `snd:` scheme will answer for (no mknod — the scheme parses the path).
pub fn register_card(card: Card) {
    let card = Arc::new(card);
    let first = {
        let mut cs = CARDS.lock();
        cs.push(card.clone());
        cs.len() == 1
    };
    let n = card.number as u64;
    crate::println!(
        "snd: card {}: {} [{}] ({} pcms)",
        n,
        card.shortname,
        card.driver,
        card.pcms.len()
    );
    crate::println!("snd: /dev/snd/controlC{} /dev/snd/pcmC{}D*p", n, n);
    if first {
        crate::println!("snd: sound core up ({} card(s))", CARDS.lock().len());
    }
}
