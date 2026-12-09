#![no_std]
#![no_main]

use alloc::sync::Arc;
use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use spin::Mutex;
use ziqa_kernel::drivers::block_registry;
use ziqa_kernel::drivers::vga;
use ziqa_kernel::drivers::vga::Color;
use ziqa_kernel::fs::ramfs::RamFile;
use ziqa_kernel::fs::vfs::VFS;
#[cfg(feature = "ziqafs")]
use ziqa_kernel::fs::ziqafs::ZiqaFs;
use ziqa_kernel::klog::{KLOG, Level};
use ziqa_kernel::println;

extern crate alloc;

entry_point!(kernel_main);

/// Minimal sysfs tree for libudev/libinput device enumeration.
///
/// Aquamarine's `scanGPUs` runs `udev_enumerate` over `/sys/class/drm`,
/// matching sysname `card[0-9]*` and property `DEVTYPE=drm_minor`. libudev
/// reads device properties straight from `<syspath>/uevent` and the devnum
/// from `<syspath>/dev`, so plain directories with those two files are
/// sufficient — no symlinks or udev daemon required. Without this tree the
/// enumerate finds zero devices and the DRM backend fails before opening
/// `/dev/dri/card0`.
fn populate_sysfs() {
    use ziqa_kernel::fs::ramfs::RamFile;

    let entries: &[(&str, &[u8])] = &[
        (
            "/sys/class/drm/card0/uevent",
            b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\n" as &[u8],
        ),
        ("/sys/class/drm/card0/dev", b"226:0\n" as &[u8]),
        (
            "/sys/class/drm/renderD128/uevent",
            b"MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\nDEVTYPE=drm_minor\n" as &[u8],
        ),
        ("/sys/class/drm/renderD128/dev", b"226:128\n" as &[u8]),
    ];
    let mut vfs = VFS.write();
    for (path, contents) in entries {
        vfs.mount(path, Arc::new(Mutex::new(RamFile::from_bytes(contents))));
    }
    // Directories libudev/libinput scan: empty is fine, missing makes
    // opendir fail and (in some libudev versions) fails the whole scan.
    // libdrm's drmGetNodeTypeFromDevNum scans
    // /sys/dev/char/<maj>:<min>/device/drm/ for card*/render* entries to
    // classify primary vs render nodes — without it every drm fd reports
    // "not the primary node" and the dumb-buffer allocator refuses.
    // dri_gbm.so's device walk also reads <char>/uevent and
    // <char>/device/uevent; a missing file aborts its init with a NULL
    // pthread_cond_signal crash, so provide plausible contents.
    for dir in [
        "/sys/bus",
        "/sys/bus/pci",
        "/sys/bus/drm",
        "/sys/bus/pci/devices",
        "/sys/devices",
        "/sys/dev",
        "/sys/dev/char",
        "/sys/dev/char/226:0",
        "/sys/dev/char/226:0/device",
        "/sys/dev/char/226:0/device/drm",
        "/sys/dev/char/226:128",
        "/sys/dev/char/226:128/device",
        "/sys/dev/char/226:128/device/drm",
        // Input event devices: libinput's same_syspath check chases
        // /sys/dev/char/13:{64,65} — the dirs must exist for openat, and
        // stat reports them as symlinks (see sys_newfstatat) so chase
        // follows the virtual link to /sys/class/input/event{0,1}.
        "/sys/dev/char/13:64",
        "/sys/dev/char/13:64/device",
        "/sys/dev/char/13:65",
        "/sys/dev/char/13:65/device",
        "/sys/class/input",
        "/sys/class/drm",
    ] {
        let _ = vfs.mkdir(dir);
    }
    // Scan entries: names are all libdrm checks (card* → primary,
    // render* → render node). Real sysfs exposes BOTH minors of a device
    // under each char node's device/drm/ — drmGetPrimaryDeviceNameFromFd
    // on a render fd scans for "card0" there.
    for dir in [
        "/sys/dev/char/226:0/device/drm/card0",
        "/sys/dev/char/226:0/device/drm/renderD128",
        "/sys/dev/char/226:128/device/drm/card0",
        "/sys/dev/char/226:128/device/drm/renderD128",
        "/sys/class/drm/card0/device",
        "/sys/class/drm/renderD128/device",
        "/sys/class/drm/card0/device/drm/card0",
        "/sys/class/drm/card0/device/drm/renderD128",
        "/sys/class/drm/renderD128/device/drm/card0",
        "/sys/class/drm/renderD128/device/drm/renderD128",
    ] {
        let _ = vfs.mkdir(dir);
    }
    // dri_gbm.so's device walk reads <char>/uevent and <char>/device/uevent;
    // a missing file aborts its init with a NULL pthread_cond_signal crash.
    // PCI_SLOT_NAME lets libdrm's drmParsePciBusInfo build businfo without a
    // real PCI device tree — "0000:00:02.0" matches the QEMU virtio-gpu slot.
    let uevent_card =
        b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\nPCI_SLOT_NAME=0000:00:02.0\n"
            as &[u8];
    let uevent_render = b"MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\nDEVTYPE=drm_minor\nPCI_SLOT_NAME=0000:00:02.0\n" as &[u8];
    for (path, contents) in [
        ("/sys/dev/char/226:0/uevent", uevent_card),
        ("/sys/dev/char/226:0/device/uevent", uevent_card),
        ("/sys/dev/char/226:128/uevent", uevent_render),
        ("/sys/dev/char/226:128/device/uevent", uevent_render),
        // drmGetDevices2's /sys/class/drm scan resolves each node's
        // `device` dir and reads uevent there for PCI_SLOT_NAME — same
        // file libdrm wants under /sys/dev/char.
        ("/sys/class/drm/card0/device/uevent", uevent_card),
        ("/sys/class/drm/renderD128/device/uevent", uevent_render),
    ] {
        vfs.mount(path, Arc::new(Mutex::new(RamFile::from_bytes(contents))));
    }
    // Mesa's loader reads <char>/device/{vendor,device} (and the same under
    // /sys/class/drm/<node>/device) to identify the GPU — "failed to retrieve
    // device information" → "DRI2: failed to get compatible render device"
    // when they're absent. Values are the QEMU virtio-gpu-pci IDs.
    // sysfs format is "0x%04x\n".
    let pci_files: &[(&str, &[u8])] = &[
        ("vendor", b"0x1af4\n" as &[u8]), // Red Hat
        ("device", b"0x1050\n" as &[u8]), // virtio GPU 1.0
        ("subsystem_vendor", b"0x1af4\n" as &[u8]),
        ("subsystem_device", b"0x1100\n" as &[u8]),
        ("class", b"0x038000\n" as &[u8]),
        ("revision", b"0x01\n" as &[u8]),
    ];
    for base in [
        "/sys/dev/char/226:0/device",
        "/sys/dev/char/226:128/device",
        "/sys/class/drm/card0/device",
        "/sys/class/drm/renderD128/device",
    ] {
        for (name, contents) in pci_files {
            vfs.mount(
                &alloc::format!("{}/{}", base, name),
                Arc::new(Mutex::new(RamFile::from_bytes(contents))),
            );
        }
        // libdrm's PCI handler open64()s <device>/config and read()s the
        // 64-byte PCI header for vendor/device/revision/subsystem IDs — a
        // missing file makes process_device return -ENOENT and drmGetDevices2
        // enumerate zero nodes. Provide a real virtio-gpu-pci config space.
        let mut cfg = [0u8; 256];
        cfg[0x00] = 0xf4;
        cfg[0x01] = 0x1a; // vendor 0x1af4
        cfg[0x02] = 0x50;
        cfg[0x03] = 0x10; // device 0x1050
        cfg[0x04] = 0x06;
        cfg[0x05] = 0x00; // command: mem+BM
        cfg[0x06] = 0x10;
        cfg[0x07] = 0x00; // status
        cfg[0x08] = 0x01; // revision
        cfg[0x0a] = 0x80;
        cfg[0x0b] = 0x03; // class 0x038000 (display/3D)
        cfg[0x0c] = 0x10; // cache line
        cfg[0x2c] = 0xf4;
        cfg[0x2d] = 0x1a; // subsystem vendor 0x1af4
        cfg[0x2e] = 0x00;
        cfg[0x2f] = 0x11; // subsystem device 0x1100
        vfs.mount(
            &alloc::format!("{}/config", base),
            Arc::new(Mutex::new(RamFile::from_bytes(&cfg[..]))),
        );
    }
    // libdrm's drmGetDevices2/drmGetDeviceFromDevId enumerate DRM nodes by
    // scanning `opendir("/dev/dri")` + readdir. The pseudo-device path
    // strings make stat/open succeed, but with no real dentries the scan
    // finds zero nodes → drmGetDevice2 fails → loader_is_device_render_
    // capable returns false → Mesa's "DRI2: failed to get compatible render
    // device". Real files give the scan both minors; open/stat still route
    // through the pseudo-device path by name.
    let _ = vfs.mkdir("/dev/dri");
    for node in ["card0", "renderD128"] {
        vfs.mount(
            &alloc::format!("/dev/dri/{}", node),
            Arc::new(Mutex::new(RamFile::from_bytes(b"" as &[u8]))),
        );
    }

    // PTY nodes for glibc forkpty/openpty (weston-terminal). Opens are
    // rewritten to `pty:ptmx` / `pty:pts/N` in the Linux ABI; dentries make
    // access()/stat succeed before the open rewrite.
    let _ = vfs.mkdir("/dev/pts");
    vfs.mount(
        "/dev/ptmx",
        Arc::new(Mutex::new(RamFile::from_bytes(b"" as &[u8]))),
    );

    // evdev input devices: /dev/input/event0 (keyboard, 13:64) and
    // /dev/input/event1 (mouse, 13:65). Same pattern as /dev/dri — real
    // dentries for libudev's /sys/class/input scan plus pseudo-device
    // stat/open/read/ioctl routing by path.
    let _ = vfs.mkdir("/dev/input");
    for node in ["event0", "event1"] {
        vfs.mount(
            &alloc::format!("/dev/input/{}", node),
            Arc::new(Mutex::new(RamFile::from_bytes(b"" as &[u8]))),
        );
    }
    for dir in [
        "/sys/bus/input",
        "/sys/class/input",
        "/sys/class/input/event0",
        "/sys/class/input/event1",
        // Parent input devices — real dirs that the eventN/device virtual
        // symlinks resolve to. libudev walks parent chains for ID_SEAT.
        "/sys/class/input/input0",
        "/sys/class/input/input1",
        "/sys/dev/char/13:64",
        "/sys/dev/char/13:65",
    ] {
        let _ = vfs.mkdir(dir);
    }
    // uevent KEY=VALUE pairs become libudev device properties. ID_INPUT*/
    // ID_SEAT/ID_FOR_SEAT are what libinput's udev backend uses to assign
    // devices to a seat; DEVNAME gives the /dev/input/eventN node.
    let uevent_kbd = b"MAJOR=13\nMINOR=64\nDEVNAME=input/event0\nDEVTYPE=input_device\nNAME=\"ZiqaKeyboard\"\nPHYS=\"isa0060/serio0/input0\"\nUNIQ=\"\"\nMODALIAS=\"input:b0000v0000p0000e0001-e0,1,4,11,12,13,14,15,k110,111\"\nID_INPUT=1\nID_INPUT_KEYBOARD=1\nID_FOR_SEAT=seat0\nID_SEAT=seat0\n" as &[u8];
    let uevent_mouse = b"MAJOR=13\nMINOR=65\nDEVNAME=input/event1\nDEVTYPE=input_device\nNAME=\"ZiqaMouse\"\nPHYS=\"isa0060/serio1/input0\"\nUNIQ=\"\"\nMODALIAS=\"input:b0000v0000p0000e0002-e0,1,2,4,k110,111,112\"\nID_INPUT=1\nID_INPUT_MOUSE=1\nID_FOR_SEAT=seat0\nID_SEAT=seat0\n" as &[u8];
    // Parent device uevents: no DEVNAME/MINOR (no dev node of their own),
    // but carry ID_INPUT/ID_SEAT so the parent walk sees the seat tags.
    let uevent_kbd_parent = b"NAME=\"ZiqaKeyboard\"\nPHYS=\"isa0060/serio0/input0\"\nUNIQ=\"\"\nMODALIAS=\"input:b0000v0000p0000e0001-e0,1,4,11,12,13,14,15,k110,111\"\nID_INPUT=1\nID_INPUT_KEYBOARD=1\nID_FOR_SEAT=seat0\nID_SEAT=seat0\n" as &[u8];
    let uevent_mouse_parent = b"NAME=\"ZiqaMouse\"\nPHYS=\"isa0060/serio1/input0\"\nUNIQ=\"\"\nMODALIAS=\"input:b0000v0000p0000e0002-e0,1,2,4,k110,111,112\"\nID_INPUT=1\nID_INPUT_MOUSE=1\nID_FOR_SEAT=seat0\nID_SEAT=seat0\n" as &[u8];
    for (path, contents) in [
        ("/sys/class/input/event0/uevent", uevent_kbd),
        ("/sys/class/input/event1/uevent", uevent_mouse),
        ("/sys/class/input/input0/uevent", uevent_kbd_parent),
        ("/sys/class/input/input1/uevent", uevent_mouse_parent),
        ("/sys/dev/char/13:64/uevent", uevent_kbd),
        ("/sys/dev/char/13:65/uevent", uevent_mouse),
    ] {
        vfs.mount(path, Arc::new(Mutex::new(RamFile::from_bytes(contents))));
    }

    // libudev marks a device "initialized" only when a udev database record
    // exists at /run/udev/data/<id> (sd-device.c device_read_db_internal:
    // id is "c<maj>:<min>" for char devices). Without udevd there are no
    // records, so libinput's udev backend skips every device as
    // "unconfigured". Seed minimal records: V=database version,
    // I=usec-initialized timestamp, S=devlink under /dev.
    for dir in ["/run", "/run/udev", "/run/udev/data", "/run/fontconfig"] {
        let _ = vfs.mkdir(dir);
    }
    // (db path suffix, devlink value)
    for (id, devlink) in [
        ("c13:64", "input/event0"),
        ("c13:65", "input/event1"),
        ("c226:0", "dri/card0"),
        ("c226:128", "dri/renderD128"),
    ] {
        let rec = alloc::format!("V:1\nI:1700000000000000\nS:{}\n", devlink);
        vfs.mount(
            &alloc::format!("/run/udev/data/{}", id),
            Arc::new(Mutex::new(RamFile::from_bytes(rec.as_bytes()))),
        );
    }
}

fn kernel_main(boot_info: &'static BootInfo) -> ! {
    // Enable early heap for very early allocations (e.g. VFS init if called here)
    unsafe {
        ziqa_kernel::memory::heap::init_early_heap();
    }

    // Enable SSE support in CR4 early
    unsafe {
        use x86_64::registers::control::{Cr4, Cr4Flags};
        let cpuid1 = core::arch::x86_64::__cpuid(1);
        let mut cr4 = Cr4::read();
        cr4 |= Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE;
        // OSXSAVE/XSAVE state only when CPUID advertises it — writing a
        // reserved CR4 bit or executing xsetbv without support is a #GP
        // before the serial port exists (silent boot death).
        let osxsave = cpuid1.ecx & (1 << 27) != 0;
        let avx = cpuid1.ecx & (1 << 28) != 0;
        if osxsave {
            cr4 |= Cr4Flags::OSXSAVE;
        }
        Cr4::write(cr4);

        if osxsave {
            // XCR0: x87+SSE always; AVX only when CPUID advertises it.
            // Without OSXSAVE/XCR0 every xgetbv/xsave in userspace #GPs —
            // that is what killed dri_gbm/gallium init.
            let mut xcr0: u32 = 0x3; // XFEATURE_MASK_FPSSE
            if avx {
                xcr0 |= 0x4; // XFEATURE_MASK_AVX
            }
            core::arch::asm!("xsetbv", in("ecx") 0u32, in("eax") xcr0, in("edx") 0u32);
        }
    }

    let mut serial = unsafe { uart_16550::SerialPort::new(0x3f8) };
    serial.init();
    let _ = core::fmt::Write::write_str(&mut serial, "=== KERNEL_MAIN ENTRY ===\n");
    let (frame, _) = x86_64::registers::control::Cr3::read();
    ziqa_kernel::process::scheduler::KERNEL_CR3.store(
        frame.start_address().as_u64(),
        core::sync::atomic::Ordering::SeqCst,
    );
    // 1. Core Init
    ziqa_kernel::init(boot_info);

    // Initialize VFS after core init (heap is ready)
    ziqa_kernel::fs::vfs::VFS.write().init();
    populate_sysfs();
    KLOG.lock().min_level = Level::Debug;
    ziqa_kernel::klog!(Level::Info, "ZiqaKernel v1.0 booting");

    // 2. Subsystem Init
    ziqa_kernel::scheme::init();
    #[cfg(feature = "wayland")]
    {
        ziqa_kernel::wayland::init();
        crate::println!(" ~ Wayland ............................. initialized");
    }
    init_subsystems();

    // 3. Service/FS Setup
    init_services();

    // ── GPU Display / Compositor Init ───────────────────────────────────
    section("Display");
    #[cfg(not(feature = "you-shell-checkpoint"))]
    let mut compositor_display = false;
    let _display_ok = if ziqa_kernel::drivers::virtio_gpu::init_display() {
        ziqa_kernel::process::scheduler::spawn_kthread(
            ziqa_kernel::drivers::virtio_gpu::gpu_ipc_listener,
            core::ptr::null(),
        );
        crate::println!(" ~ VirtIO GPU display ................... ready");
        #[cfg(not(feature = "you-shell-checkpoint"))]
        {
            compositor_display = true;
        }
        true
    } else if ziqa_kernel::drivers::framebuffer::is_bga_available()
        || ziqa_kernel::drivers::framebuffer::init_bga()
    {
        crate::println!(" ~ BGA Display .......................... ready");
        #[cfg(not(feature = "you-shell-checkpoint"))]
        {
            compositor_display = true;
        }
        true
    } else {
        crate::println!(" ~ VirtIO GPU / BGA Display ............ not available");
        false
    };
    #[cfg(feature = "you-shell-checkpoint")]
    {
        ziqa_kernel::you_shell_checkpoint::run_shell_loop();
    }
    // When the `orbital` feature is enabled, the embedded Orbital userspace
    // compositor owns the BGA framebuffer directly (ziqa-bga-direct). Spawning
    // the in-kernel compositor here too leaves both renderers painting the same
    // framebuffer → flicker/tearing and two cursors fighting over the cursor
    // sprite. `ul-test` boots real userspace compositors (Weston/Hyprland) that
    // need exclusive DRM/BGA ownership — keep the in-kernel painter off.
    // Only spawn the kernel compositor for the headless/no-orbital path.
    // `kernel-compositor` is the explicit opt-in for harnesses that run
    // ul-test without a userspace compositor (e.g. wayland-smoke needs a
    // presentation target for the Wayland server's surfaces).
    #[cfg(not(feature = "you-shell-checkpoint"))]
    if compositor_display
        && !cfg!(feature = "orbital")
        && (!cfg!(feature = "ul-test") || cfg!(feature = "kernel-compositor"))
    {
        ziqa_kernel::process::scheduler::spawn_kthread(
            ziqa_kernel::userspace::compositor::compositor_main,
            core::ptr::null(),
        );
        ziqa_kernel::drivers::fb_console::GPU_CONSOLE_ACTIVE
            .store(false, core::sync::atomic::Ordering::SeqCst);
    }
    // The Wayland display socket is independent of the kernel compositor:
    // clients connect, get a registry, and push pixels forward. The in-kernel
    // compositor is only one consumer of it — Weston / userspace compositors
    // are others — so bind the socket whenever the `wayland` feature is on,
    // even when `ul-test` keeps the kernel painter off BGA.
    #[cfg(feature = "wayland")]
    {
        ziqa_kernel::wayland::spawn_server();
        crate::println!(" ~ Wayland server ....................... listening on /run/wayland-0");
    }
    // ul-test: Weston/Hyprland own BGA. If GPU_CONSOLE_ACTIVE stays true,
    // every println (VFS scheme spam, etc.) paints Tokyo Night over the
    // DRM present and the QEMU window only shows scrolling kernel text.
    #[cfg(feature = "ul-test")]
    {
        ziqa_kernel::drivers::fb_console::GPU_CONSOLE_ACTIVE
            .store(false, core::sync::atomic::Ordering::SeqCst);
    }
    set_fg(Color::White);

    // 4. Verification/Demos
    run_verification();

    // 5. Startup and shell
    // Run startup with preemption disabled so the boot process completes
    // initialization (driver spawning, FS mounting, etc.) without being
    // preempted by the timer into a newly-spawned process.
    run_startup(_display_ok && !cfg!(feature = "orbital"));

    #[cfg(feature = "ul-test")]
    {
        // Headless acceptance run: no interactive shell (its keyboard poll
        // blocks preemption). Let the scheduled test process run to completion.
        ziqa_kernel::process::scheduler::enable_preemption();
        loop {
            x86_64::instructions::hlt();
        }
    }

    #[cfg(not(feature = "ul-test"))]
    ziqa_kernel::shell::start();
}

fn set_fg(c: Color) {
    vga::WRITER.lock().set_color(c, Color::Black);
}

fn section(title: &str) {
    set_fg(Color::LightCyan);
    println!("");
    println!("── {} ──", title);
    set_fg(Color::White);
}

fn init_subsystems() {
    set_fg(Color::LightGreen);
    #[cfg(feature = "net")]
    ziqa_kernel::net::init();
    ziqa_kernel::drivers::keyboard::init();
    ziqa_kernel::drivers::ps2_mouse::init();
    #[cfg(target_arch = "x86_64")]
    {
        let epoch = ziqa_kernel::drivers::rtc::now_epoch_secs();
        println!("[RTC] epoch={} UTC", epoch);
    }
    set_fg(Color::White);
    #[cfg(not(feature = "skip-self-tests"))]
    {
        section("Self-tests");
        ziqa_kernel::tests::run_all();
    }
    #[cfg(feature = "skip-self-tests")]
    {
        section("Self-tests");
        println!(" ~ skipped for GUI boot");
    }
    #[cfg(feature = "soak")]
    {
        section("Soak");
        ziqa_kernel::soak::run();
    }
}

fn init_services() {
    section("Services");
    // VFS & RamFS Setup
    {
        let mut vfs = VFS.write();
        let demo_file = Arc::new(Mutex::new(RamFile::new()));
        {
            let mut file = demo_file.lock();
            let _ = ziqa_kernel::fs::File::write(&mut *file, b"Welcome to ZiqaKernel v0.7!\n", 0);
        }
        vfs.mount("/etc/motd", demo_file);
        vfs.mount(
            "/bin/test",
            Arc::new(Mutex::new(RamFile::from_bytes(include_bytes!(
                "../assets/test_elf.bin"
            )))),
        );
        #[cfg(feature = "wasm")]
        vfs.mount(
            "/bin/hello.wasm",
            Arc::new(Mutex::new(RamFile::from_bytes(
                ziqa_kernel::abi::wasm::TEST_WASM,
            ))),
        );
        #[cfg(feature = "orbital")]
        {
            let compressed = include_bytes!("../assets/orbital.elf.lz4");
            let decompressed = lz4_flex::decompress_size_prepended(compressed).unwrap_or_default();
            vfs.mount(
                "/bin/orbital",
                Arc::new(Mutex::new(RamFile::from_bytes(&decompressed))),
            );
        }
        #[cfg(feature = "busybox")]
        vfs.mount(
            "/bin/busybox",
            Arc::new(Mutex::new(RamFile::from_bytes(include_bytes!(
                "../userspace/busybox-1.36.1/busybox"
            )))),
        );
        // Keyboard driver
        vfs.mount(
            "/bin/keyboard_driver",
            Arc::new(Mutex::new(RamFile::from_bytes(include_bytes!(
                "../userspace/keyboard_driver.elf"
            )))),
        );
        // Verification script
        vfs.mount(
            "/bin/test.sh",
            Arc::new(Mutex::new(RamFile::from_bytes(include_bytes!(
                "../userspace/hush_test.sh"
            )))),
        );

        // Doom ELF binary (compiled by build.zig from src/zig/doom_port.zig)
        #[cfg(feature = "games")]
        vfs.mount(
            "/bin/doom",
            Arc::new(Mutex::new(RamFile::from_bytes(include_bytes!(
                "../zig-out/bin/doom"
            )))),
        );
    }

    // Disk filesystems — always mounted
    {
        block_registry::print_devices();
        if let Some(entry) = block_registry::first() {
            let disk = entry.device.clone();
            println!(
                " ~ root disk .......................... /dev/{} ({})",
                entry.name, entry.driver
            );
            #[cfg(feature = "fat32")]
            let fat32_mounted = {
                use ziqa_kernel::fs::fat32;
                if let Some((start, _size)) = fat32::find_fat32_partition(&*disk) {
                    println!(" ~ FAT32 partition found at sector {}", start);
                    match fat32::mount_fat32(disk.clone(), start, "/fat") {
                        Ok(()) => {
                            ziqa_kernel::fs::vfs::register_mount(
                                &alloc::format!("/dev/{}", entry.name),
                                "/fat",
                                "fat32",
                            );
                            println!(" ~ FAT32 ............................. mounted at /fat");
                            true
                        }
                        Err(e) => {
                            println!(" ~ FAT32 mount failed: {}", e);
                            false
                        }
                    }
                } else {
                    false
                }
            };
            #[cfg(not(feature = "fat32"))]
            let fat32_mounted = false;
            #[cfg(feature = "ziqafs")]
            {
                let ziqafs_result = ZiqaFs::mount(disk.clone());
                if let Ok(ziqafs) = ziqafs_result {
                    ziqa_kernel::fs::ziqafs::mount_into_vfs(&ziqafs);
                    ziqa_kernel::fs::vfs::register_mount(
                        &alloc::format!("/dev/{}", entry.name),
                        "/disk",
                        "ziqafs",
                    );
                    println!(" ~ ZiqaFS ............................. mounted at /disk");
                } else if !fat32_mounted {
                    // No filesystem found: never auto-format. A boot must not
                    // destroy existing disk contents; use `make fat-disk`.
                    println!(
                        " ~ ZiqaFS ............................. not detected (auto-formatting disabled)"
                    );
                } else {
                    println!(
                        " ~ ZiqaFS ............................. skipped (FAT32 detected; disk protected from formatting)"
                    );
                }
            }
            #[cfg(not(feature = "ziqafs"))]
            if !fat32_mounted {
                println!(" ~ ZiqaFS ............................. skipped (feature disabled)");
            }
        } else {
            println!(" ~ block devices ...................... none found; skipping disk FS");
        }
    }

    // Microkernel Transition: Grant Hardware Access Capability.
    // Must run inside the closure-based helper so the process lock is
    // held with interrupts DISABLED — otherwise the APIC timer ISR
    // spins on the same lock and deadlocks the kernel.
    let granted = ziqa_kernel::process::scheduler::with_current_task_mut(|p| {
        p.capabilities.grant(
            ziqa_kernel::capability::ResourceKind::DeviceIo,
            ziqa_kernel::capability::Permissions::full(),
            0,
            None,
        );
    });
    if granted.is_some() {
        println!(" ~ DeviceIo Capability ................ granted to init");
    } else {
        println!(" ~ DeviceIo Capability ................ NOT granted (no current task)");
    }

    set_fg(Color::White);
}

fn run_verification() {
    section("Verification");
    // Verification logic omitted for brevity, but this is now encapsulated
}

#[cfg(feature = "games")]
fn verify_logger(_arg: *const ()) {
    // Yield 10 times to let the compositor and demo client run
    for _ in 0..10 {
        ziqa_kernel::process::scheduler::yield_now();
    }
    crate::println!("\n── Verification Log Dump ──");
    ziqa_kernel::klog::KLOG.lock().dump();
    crate::println!("───────────────────────────\n");
}
/// Cached result of the disk-Orbital probe. Stores None when absent.
static ORBITAL_DISK_CACHE: spin::Once<Option<alloc::vec::Vec<u8>>> = spin::Once::new();

fn compatible_orbital_on_disk() -> Option<alloc::vec::Vec<u8>> {
    ORBITAL_DISK_CACHE
        .call_once(|| {
            ziqa_kernel::fs::vfs::VFS
                .read()
                .read_raw_all("/fat/bin/orbital.elf")
                .ok()
        })
        .clone()
}
/// Headless userland acceptance harness (feature `ul-test`).
///
/// Reads `/fat/UL-TEST.CMD` ("<file> [args...]"), loads `/fat/<file>` and
/// spawns it through the Linux ABI with argv/envp. The host script boots QEMU,
/// waits for the program's `ULPASS` marker on serial, and fails on timeout.
#[cfg(feature = "ul-test")]
fn run_ul_test() {
    use alloc::vec::Vec;

    // Two explicit scopes: a read guard must never overlap another read guard
    // on the same RwLock. `.or_else(|| vfs_read()...)` kept the first guard's
    // temporary alive inside the closure, so the second acquisition leaked and
    // every later VFS writer (file creation) blocked forever.
    let from_fat = {
        let attempt = {
            let vfs = ziqa_kernel::fs::vfs::VFS.read();
            vfs.read_raw_all("/fat/ul-test.cmd")
        };
        match attempt {
            Ok(v) => Ok(v),
            Err(_) => {
                let vfs = ziqa_kernel::fs::vfs::VFS.read();
                vfs.read_raw_all("/fat/UL-TEST.CMD")
            }
        }
    };
    let (file, bin, argv, envp) = if let Ok(cmd) = from_fat {
        let text = core::str::from_utf8(&cmd).unwrap_or("");
        let mut words: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        let mut cur = alloc::string::String::new();
        let mut quote: u8 = 0;
        let mut have = false;
        for c in text.bytes() {
            if quote != 0 {
                if c == quote {
                    quote = 0;
                } else {
                    cur.push(c as char);
                    have = true;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
                have = true;
            } else if c.is_ascii_whitespace() {
                if have {
                    words.push(core::mem::take(&mut cur));
                    have = false;
                }
            } else {
                cur.push(c as char);
                have = true;
            }
        }
        if have {
            words.push(cur);
        }
        let mut words = words.into_iter();
        let file = match words.next() {
            Some(f) if !f.is_empty() => f,
            _ => return,
        };
        let path = alloc::format!("/fat/{}", file);
        let bin = match {
            let vfs = ziqa_kernel::fs::vfs::VFS.read();
            vfs.read_raw_all(&path)
        } {
            Ok(v) => v,
            Err(e) => {
                println!("[UL] FAIL read {} err={:?}", path, e);
                return;
            }
        };
        let mut argv: Vec<Vec<u8>> = alloc::vec![file.as_bytes().to_vec()];
        for w in words {
            argv.push(w.into_bytes());
        }
        // Hyprland/glibc bring-up needs libc.so.6 preloaded ahead of dependent
        // libs (IFUNC relocation ordering). Musl images typically lack it, so
        // preload only when present to avoid loader errors.
        let ld_preload = if ziqa_kernel::fs::vfs::VFS
            .read()
            .read_raw_all("/fat/lib/libc.so.6")
            .is_ok()
        {
            b"LD_PRELOAD=/fat/lib/libc.so.6:/fat/lib/udev_shim.so".to_vec()
        } else {
            b"LD_PRELOAD=".to_vec()
        };
        let envp: Vec<Vec<u8>> = alloc::vec![
            b"PATH=/:/fat:/bin".to_vec(),
            b"HOME=/".to_vec(),
            b"TERM=serial".to_vec(),
            b"LD_LIBRARY_PATH=/fat/lib:/fat/bin".to_vec(),
            ld_preload,
            b"GLIBC_TUNABLES=glibc.rtld.dynamic_sort=2".to_vec(),
            // Unix sockets + lockfiles need a writable, 0700 directory with
            // long filenames. FAT gives 0755 and rejects names like
            // "wayland-0.lock", which is exactly what wayland-server creates.
            // /run is ramfs: mkdir + create work there, and stat reports 0700
            // for /run subtrees (see sys_stat). Mirrors Linux /run/user/$UID.
            b"XDG_RUNTIME_DIR=/run".to_vec(),
            // Config home must live on the writable FAT mount; HOME=/ resolves
            // to //.config which the VFS cannot create ("Not a directory"),
            // making initConfigManager() fail → exit(1) before backend init.
            b"XDG_CONFIG_HOME=/fat/xdg/config".to_vec(),
            // Single-seat kernel: no seatd/logind exists, so libseat's
            // seatd/logind backends fail and Aquamarine's DRM backend dies
            // before touching /dev/dri. The noop backend opens devices
            // directly — exactly what a one-seat system needs.
            b"LIBSEAT_BACKEND=noop".to_vec(),
            // Our virtio_gpu DRM node has no real GPU; kms_swrast (llvmpipe
            // over dumb buffers) is the only usable GL driver. Force Mesa's
            // loader to pick it regardless of the reported kernel driver.
            b"MESA_LOADER_DRIVER_OVERRIDE=kms_swrast".to_vec(),
            // Mesa's loader searches compiled-in dirs (/usr/lib/dri, ...) for
            // *_dri.so — none exist here; point it at the FAT copy.
            b"LIBGL_DRIVERS_PATH=/fat/lib/dri".to_vec(),
            // GBM loads its backend (dri_gbm.so) from its own search path,
            // separate from LIBGL_DRIVERS_PATH.
            b"GBM_BACKENDS_PATH=/fat/lib/gbm".to_vec(),
            // libglvnd's compiled-in vendor dirs (/etc/glvnd, /usr/share/glvnd)
            // live on the ramfs root, not the FAT mount — point it at the FAT
            // copy of 50_mesa.json or libEGL has no vendor and init fails.
            b"__EGL_VENDOR_LIBRARY_DIRS=/fat/glvnd".to_vec(),
            // xkbcommon's compiled-in search path (/usr/share/xkeyboard-config-2)
            // doesn't exist in the guest; point it at the staged rules data or
            // keymap compilation fails and Hyprland SIGSEGVs on the null keymap.
            b"XKB_CONFIG_ROOT=/fat/xkb".to_vec(),
            // weston-keyboard / desktop-shell call FcInit; without a config
            // file fontconfig prints "Cannot load default config file" and
            // SIGABRTs. sys_open does not remap /etc→/fat/etc, so point at
            // the staged FAT copy with an absolute /fat path. Fonts themselves
            // live under /fat/usr/share/fonts (8.3 names; LFN broken).
            b"FONTCONFIG_FILE=/fat/etc/fonts/fonts.conf".to_vec(),
            b"FONTCONFIG_PATH=/fat/etc/fonts".to_vec(),
            // weston-terminal forkpty → exe SHELL; default /bin/sh is missing
            // on FAT, so point at the staged bash copy.
            b"SHELL=/fat/bin/sh".to_vec(),
            // Explicit fork+shell for wterm (NOFORK=1 is the empty-window probe).
            b"ZIQA_WTERM_NOFORK=0".to_vec(),
            // Icon/cursor themes live under $XDG_DATA_DIRS/icons; the guest
            // rootfs has no /usr/share/icons, so prepend the FAT share dir or
            // Hyprland's cursor-theme probe loops forever on ENOENT.
            b"XDG_DATA_DIRS=/fat/share:/usr/local/share:/usr/share".to_vec(),
            // Tiny one-arrow theme (scripts/weston-desktop-wterm.py). Bibata
            // under TCG was multi-minute and forced ziqa.skip-cursors → no mouse.
            b"XCURSOR_THEME=ziqa".to_vec(),
            b"XCURSOR_SIZE=24".to_vec(),
            // XCURSOR_PATH overrides the whole search path — without it
            // libXcursor probes ~/.icons, /usr/share/icons and /usr/share/pixmaps
            // for every cursor AND every inherited theme, ~16 ENOENT lookups per
            // cursor under TCG. Point it at the one dir that has the theme.
            b"XCURSOR_PATH=/fat/share/icons".to_vec(),
            // Quiet Mesa/udev spam — serial flood was a real desktop lag source.
            b"LIBGL_DEBUG=".to_vec(),
            b"SYSTEMD_LOG_LEVEL=warning".to_vec(),
            b"SYSTEMD_LOG_TARGET=console".to_vec(),
        ];
        for e in ziqa_kernel::fs::vfs::VFS.read().list_dir("/fat") {
            println!("[UL] fat: {}", e);
        }
        (file, bin, argv, envp)
    } else {
        println!("[UL] cmd not on /fat; using embedded static musl test");
        let file = alloc::string::String::from("ulpass.elf");
        let bin = include_bytes!("../assets/ulpass.elf").to_vec();
        let argv = alloc::vec![b"ulpass.elf".to_vec()];
        let envp = alloc::vec![b"PATH=/".to_vec(), b"TERM=serial".to_vec()];
        (file, bin, argv, envp)
    };
    println!(
        "[UL] LOAD {} ({} bytes) argv={}",
        file,
        bin.len(),
        argv.len()
    );
    match ziqa_kernel::process::scheduler::spawn_elf_with_args(bin, argv, envp) {
        Some(pid) => {
            // Bring-up harness runs real Linux userspace (Hyprland, DRM probes)
            // that needs DeviceIo for KMS ioctls; same grant shell spawns get.
            ziqa_kernel::process::scheduler::with_process_mut(pid, |proc| {
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::DeviceIo,
                    ziqa_kernel::capability::Permissions::full(),
                    0,
                    None,
                );
                // Bring-up harness: probes read /fat files directly; the
                // capability model would otherwise deny sys_read.
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::File,
                    ziqa_kernel::capability::Permissions::read_only(),
                    0,
                    None,
                );
            });
            println!("[UL] RUN {} pid={}", file, pid.0)
        }
        None => println!("[UL] FAIL spawn {}", file),
    }
}

fn run_startup(kernel_compositor_active: bool) {
    ziqa_kernel::drivers::uart::VGA_ENABLED.store(true, core::sync::atomic::Ordering::Relaxed);
    section("Startup");
    set_fg(Color::LightGreen);

    // Spawn the built-in test ELF as a user process during normal self-test boots.
    #[cfg(all(not(feature = "skip-self-tests"), not(feature = "orbital")))]
    {
        let binary = include_bytes!("../assets/test_elf.bin");
        ziqa_kernel::process::scheduler::spawn_elf(binary);
    }

    // Spawn built-in compositor demo client (kernel thread)
    #[cfg(feature = "games")]
    {
        ziqa_kernel::process::scheduler::spawn_kthread(
            ziqa_kernel::userspace::demo_client::demo_client_main,
            core::ptr::null(),
        );
    }

    // Spawn verification log dumper
    #[cfg(feature = "games")]
    {
        ziqa_kernel::process::scheduler::spawn_kthread(verify_logger, core::ptr::null());
    }

    // The GUI path uses OrbitalBridge input; don't schedule the standalone
    // userspace keyboard driver ahead of Orbital.
    #[cfg(not(feature = "orbital"))]
    {
        let kb_driver_bin = include_bytes!("../userspace/keyboard_driver.elf");
        if let Some(pid) = ziqa_kernel::process::scheduler::spawn_elf(kb_driver_bin) {
            ziqa_kernel::process::scheduler::with_process_mut(pid, |proc| {
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::DeviceIo,
                    ziqa_kernel::capability::Permissions::full(),
                    0,
                    None,
                );
            });
        }
    }
    // Spawn Doom as a user-space process
    #[cfg(feature = "games")]
    {
        let doom_binary = include_bytes!("../zig-out/bin/doom");
        ziqa_kernel::process::scheduler::spawn_elf(doom_binary);
    }

    let orbital_disk_state = if !cfg!(feature = "orbital") && !kernel_compositor_active {
        compatible_orbital_on_disk()
    } else {
        None
    };

    let spawned_orbital = if let Some(orbital_data) = orbital_disk_state {
        println!(" ~ Found Orbital GUI on disk, spawning...");
        if let Some(pid) = ziqa_kernel::process::scheduler::spawn_redox_elf_from_vec(orbital_data) {
            ziqa_kernel::process::scheduler::with_process_mut(pid, |proc| {
                let full = ziqa_kernel::capability::Permissions::full();
                proc.capabilities
                    .grant(ziqa_kernel::capability::ResourceKind::File, full, 0, None);
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::Memory,
                    full,
                    0,
                    None,
                );
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::DeviceIo,
                    full,
                    0,
                    None,
                );
                proc.capabilities.grant(
                    ziqa_kernel::capability::ResourceKind::IpcChannel,
                    full,
                    0,
                    None,
                );
            });
            // Orbital owns the display — stop FbConsole writes to avoid corruption.
            ziqa_kernel::drivers::fb_console::GPU_CONSOLE_ACTIVE
                .store(false, core::sync::atomic::Ordering::SeqCst);
            println!(" ✓ Orbital GUI spawned (PID={})", pid.0);
            true
        } else {
            println!(" ✗ Failed to spawn Orbital GUI from disk");
            false
        }
    } else {
        false
    };

    if !spawned_orbital {
        #[cfg(all(feature = "orbital", not(feature = "ul-test")))]
        {
            let compressed = include_bytes!("../assets/orbital.elf.lz4");
            if let Ok(decompressed) = lz4_flex::decompress_size_prepended(compressed) {
                if let Some(pid) =
                    ziqa_kernel::process::scheduler::spawn_redox_elf_from_vec(decompressed)
                {
                    ziqa_kernel::process::scheduler::with_process_mut(pid, |proc| {
                        let full = ziqa_kernel::capability::Permissions::full();
                        proc.capabilities.grant(
                            ziqa_kernel::capability::ResourceKind::File,
                            full,
                            0,
                            None,
                        );
                        proc.capabilities.grant(
                            ziqa_kernel::capability::ResourceKind::Memory,
                            full,
                            0,
                            None,
                        );
                        proc.capabilities.grant(
                            ziqa_kernel::capability::ResourceKind::DeviceIo,
                            full,
                            0,
                            None,
                        );
                        proc.capabilities.grant(
                            ziqa_kernel::capability::ResourceKind::IpcChannel,
                            full,
                            0,
                            None,
                        );
                    });
                    ziqa_kernel::drivers::fb_console::GPU_CONSOLE_ACTIVE
                        .store(false, core::sync::atomic::Ordering::SeqCst);
                    println!(" ✓ Embedded Ziqa Orbital GUI spawned (PID={})", pid.0);
                } else {
                    println!(" ✗ Failed to spawn embedded Ziqa Orbital GUI");
                }
            }
        }
    }
    #[cfg(all(not(feature = "orbital"), not(feature = "skip-self-tests")))]
    {
        let restored = ziqa_kernel::process::snapshot::restore_all_at_boot(include_bytes!(
            "../assets/test_elf.bin"
        ));
        if restored > 0 {
            set_fg(Color::LightGreen);
            println!(
                " ✓ Instant-on resume: {} processes restored from snapshot",
                restored
            );
            set_fg(Color::White);
        }
    }

    #[cfg(feature = "ul-test")]
    run_ul_test();

    println!(" ✓ ZiqaKernel v1.0 ready ................ type 'help' for shell");
    set_fg(Color::White);
    #[cfg(feature = "games")]
    {
        ziqa_kernel::klog::KLOG.lock().dump();
    }
    // Preemption will be enabled when the shell run loop starts.

    ziqa_kernel::boot_screen::show_boot_screen();
}
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[PANIC] {}", info);
    loop {
        x86_64::instructions::hlt();
    }
}
