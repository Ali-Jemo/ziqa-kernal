use core::sync::atomic::{AtomicBool, Ordering};
use x86_64::VirtAddr;
use x86_64::structures::gdt::{
    Descriptor, DescriptorFlags, GlobalDescriptorTable, SegmentSelector,
};
use x86_64::structures::tss::TaskStateSegment;

pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;
pub const MAX_CPUS: usize = 64;
const DF_STACK_SIZE: usize = 4096 * 5;

#[repr(C)]
struct CpuArchState {
    tss: TaskStateSegment,
    gdt: GlobalDescriptorTable,
    code: SegmentSelector,
    kdata: SegmentSelector,
    udata: SegmentSelector,
    ucode: SegmentSelector,
    tss_sel: SegmentSelector,
    ready: AtomicBool,
}

impl CpuArchState {
    const fn uninit() -> Self {
        Self {
            tss: TaskStateSegment::new(),
            gdt: GlobalDescriptorTable::new(),
            code: SegmentSelector::new(0, x86_64::PrivilegeLevel::Ring0),
            kdata: SegmentSelector::new(0, x86_64::PrivilegeLevel::Ring0),
            udata: SegmentSelector::new(0, x86_64::PrivilegeLevel::Ring3),
            ucode: SegmentSelector::new(0, x86_64::PrivilegeLevel::Ring3),
            tss_sel: SegmentSelector::new(0, x86_64::PrivilegeLevel::Ring0),
            ready: AtomicBool::new(false),
        }
    }
}

static mut CPU_ARCH: [CpuArchState; MAX_CPUS] = [const { CpuArchState::uninit() }; MAX_CPUS];
// Per-CPU double-fault IST stacks (stable addresses).
static mut DF_STACKS: [[u8; DF_STACK_SIZE]; MAX_CPUS] = [[0; DF_STACK_SIZE]; MAX_CPUS];

fn build(cpu: usize) {
    unsafe {
        let st = &mut *(&raw mut CPU_ARCH[cpu]);
        // TSS: per-CPU IST for double fault, per-CPU RSP0 set later.
        let df_base = (&raw const DF_STACKS[cpu]) as *const u8 as u64;
        st.tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] =
            VirtAddr::new(df_base + DF_STACK_SIZE as u64);
        st.tss.privilege_stack_table[0] = VirtAddr::new(0);

        st.code = st.gdt.add_entry(Descriptor::kernel_code_segment());
        let kdata_flags =
            DescriptorFlags::USER_SEGMENT | DescriptorFlags::PRESENT | DescriptorFlags::WRITABLE;
        st.kdata = st
            .gdt
            .add_entry(Descriptor::UserSegment(kdata_flags.bits()));
        let mut udata = st.gdt.add_entry(Descriptor::user_data_segment());
        udata.0 |= 3;
        st.udata = udata;
        let mut ucode = st.gdt.add_entry(Descriptor::user_code_segment());
        ucode.0 |= 3;
        st.ucode = ucode;
        let tss_ref: &'static TaskStateSegment = &*(&raw const st.tss);
        st.tss_sel = st.gdt.add_entry(Descriptor::tss_segment(tss_ref));
        st.ready.store(true, Ordering::Release);
    }
}

unsafe fn load_cpu(cpu: usize) {
    use x86_64::instructions::segmentation::{CS, DS, ES, SS, Segment};
    use x86_64::instructions::tables::load_tss;
    let st = unsafe { &*(&raw const CPU_ARCH[cpu]) };
    st.gdt.load();
    unsafe {
        CS::set_reg(st.code);
        DS::set_reg(st.kdata);
        ES::set_reg(st.kdata);
        SS::set_reg(st.kdata);
        load_tss(st.tss_sel);
    }
}

fn cpu_index() -> usize {
    // During very early BSP init, per-CPU/GS may not be ready; default to 0.
    let n = crate::arch::x86_64::per_cpu::cpu_count() as usize;
    if n <= 1 {
        return 0;
    }
    crate::arch::x86_64::per_cpu::current_cpu().cpu_id as usize
}

pub fn user_code_selector() -> SegmentSelector {
    unsafe { (*(&raw const CPU_ARCH[0])).ucode }
}

pub fn user_data_selector() -> SegmentSelector {
    unsafe { (*(&raw const CPU_ARCH[0])).udata }
}
pub fn kernel_data_selector() -> SegmentSelector {
    unsafe { (*(&raw const CPU_ARCH[0])).kdata }
}

pub fn init() {
    // Idempotent: `build` appends five descriptors, so a second call would
    // overflow the 8-entry GDT and panic.
    if !unsafe { CPU_ARCH[0].ready.load(Ordering::Acquire) } {
        build(0);
    }
    unsafe { load_cpu(0) };
}

/// Set RSP0 for ring3->ring0 transitions on the *current* CPU.
/// Critical for SMP: never write a shared TSS.
pub fn set_tss_stack(stack: VirtAddr) {
    let cpu = if unsafe { CPU_ARCH[0].ready.load(Ordering::Acquire) }
        && crate::arch::x86_64::per_cpu::cpu_count() > 1
    {
        crate::arch::x86_64::per_cpu::current_cpu().cpu_id as usize
    } else {
        0
    };
    if cpu >= MAX_CPUS {
        return;
    }
    unsafe {
        let st = &mut *(&raw mut CPU_ARCH[cpu]);
        // Never touch another CPU's TSS: a foreign RSP0 sends this CPU's
        // ring3 interrupts onto the wrong kernel stack and corrupts it.
        // Each CPU owns its TSS/GDT; before `init_ap` builds it there is
        // nothing safe to write here.
        if st.ready.load(Ordering::Acquire) {
            st.tss.privilege_stack_table[0] = stack;
        }
    }
}

/// Load per-CPU GDT/TSS on an application processor.
pub fn init_ap() {
    let cpu = cpu_index();
    if cpu >= MAX_CPUS {
        return;
    }
    if !unsafe { CPU_ARCH[cpu].ready.load(Ordering::Acquire) } {
        build(cpu);
    }
    unsafe { load_cpu(cpu) };
}
