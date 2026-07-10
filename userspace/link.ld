/* Ziqa userspace ELF linker script.
 *
 * Produces a standalone ELF64 executable that the kernel's
 * ELF loader can parse and map.  The entry point is _start,
 * provided by ziqa-crt0.
 *
 * Position-independent: the kernel relocates to a unique address per process.
 */

OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

PHDRS
{
    text PT_LOAD FLAGS(5);   /* PF_R | PF_X */
    rodata PT_LOAD FLAGS(4); /* PF_R */
    data PT_LOAD FLAGS(6);   /* PF_R | PF_W */
}

SECTIONS
{
    . = 0;

    .text : ALIGN(0x1000) {
        *(.text .text.*)
    } :text

    .rodata : ALIGN(0x1000) {
        *(.rodata .rodata.*)
    } :rodata

    .data : ALIGN(0x1000) {
        *(.data .data.*)
        *(.got .got.*)
    } :data

    .bss : ALIGN(0x1000) {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    /* Drop sections that are unnecessary for a static userspace ELF */
    /DISCARD/ : {
        *(.comment)
        *(.note*)
        *(.eh_frame)
        *(.eh_frame_hdr)
        *(.rela*)
        *(.init)
        *(.fini)
        *(.preinit*)
    }
}
