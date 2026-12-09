use core::ptr::{read_volatile, write_volatile};

const IA32_APIC_BASE_MSR: u32 = 0x1B;

pub const LAPIC_ID: usize = 0x020;
pub const LAPIC_VERSION: usize = 0x030;
pub const LAPIC_TPR: usize = 0x080;
pub const LAPIC_APR: usize = 0x090;
pub const LAPIC_PPR: usize = 0x0A0;
pub const LAPIC_EOI: usize = 0x0B0;
pub const LAPIC_LDR: usize = 0x0D0;
pub const LAPIC_SVR: usize = 0x0F0;
pub const LAPIC_ISR_BASE: usize = 0x100;
pub const LAPIC_TMR_BASE: usize = 0x180;
pub const LAPIC_IRR_BASE: usize = 0x200;
pub const LAPIC_ICR_LOW: usize = 0x300;
pub const LAPIC_ICR_HIGH: usize = 0x310;
pub const LAPIC_LVT_TIMER: usize = 0x320;
pub const LAPIC_LVT_THERMAL: usize = 0x330;
pub const LAPIC_LVT_PERFMON: usize = 0x340;
pub const LAPIC_LVT_LINT0: usize = 0x350;
pub const LAPIC_LVT_LINT1: usize = 0x360;
pub const LAPIC_LVT_ERROR: usize = 0x370;
pub const LAPIC_TIMER_INITCNT: usize = 0x380;
pub const LAPIC_TIMER_CURCNT: usize = 0x390;
pub const LAPIC_TIMER_DIV: usize = 0x3E0;

const IOAPIC_IOREGSEL: usize = 0x00;
const IOAPIC_IOWIN: usize = 0x10;

const IOAPIC_VERSION: u32 = 0x01;
const IOAPIC_REDIR_TBL: u32 = 0x10;

pub static mut LAPIC_VADDR: u64 = 0;
pub static mut IOAPIC_VADDR: u64 = 0;

pub static mut IOAPIC_GSI_BASE: u32 = 0;
pub static mut IOAPIC_COUNT: u32 = 0;

#[derive(Debug, Clone, Copy)]
pub enum IcrDeliveryMode {
    Fixed = 0b000,
    LowestPriority = 0b001,
    SMI = 0b010,
    NMI = 0b100,
    INIT = 0b101,
    StartUp = 0b110,
}

#[derive(Debug, Clone, Copy)]
pub enum IcrDestShorthand {
    None = 0b00,
    Self_ = 0b01,
    AllIncludingSelf = 0b10,
    AllExcludingSelf = 0b11,
}

pub fn init(acpi: &crate::drivers::acpi::AcpiInfo) {
    let phys_offset = get_phys_offset();

    let lapic_phys = acpi.local_apic_address;
    let lapic_virt = phys_offset + lapic_phys;
    unsafe {
        LAPIC_VADDR = lapic_virt;
    }

    let ioapic_phys = acpi.io_apic_address as u64;
    let ioapic_virt = phys_offset + ioapic_phys;
    unsafe {
        IOAPIC_VADDR = ioapic_virt;
        IOAPIC_GSI_BASE = acpi.io_apic_gsi_base;
        IOAPIC_COUNT = read_ioapic(IOAPIC_VERSION) >> 16;
    }

    crate::klog!(
        crate::klog::Level::Info,
        "APIC: Local APIC at {:#x} (virt {:#x}), I/O APIC at {:#x} (virt {:#x}) ({} entries)",
        lapic_phys,
        lapic_virt,
        ioapic_phys,
        ioapic_virt,
        unsafe { IOAPIC_COUNT },
    );
}

pub fn enable() {
    write_lapic(LAPIC_TPR, 0);
    let svr = read_lapic(LAPIC_SVR);
    write_lapic(LAPIC_SVR, svr | 0x100 | SPURIOUS_VECTOR as u32);
    crate::klog!(
        crate::klog::Level::Info,
        "APIC: enabled (SVR={:#x})",
        svr | 0x100 | SPURIOUS_VECTOR as u32
    );
}

/// Mask every 8259 line once the APIC owns interrupt delivery. `init_pics`
/// already remapped the PICs, so this must NOT send ICW1: that resets IMR and
/// the vector base to 0, and an INTx pending at that moment (virtio-snd) was
/// delivered as vector 2 before ICW2 arrived -> #NP.
pub fn disable_pic() {
    unsafe {
        use x86_64::instructions::port::Port;
        Port::<u8>::new(0x21).write(0xFF);
        Port::<u8>::new(0xA1).write(0xFF);
    }
}

pub fn read_lapic(reg: usize) -> u32 {
    unsafe {
        let addr = (LAPIC_VADDR + reg as u64) as *const u32;
        read_volatile(addr)
    }
}

pub fn write_lapic(reg: usize, val: u32) {
    unsafe {
        let addr = (LAPIC_VADDR + reg as u64) as *mut u32;
        write_volatile(addr, val);
    }
}

pub fn eoi() {
    write_lapic(LAPIC_EOI, 0);
}

pub fn lapic_id() -> u32 {
    read_lapic(LAPIC_ID) >> 24
}

pub fn read_ioapic(reg: u32) -> u32 {
    unsafe {
        let select_addr = (IOAPIC_VADDR + IOAPIC_IOREGSEL as u64) as *mut u32;
        let win_addr = (IOAPIC_VADDR + IOAPIC_IOWIN as u64) as *mut u32;
        write_volatile(select_addr, reg);
        read_volatile(win_addr)
    }
}

pub fn write_ioapic(reg: u32, val: u32) {
    unsafe {
        let select_addr = (IOAPIC_VADDR + IOAPIC_IOREGSEL as u64) as *mut u32;
        let win_addr = (IOAPIC_VADDR + IOAPIC_IOWIN as u64) as *mut u32;
        write_volatile(select_addr, reg);
        write_volatile(win_addr, val);
    }
}

pub fn redirect_irq(irq: u8, vector: u8, apic_id: u32) {
    let entry = IOAPIC_REDIR_TBL + (irq as u32) * 2;
    let lo = vector as u32 | (0 << 8) | (0 << 11) | (0 << 13) | (0 << 15) | (0 << 16);
    let hi = (apic_id as u32) << 24;
    write_ioapic(entry, lo);
    write_ioapic(entry + 1, hi);
    crate::klog!(
        crate::klog::Level::Info,
        "IOAPIC: IRQ {} -> vector {} (dest APIC {})",
        irq,
        vector,
        apic_id,
    );
}

pub fn mask_irq(irq: u8) {
    let entry = IOAPIC_REDIR_TBL + (irq as u32) * 2;
    let lo = read_ioapic(entry);
    write_ioapic(entry, lo | (1 << 16));
}

pub fn unmask_irq(irq: u8) {
    let entry = IOAPIC_REDIR_TBL + (irq as u32) * 2;
    let lo = read_ioapic(entry);
    write_ioapic(entry, lo & !(1 << 16));
}

pub fn send_init_ipi(apic_id: u32) {
    write_lapic(LAPIC_ICR_HIGH, apic_id << 24);
    write_lapic(
        LAPIC_ICR_LOW,
        0x4000 | (IcrDeliveryMode::INIT as u32) << 8 | (1 << 14),
    );
    wait_icr_idle();
}

pub fn send_sipi(apic_id: u32, vector: u8) {
    // ICR[7:0] is the vector. SIPI starts the AP at vector << 12 (page 0x7 → 0x7000).
    // Delivery mode is bits 10:8. Level (bit 14) must be 1 except for INIT deassert.
    write_lapic(LAPIC_ICR_HIGH, apic_id << 24);
    write_lapic(
        LAPIC_ICR_LOW,
        (vector as u32) | ((IcrDeliveryMode::StartUp as u32) << 8) | (1 << 14),
    );
    wait_icr_idle();
}

pub fn send_ipi_fixed(apic_id: u32, vector: u8) {
    write_lapic(LAPIC_ICR_HIGH, apic_id << 24);
    write_lapic(
        LAPIC_ICR_LOW,
        (vector as u32) | ((IcrDeliveryMode::Fixed as u32) << 8) | (1 << 14),
    );
    wait_icr_idle();
}

pub fn send_ipi_broadcast(vector: u8, shorthand: IcrDestShorthand) {
    write_lapic(
        LAPIC_ICR_LOW,
        (vector as u32)
            | ((IcrDeliveryMode::Fixed as u32) << 8)
            | ((shorthand as u32) << 18)
            | (1 << 14),
    );
    wait_icr_idle();
}

fn wait_icr_idle() {
    // ponytail: bound the ICR-busy wait. INIT/SIPI IPIs don't need an ack, and
    // QEMU TCG's APIC emulation can leave the delivery-status bit stuck; an
    // unbounded spin here wedged SMP bringup entirely. 2M spins is ~ms on
    // real HW and still generous under TCG.
    let mut spins = 0u32;
    while read_lapic(LAPIC_ICR_LOW) & (1 << 12) != 0 {
        spins += 1;
        if spins == 2_000_000 {
            crate::println!(
                "[APIC-DBG] ICR busy stuck, ICR_LOW={:#x}",
                read_lapic(LAPIC_ICR_LOW)
            );
            break;
        }
        core::hint::spin_loop();
    }
}

/// Calibrate the LAPIC timer against the PIT channel 2 one-shot, the only
/// reliable free-running time base available this early in boot. The old
/// spin_loop-count calibration assumed ~500k pause instructions per ms,
/// which on CPUs where `pause` costs 100+ cycles made the periodic timer
/// fire at ~1-3 Hz instead of 100 Hz and left every sleep in the kernel
/// running ~30-100x too slow. Returns the LAPIC count for a 10 ms tick
/// (100 Hz), scaled from the measured `pit_ms` window.
pub fn calibrate_timer(pit_ms: u64) -> u32 {
    use x86_64::instructions::port::Port;

    let pit_ms = pit_ms.max(1);
    // PIT channel 2 runs at 1.193182 MHz; mode 0 (one-shot).
    let pit_freq = 1193182u64;
    let pit_ticks = ((pit_freq * pit_ms) / 1000).min(0xFFFF) as u16;

    // LVT timer: one-shot mode (bits 17:18 = 0b00), masked delivery
    // (bit 16) so no LAPIC timer interrupt fires during calibration.
    write_lapic(LAPIC_TIMER_DIV, 0x03); // divide by 16
    write_lapic(LAPIC_LVT_TIMER, (1 << 16) | TIMER_VECTOR as u32);
    write_lapic(LAPIC_TIMER_INITCNT, 0xFFFFFFFF);

    let elapsed = unsafe {
        let mut port_cmd = Port::<u8>::new(0x43);
        let mut port_ch2 = Port::<u8>::new(0x42);
        let mut port_gate = Port::<u8>::new(0x61);

        let gate_val = port_gate.read();
        // Disable speaker/gate, then arm channel 2 one-shot.
        port_gate.write(gate_val & !0x03);
        port_cmd.write(0xB0); // ch 2, lobyte/hibyte, mode 0, binary
        port_ch2.write((pit_ticks & 0xFF) as u8);
        port_ch2.write((pit_ticks >> 8) as u8);

        // Start counting: gate high.
        port_gate.write((gate_val & !0x02) | 0x01);

        // Wait for OUT2 (bit 5 of port 0x61) to go high.
        let mut timeout = 10_000_000usize;
        while (port_gate.read() & 0x20) == 0 && timeout > 0 {
            core::hint::spin_loop();
            timeout -= 1;
        }

        let count = read_lapic(LAPIC_TIMER_CURCNT);
        port_gate.write(gate_val);

        if timeout == 0 {
            0
        } else {
            0xFFFFFFFFu32.wrapping_sub(count)
        }
    };

    // Mask the LAPIC timer LVT entry again.
    write_lapic(LAPIC_LVT_TIMER, 1 << 16);

    if elapsed == 0 {
        // PIT calibration failed; fall back to a sane default (roughly a
        // 100 MHz LAPIC bus /16 = 6.25M counts per 10 ms tick).
        crate::klog!(
            crate::klog::Level::Warn,
            "APIC: PIT calibration failed; using fallback timer count"
        );
        return 6_250_000;
    }
    // Scale the measured window to the 10 ms tick (100 Hz).
    (((elapsed as u64) * 10) / pit_ms) as u32
}

pub fn start_periodic_timer(init_count: u32) {
    write_lapic(LAPIC_TIMER_DIV, 0x03);
    write_lapic(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | (1 << 17));
    write_lapic(LAPIC_TIMER_INITCNT, init_count);
    crate::klog!(
        crate::klog::Level::Info,
        "APIC: periodic timer started (init_count={})",
        init_count,
    );
}

#[inline(always)]
pub fn enable_lapic_in_bsp() {
    let msr_val = read_ia32_apic_base();
    write_ia32_apic_base(msr_val | 0x800);
}

fn read_ia32_apic_base() -> u64 {
    let hi: u32;
    let lo: u32;
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") IA32_APIC_BASE_MSR,
            out("eax") lo,
            out("edx") hi,
            options(nostack, preserves_flags),
        );
    }
    (hi as u64) << 32 | lo as u64
}

fn write_ia32_apic_base(val: u64) {
    let lo = val as u32;
    let hi = (val >> 32) as u32;
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") IA32_APIC_BASE_MSR,
            in("eax") lo,
            in("edx") hi,
            options(nostack, preserves_flags),
        );
    }
}

fn get_phys_offset() -> u64 {
    let guard = crate::BOOT_INFO.lock();
    guard
        .as_ref()
        .expect("BOOT_INFO not initialized before APIC init")
        .physical_memory_offset
}

pub const SPURIOUS_VECTOR: u8 = 0x30;
pub const TIMER_VECTOR: u8 = 0x20;
pub const ERROR_VECTOR: u8 = 0x31;

pub const IPI_RESCHEDULE_VECTOR: u8 = 0x34;
pub const IPI_TLB_SHOOTDOWN_VECTOR: u8 = 0x35;
pub const IPI_HALT_VECTOR: u8 = 0x36;
