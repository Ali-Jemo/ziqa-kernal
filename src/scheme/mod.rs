/// ZiqaScheme: Unified resource management system inspired by Redox OS.
///
/// In this system, everything is a resource identified by a URL (scheme:path).
/// Drivers, filesystems, and network protocols all implement this trait.
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::string::ToString;
use alloc::sync::Arc;
use spin::Mutex;

pub mod acpi;
pub mod debug;
pub mod display;
pub mod dtb;
pub mod event;
pub mod eventfd;
pub mod inotify;
pub mod input_bridge;
pub mod irq;
pub mod keyboard;
pub mod memory;
pub mod namespace;
pub mod orbital_bridge;
pub mod pipe;
pub mod proc;
pub mod procfs;
pub mod pty;
pub mod rand;
pub mod serio;
pub mod signal;
pub mod sys;
#[cfg(feature = "net")]
pub mod tcp;
pub mod time;
pub mod timerfd;
pub mod user;

use self::acpi::AcpiScheme;
use self::debug::DebugScheme;
use self::display::DisplayScheme;
use self::dtb::DtbScheme;
use self::event::EventScheme;
use self::eventfd::EventFdScheme;
use self::inotify::InotifyScheme;
use self::irq::IrqSchemeWrapper;
use self::keyboard::KeyboardScheme;
use self::memory::MemoryScheme;
use self::namespace::NamespaceScheme;
use self::orbital_bridge::OrbitalBridge;
use self::pipe::PipeScheme;
use self::proc::ProcScheme;
use self::procfs::ProcFsScheme;
use self::pty::PtyScheme;
use self::rand::RandScheme;
use self::serio::SerioScheme;
use self::signal::SignalScheme;
use self::sys::SysScheme;
#[cfg(feature = "net")]
use self::tcp::TcpScheme;
use self::time::TimeScheme;
use self::timerfd::TimerFdScheme;
use self::user::UserScheme;

pub type SchemeResult<T> = Result<T, crate::abi::AbiError>;

pub trait Scheme: Send + Sync {
    /// Open a resource at the given path
    fn open(&self, path: &str, flags: usize) -> SchemeResult<usize>;

    /// Read from a resource
    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize>;

    /// Write to a resource
    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize>;

    /// Check for readiness events. Used by the event scheme.
    fn fevent(&self, _id: usize, _flags: usize) -> SchemeResult<usize> {
        Ok(0) // Default: not ready
    }

    /// Device-specific control request (termios, window size, foreground
    /// process group, ...). Schemes that are not devices reject everything
    /// with ENOTTY instead of pretending to succeed.
    fn ioctl(&self, _id: usize, _request: usize, _arg: usize) -> SchemeResult<usize> {
        Err(crate::abi::AbiError::Other("ENOTTY: ioctl not supported"))
    }

    /// Close a resource
    fn close(&self, id: usize) -> SchemeResult<()>;
}

pub struct SchemeRegistry {
    schemes: BTreeMap<String, Arc<dyn Scheme>>,
}

impl SchemeRegistry {
    pub const fn new() -> Self {
        Self {
            schemes: BTreeMap::new(),
        }
    }

    pub fn iter_names(&self) -> alloc::vec::Vec<String> {
        self.schemes.keys().cloned().collect()
    }

    pub fn register(&mut self, name: &str, scheme: Box<dyn Scheme>) {
        crate::klog!(crate::klog::Level::Debug, "scheme: registered {}", name);
        self.schemes.insert(name.to_string(), Arc::from(scheme));
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Scheme>> {
        self.schemes.get(name).cloned()
    }

    #[cfg(test)]
    pub(crate) fn register_test(&mut self, name: &str, scheme: Arc<dyn Scheme>) {
        self.schemes.insert(name.to_string(), scheme);
    }
}

pub static SCHEME_REGISTRY: Mutex<SchemeRegistry> = Mutex::new(SchemeRegistry::new());

pub fn init() {
    // Initialize namespace service registry first
    crate::scheme::namespace::init();
    let mut registry = SCHEME_REGISTRY.lock();
    registry.register("debug", Box::new(DebugScheme::new()));
    registry.register("pipe", Box::new(PipeScheme::new()));
    registry.register("pty", Box::new(PtyScheme::new()));
    registry.register("time", Box::new(TimeScheme::new()));
    // procfs supersedes the older ProcScheme: /proc routing in sys_open now
    // resolves every path, not just two literal strings.
    registry.register("proc", Box::new(ProcFsScheme::new()));
    registry.register("irq", Box::new(IrqSchemeWrapper::new()));
    registry.register("keyboard", Box::new(KeyboardScheme::new()));
    registry.register("acpi", Box::new(AcpiScheme::new()));
    registry.register("dtb", Box::new(DtbScheme::new()));
    registry.register("memory", Box::new(MemoryScheme::new()));
    registry.register("event", Box::new(EventScheme::new()));
    registry.register("eventfd", Box::new(EventFdScheme));
    registry.register("timerfd", Box::new(TimerFdScheme));
    registry.register("inotify", Box::new(InotifyScheme));
    registry.register("signal", Box::new(SignalScheme));
    registry.register("serio", Box::new(SerioScheme::new()));
    registry.register("user", Box::new(UserScheme::new()));
    registry.register("", Box::new(UserScheme::new()));
    registry.register("sys", Box::new(SysScheme::new()));
    registry.register("rand", Box::new(RandScheme::new()));
    registry.register("namespace", Box::new(NamespaceScheme::new()));
    #[cfg(feature = "net")]
    registry.register("tcp", Box::new(TcpScheme::new()));
    // Orbital/compat display bridges (existing path).
    registry.register("display_v2", Box::new(OrbitalBridge::new()));
    registry.register("display", Box::new(OrbitalBridge::new()));
    registry.register("orbital", Box::new(OrbitalBridge::new()));
    registry.register("input", Box::new(OrbitalBridge::new()));
    // Experimental Ziqa-native display sessions with copy-based buffers and real
    // present acknowledgements. Not libwayland/AF_UNIX compatible.
    registry.register("zdp", Box::new(DisplayScheme::new()));
    registry.register("ziqa_display", Box::new(DisplayScheme::new()));
    // Log registered schemes
    crate::klog!(
        crate::klog::Level::Info,
        "init: ZiqaScheme registry initialized"
    );
    crate::klog!(
        crate::klog::Level::Info,
        "Scheme: acpi, dtb, memory, event, serio, user, sys, namespace, tcp(net), display(orbital), zdp/ziqa_display registered"
    );
}
