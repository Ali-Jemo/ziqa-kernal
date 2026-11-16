/// ELF64 Loader for ZiqaKernel
///
/// Public surface: `load_elf(binary, process) -> Result<(), AbiError>`
///
/// Internal structure:
///   - `ElfBytes`  — bounds-checked cursor over the raw binary slice
///   - `parse_header` / `parse_phdr` — pure parsers, no I/O or logging
///   - `load_elf`  — the only function that logs; calls parsers then maps segments
use crate::abi::AbiError;
use crate::memory::{MemoryRegion, VirtAddr};
use crate::process::Process;
use crate::process::vma::Vma;

// ELF64 constants
const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PT_TLS: u32 = 7;
const PT_GNU_STACK: u32 = 0x6474e551;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

/// Safe base for loading/relocating user ELF images above the kernel low-half.
///
/// The kernel's low-half image (.text/.rodata/.data/.bss) ends well below this
/// (≈0xF54000 today). Prebuilt user ELFs linked at the traditional 0x400000
/// base land *inside* kernel .text, so map_or_replace swaps kernel code pages
/// for user pages in the child CR3 and the kernel then faults (SMEP
/// instruction-fetch) the moment it executes there. ET_DYN images are always
/// loaded here, and ET_EXEC images that actually collide with kernel-mapped
/// pages are slid up to this base; images already linked above the kernel load
/// in place.
///
/// ponytail: hardcoded 32 MiB; must stay above the kernel's linked low-half
/// extent. Revisit if the kernel image grows past this.
const USER_LOAD_MIN: u64 = 0x2000_0000;

// ── Cursor ────────────────────────────────────────────────────────────────────

/// Bounds-checked read cursor over a byte slice.
struct ElfBytes<'a> {
    data: &'a [u8],
}

impl<'a> ElfBytes<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn u16_at(&self, o: usize) -> Result<u16, AbiError> {
        self.data
            .get(o..o + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or(AbiError::ParseError)
    }
    fn u32_at(&self, o: usize) -> Result<u32, AbiError> {
        self.data
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or(AbiError::ParseError)
    }
    fn u64_at(&self, o: usize) -> Result<u64, AbiError> {
        self.data
            .get(o..o + 8)
            .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
            .ok_or(AbiError::ParseError)
    }
    fn len(&self) -> usize {
        self.data.len()
    }
}

// ── On-disk types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct Elf64Header {
    e_type: u16,
    e_entry: u64,
    e_phoff: u64,
    e_phentsize: u16,
    e_phnum: u16,
}

#[derive(Debug, Clone, Copy)]
struct Elf64Phdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

// ── Pure parsers (no logging) ─────────────────────────────────────────────────

fn parse_header(b: &ElfBytes) -> Result<Elf64Header, AbiError> {
    if b.len() < 64 {
        return Err(AbiError::ParseError);
    }
    if b.data[0..4] != ELF_MAGIC {
        return Err(AbiError::UnknownFormat);
    }
    if b.data[4] != ELFCLASS64 {
        return Err(AbiError::Other("Not 64-bit ELF"));
    }
    if b.data[5] != ELFDATA2LSB {
        return Err(AbiError::Other("Not little-endian ELF"));
    }
    let e_type = b.u16_at(16)?;
    let e_machine = b.u16_at(18)?;
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(AbiError::Other("Not executable ELF"));
    }
    if e_machine != EM_X86_64 {
        return Err(AbiError::Other("Not x86_64 ELF"));
    }
    Ok(Elf64Header {
        e_type,
        e_entry: b.u64_at(24)?,
        e_phoff: b.u64_at(32)?,
        e_phentsize: b.u16_at(54)?,
        e_phnum: b.u16_at(56)?,
    })
}

fn parse_phdr(b: &ElfBytes, offset: usize) -> Result<Elf64Phdr, AbiError> {
    if b.len() < offset + 56 {
        return Err(AbiError::ParseError);
    }
    Ok(Elf64Phdr {
        p_type: b.u32_at(offset)?,
        p_flags: b.u32_at(offset + 4)?,
        p_offset: b.u64_at(offset + 8)?,
        p_vaddr: b.u64_at(offset + 16)?,
        p_filesz: b.u64_at(offset + 32)?,
        p_memsz: b.u64_at(offset + 40)?,
        p_align: b.u64_at(offset + 48)?,
    })
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Load an ELF64 binary into a process.
///
pub fn load_elf(binary: &[u8], process: &mut Process) -> Result<(), AbiError> {
    let b = ElfBytes::new(binary);
    let hdr = parse_header(&b)?;

    process.interpreter = None;
    process.interp_base = None;
    process.tls_template = None;

    // ET_EXEC already contains absolute virtual addresses in e_entry/p_vaddr;
    // ET_DYN is position-independent and needs a kernel-chosen load base.
    //
    // ET_DYN is always placed at USER_LOAD_MIN (above the kernel low-half).
    // ET_EXEC is left in place UNLESS one of its PT_LOAD spans overlaps pages
    // already mapped in the process's cloned page table (the kernel's low-half
    // image). Only genuinely colliding images are slid above USER_LOAD_MIN by a
    // pure delta, so RIP-relative code keeps working; binaries already linked
    // above the kernel (e.g. 0x1000000) load in place untouched.
    let load_base = if hdr.e_type == ET_DYN {
        USER_LOAD_MIN
    } else {
        let mut min_vaddr = u64::MAX;
        let mut collides = false;
        for i in 0..hdr.e_phnum as usize {
            let ph_off = (hdr.e_phoff as usize)
                .saturating_add((i as u16).saturating_mul(hdr.e_phentsize) as usize);
            if let Ok(ph) = parse_phdr(&b, ph_off) {
                if ph.p_type == PT_LOAD {
                    if ph.p_vaddr < min_vaddr {
                        min_vaddr = ph.p_vaddr;
                    }
                    if crate::memory::paging::range_overlaps_mapped(
                        process.page_table_frame,
                        ph.p_vaddr,
                        ph.p_memsz,
                    ) {
                        collides = true;
                    }
                }
            }
        }
        if collides && min_vaddr != u64::MAX && min_vaddr < USER_LOAD_MIN {
            USER_LOAD_MIN - min_vaddr
        } else {
            0
        }
    };
    let entry = hdr
        .e_entry
        .checked_add(load_base)
        .ok_or(AbiError::Other("ELF entry overflow"))?;
    if entry >= 0x0000_8000_0000_0000 {
        return Err(AbiError::Other("ELF entry in kernel range"));
    }

    crate::println!(
        "[ELF] entry=0x{:x} (base=0x{:x}) phdrs={} type={}",
        entry,
        load_base,
        hdr.e_phnum,
        if hdr.e_type == ET_EXEC { "EXEC" } else { "DYN" }
    );

    process.entry_point = VirtAddr::new(entry);
    process.elf_entry = entry;
    process.cpu_state.rip = entry;

    process.elf_phent = hdr.e_phentsize as u64;
    process.elf_phnum = hdr.e_phnum as u64;
    process.elf_phdr = 0;
    let mut load_count = 0u32;
    let mut max_vaddr: u64 = 0;

    for i in 0..hdr.e_phnum as usize {
        // ponytail: saturating arithmetic prevents ph_off integer overflow on crafted e_phentsize
        let ph_off = (hdr.e_phoff as usize)
            .saturating_add((i as u16).saturating_mul(hdr.e_phentsize) as usize);
        let phdr = parse_phdr(&b, ph_off)?;

        match phdr.p_type {
            PT_LOAD => {
                if phdr.p_filesz > phdr.p_memsz {
                    return Err(AbiError::Other("ELF segment p_filesz > p_memsz"));
                }
                let vaddr = phdr
                    .p_vaddr
                    .checked_add(load_base)
                    .ok_or(AbiError::Other("ELF vaddr overflow"))?;
                let end_vaddr = vaddr
                    .checked_add(phdr.p_memsz)
                    .ok_or(AbiError::Other("ELF memsz overflow"))?;
                if end_vaddr >= crate::memory::USER_ADDR_MAX {
                    return Err(AbiError::Other("ELF segment overlaps kernel space"));
                }
                // The kernel heap lives below USER_ADDR_MAX; a PT_LOAD that
                // covers it would unmap live kernel pages in this process.
                let heap_start = crate::memory::heap::HEAP_START as u64;
                let heap_end = heap_start + crate::memory::heap::HEAP_SIZE as u64;
                if vaddr < heap_end && end_vaddr > heap_start {
                    return Err(AbiError::Other("ELF segment overlaps kernel heap"));
                }
                let aligned_vaddr = vaddr & !0xFFF;
                let offset_diff = vaddr.saturating_sub(aligned_vaddr);
                // ELF requires (p_vaddr % page) == (p_offset % page) for loadable segments.
                if offset_diff != (phdr.p_offset & 0xFFF) {
                    return Err(AbiError::Other("ELF segment alignment mismatch"));
                }
                let file_off_end = phdr
                    .p_offset
                    .checked_add(phdr.p_filesz)
                    .ok_or(AbiError::Other("ELF file range overflow"))?;
                if file_off_end as usize > b.len() {
                    return Err(AbiError::Other("ELF segment exceeds file"));
                }
                let map_off = phdr
                    .p_offset
                    .checked_sub(offset_diff)
                    .ok_or(AbiError::Other("ELF file offset underflow"))?;
                let map_fsz = phdr
                    .p_filesz
                    .checked_add(offset_diff)
                    .ok_or(AbiError::Other("ELF file size overflow"))?;
                let map_msz = phdr
                    .p_memsz
                    .checked_add(offset_diff)
                    .ok_or(AbiError::Other("ELF mem size overflow"))?;
                let aligned_size_u64 = (map_msz
                    .checked_add(0xFFF)
                    .ok_or(AbiError::Other("ELF align overflow"))?)
                    & !0xFFF;
                let aligned_size = usize::try_from(aligned_size_u64)
                    .map_err(|_| AbiError::Other("ELF segment too large"))?;

                let flags = crate::memory::paging::MemoryRegionFlags {
                    readable: (phdr.p_flags & PF_R) != 0,
                    writable: (phdr.p_flags & PF_W) != 0,
                    executable: (phdr.p_flags & PF_X) != 0,
                    user_accessible: true,
                    copy_on_write: false,
                };
                let region = MemoryRegion {
                    start: VirtAddr::new(aligned_vaddr),
                    size: aligned_size,
                    flags,
                    is_file_backed: false,
                    file_path: None,
                    file_offset: map_off,
                    file_size: map_fsz,
                    bco_hook: None,
                };
                process.add_region(Vma::from(region));
                let page_flags = crate::memory::paging::region_flags_to_page_flags(&flags);
                crate::memory::paging::map_elf_region(
                    process.page_table_frame,
                    VirtAddr::new(aligned_vaddr),
                    aligned_size,
                    page_flags,
                    binary,
                    map_off,
                    map_fsz,
                )
                .map_err(|_| AbiError::Other("ELF segment mapping failed"))?;

                if end_vaddr > max_vaddr {
                    max_vaddr = end_vaddr;
                }
                if hdr.e_phoff >= phdr.p_offset && hdr.e_phoff < file_off_end {
                    process.elf_phdr = vaddr + hdr.e_phoff - phdr.p_offset;
                }
                load_count += 1;
            }
            PT_INTERP => {
                let offset = phdr.p_offset as usize;
                let size = phdr.p_filesz as usize;
                if offset + size <= b.len() {
                    let path_bytes = &b.data[offset..offset + size];
                    let path_len = path_bytes.iter().position(|&b| b == 0).unwrap_or(size);
                    if let Ok(path) = core::str::from_utf8(&path_bytes[..path_len]) {
                        process.interpreter = Some(alloc::string::String::from(path));
                    }
                }
            }
            PT_PHDR => {
                // Program header table virtual address (authoritative for auxv AT_PHDR).
                let v = phdr.p_vaddr.saturating_add(load_base);
                if v != 0 {
                    process.elf_phdr = v;
                }
            }
            PT_TLS => {
                // (vaddr, filesz, memsz, align)
                process.tls_template = Some((
                    phdr.p_vaddr.saturating_add(load_base),
                    phdr.p_filesz,
                    phdr.p_memsz,
                    phdr.p_align.max(1),
                ));
            }
            PT_GNU_STACK | PT_DYNAMIC => {}
            _ => {}
        }
    }

    if let Some(interp) = &process.interpreter {
        crate::println!("[ELF] dynamic linker required: {}", interp);
    }

    process.brk = (max_vaddr + 0xFFF) & !0xFFF;

    if process.interpreter.is_some() {
        load_interpreter(process)?;
    }

    crate::println!(
        "[ELF] {} segments registered, brk=0x{:x} (demand paged)",
        load_count,
        process.brk
    );
    Ok(())
}

/// Base address used for a position-independent (ET_DYN) interpreter.
const INTERP_BASE: u64 = 0x0000_7F00_0000_0000;

/// Read the PT_INTERP image from the VFS, trying common layouts.
fn read_interpreter(path: &str) -> Option<alloc::vec::Vec<u8>> {
    let base = path.rsplit('/').next().unwrap_or(path);
    let candidates = alloc::vec![
        alloc::string::String::from(path),
        alloc::format!("/fat{}", path),
        alloc::format!("/fat/lib/{}", base),
        alloc::format!("/fat/usr/lib/{}", base),
        alloc::format!("/fat/bin/{}", base),
        alloc::format!("/fat/{}", base),
        alloc::format!("/lib/{}", base),
        alloc::format!("/usr/lib/{}", base),
    ];
    let vfs = crate::fs::vfs::VFS.read();
    for candidate in candidates {
        if let Ok(bytes) = vfs.read_raw_all(&candidate) {
            crate::println!(
                "[ELF] interpreter {} ({} bytes) from {}",
                path,
                bytes.len(),
                candidate
            );
            return Some(bytes);
        }
    }
    crate::println!("[ELF] interpreter {} not found in VFS", path);
    None
}

/// Map a PT_INTERP ELF and redirect the process entry point to it.
fn load_interpreter(process: &mut Process) -> Result<(), AbiError> {
    let path = process
        .interpreter
        .clone()
        .ok_or(AbiError::Other("missing PT_INTERP path"))?;
    let bytes = read_interpreter(&path).ok_or(AbiError::Other("PT_INTERP image not found"))?;
    let b = ElfBytes::new(&bytes);
    let hdr = parse_header(&b)?;
    let page_table = process
        .page_table_frame
        .ok_or(AbiError::Other("no page table for interpreter"))?;
    let base = if hdr.e_type == ET_DYN { INTERP_BASE } else { 0 };

    for i in 0..hdr.e_phnum as usize {
        let ph_off = (hdr.e_phoff as usize)
            .saturating_add((i as u16).saturating_mul(hdr.e_phentsize) as usize);
        let phdr = parse_phdr(&b, ph_off)?;
        if phdr.p_type != PT_LOAD {
            continue;
        }
        if phdr.p_filesz > phdr.p_memsz {
            return Err(AbiError::Other("interpreter segment p_filesz > p_memsz"));
        }

        let vaddr = phdr
            .p_vaddr
            .checked_add(base)
            .ok_or(AbiError::Other("interpreter vaddr overflow"))?;
        let end_vaddr = vaddr
            .checked_add(phdr.p_memsz)
            .ok_or(AbiError::Other("interpreter segment overflow"))?;
        if end_vaddr >= crate::memory::USER_ADDR_MAX {
            return Err(AbiError::Other("interpreter outside user space"));
        }
        let heap_start = crate::memory::heap::HEAP_START as u64;
        let heap_end = heap_start + crate::memory::heap::HEAP_SIZE as u64;
        if vaddr < heap_end && end_vaddr > heap_start {
            return Err(AbiError::Other("interpreter overlaps kernel heap"));
        }
        let aligned_vaddr = vaddr & !0xFFF;
        let offset_diff = vaddr.saturating_sub(aligned_vaddr);
        if offset_diff != (phdr.p_offset & 0xFFF) {
            return Err(AbiError::Other("interpreter segment alignment mismatch"));
        }
        let file_off_end = phdr
            .p_offset
            .checked_add(phdr.p_filesz)
            .ok_or(AbiError::Other("interpreter file range overflow"))?;
        if file_off_end as usize > b.len() {
            return Err(AbiError::Other("interpreter segment exceeds file"));
        }
        let file_offset = phdr
            .p_offset
            .checked_sub(offset_diff)
            .ok_or(AbiError::Other("interpreter file offset underflow"))?;
        let file_size = phdr
            .p_filesz
            .checked_add(offset_diff)
            .ok_or(AbiError::Other("interpreter file size overflow"))?;
        let map_msz = phdr
            .p_memsz
            .checked_add(offset_diff)
            .ok_or(AbiError::Other("interpreter mem size overflow"))?;
        let aligned_size_u64 = (map_msz
            .checked_add(0xFFF)
            .ok_or(AbiError::Other("interpreter align overflow"))?)
            & !0xFFF;
        let aligned_size = usize::try_from(aligned_size_u64)
            .map_err(|_| AbiError::Other("interpreter segment too large"))?;

        let flags = crate::memory::paging::MemoryRegionFlags {
            readable: (phdr.p_flags & PF_R) != 0,
            writable: (phdr.p_flags & PF_W) != 0,
            executable: (phdr.p_flags & PF_X) != 0,
            user_accessible: true,
            copy_on_write: false,
        };
        let user = VirtAddr::new(aligned_vaddr);
        let region = MemoryRegion {
            start: user,
            size: aligned_size,
            flags,
            is_file_backed: false,
            file_path: None,
            file_offset,
            file_size,
            bco_hook: None,
        };
        process.add_region(Vma::from(region));
        let page_flags = crate::memory::paging::region_flags_to_page_flags(&flags);
        crate::memory::paging::map_elf_region(
            Some(page_table),
            user,
            aligned_size,
            page_flags,
            &bytes,
            file_offset,
            file_size,
        )
        .map_err(|_| AbiError::Other("interpreter mapping failed"))?;
    }

    process.interp_base = Some(base);
    process.entry_point = VirtAddr::new(hdr.e_entry.saturating_add(base));
    process.cpu_state.rip = hdr.e_entry.saturating_add(base);
    crate::println!(
        "[ELF] interpreter {} loaded base=0x{:x} entry=0x{:x}",
        path,
        base,
        hdr.e_entry.saturating_add(base)
    );
    Ok(())
}
