# ziqa_gui_demo.elf — First native Ziqa GUI userspace demo.
#
# Exercises the full GUI path without Redox:
#   display_info -> SHM create/map -> fill buffer ->
#   GUI connect -> create surface -> attach buffer -> flush ->
#   input wait -> read events -> move box -> recommit -> exit.
#
# Surface: 420x300 XRGB8888 (504000 bytes SHM)

WIDTH  = 420
HEIGHT = 300
STRIDE = WIDTH * 4
BUF_SZ = STRIDE * HEIGHT

# GUI opcodes (ipc/gui.rs)
OP_CONNECT       = 1
OP_CREATE_SURF   = 2
OP_FLUSH         = 3
OP_BUFFER_ATTACH = 5

# OrbitalEvent kind codes
EVT_MOVE = 7

# ── Macros ──────────────────────────────────────────────────────
.macro LOG label
    lea \label(%rip), %rsi
    mov $\label\()_len, %rdx
    mov $2, %rdi
    mov $1, %rax
    syscall
.endm

.macro WRITE_LEN
    mov $2, %rdi
    mov $1, %rax
    syscall
.endm

.section .text
.global _start

_start:
    LOG msg_start

    # ── 1. display_info ─────────────────────────────────────────
    LOG msg_disp
    lea disp_info(%rip), %rdi
    mov $0x0400, %rax
    syscall
    test %rax, %rax
    jnz .fail

    LOG msg_sw
    lea disp_info(%rip), %rax
    mov 4(%rax), %rdi
    lea num_buf(%rip), %rsi
    call u64_to_str
    # rax=len, rsi=buf  — write them
    mov %rax, %rdx
    lea num_buf(%rip), %rsi
    mov $2, %rdi
    mov $1, %rax
    syscall
    LOG msg_nl

    LOG msg_sh
    lea disp_info(%rip), %rax
    mov 8(%rax), %rdi
    lea num_buf(%rip), %rsi
    call u64_to_str
    mov %rax, %rdx
    lea num_buf(%rip), %rsi
    mov $2, %rdi
    mov $1, %rax
    syscall
    LOG msg_nl

    # ── 2. shm_create ──────────────────────────────────────────
    LOG msg_shm
    mov $BUF_SZ, %rdi
    mov $0x0200, %rax
    syscall
    test %rax, %rax
    js .fail
    mov %rax, %r13

    mov %r13, %rdi
    lea num_buf(%rip), %rsi
    call u64_to_str
    mov %rax, %rdx
    lea num_buf(%rip), %rsi
    mov $2, %rdi
    mov $1, %rax
    syscall
    LOG msg_nl

    # ── 3. shm_map ─────────────────────────────────────────────
    LOG msg_map
    mov %r13, %rdi
    mov $0x0201, %rax
    syscall
    test %rax, %rax
    js .fail
    mov %rax, %r12

    lea num_buf(%rip), %rsi
    mov %r12, %rdi
    call u64_to_str
    mov %rax, %rdx
    lea num_buf(%rip), %rsi
    mov $2, %rdi
    mov $1, %rax
    syscall
    LOG msg_nl

    # ── 4. Fill buffer ─────────────────────────────────────────
    LOG msg_fill
    call fill_pattern

    # ── 5. GUI Connect ─────────────────────────────────────────
    LOG msg_conn
    sub $16, %rsp
    movq $0, (%rsp)
    lea (%rsp), %rdi
    mov $8, %rsi
    mov $OP_CONNECT, %dl
    call gui_call_sys
    add $16, %rsp
    test %rax, %rax
    jnz .fail

    # ── 6. CreateSurface ───────────────────────────────────────
    LOG msg_csurf
    sub $16, %rsp
    movl $1, (%rsp)
    movl $WIDTH, 4(%rsp)
    movl $HEIGHT, 8(%rsp)
    lea (%rsp), %rdi
    mov $12, %rsi
    mov $OP_CREATE_SURF, %dl
    call gui_call_sys
    add $16, %rsp
    test %rax, %rax
    jnz .fail

    # ── 7. BufferAttach ────────────────────────────────────────
    LOG msg_batt
    sub $16, %rsp
    movl $1, (%rsp)
    mov %r13d, 4(%rsp)
    movl $WIDTH, 8(%rsp)
    movl $HEIGHT, 12(%rsp)
    lea (%rsp), %rdi
    mov $16, %rsi
    mov $OP_BUFFER_ATTACH, %dl
    call gui_call_sys
    add $16, %rsp
    test %rax, %rax
    jnz .fail

    # ── 8. First flush ─────────────────────────────────────────
    LOG msg_flush
    call flush_full
    LOG msg_first
    jmp .input_loop

.fail:
    LOG msg_fail
    mov $60, %rax
    mov $1, %rdi
    syscall

# ── Input loop ──────────────────────────────────────────────────
.input_loop:
    LOG msg_iwait
    mov %r14, %rdi
    mov $0x0412, %rax
    syscall
    mov %rax, %r14

    LOG msg_iread
    lea evt_buf(%rip), %rdi
    mov $96, %rsi
    mov $0x0411, %rax
    syscall
    test %rax, %rax
    jz .input_loop
    cmp $4, %rax
    ja .input_loop

    lea evt_buf(%rip), %rcx
    mov %rax, %rdx
.process_evt:
    test %rdx, %rdx
    jz .redraw
    mov (%rcx), %rax
    cmp $EVT_MOVE, %rax
    jne .next_evt
    mov 8(%rcx), %rax
    add box_x(%rip), %rax
    test %rax, %rax
    jns .cx_ok
    xor %rax, %rax
.cx_ok:
    cmp $(WIDTH-20), %rax
    jle .sx_ok
    mov $(WIDTH-20), %rax
.sx_ok:
    mov %rax, box_x(%rip)

    mov 16(%rcx), %rax
    add box_y(%rip), %rax
    test %rax, %rax
    jns .cy_ok
    xor %rax, %rax
.cy_ok:
    cmp $(HEIGHT-20), %rax
    jle .sy_ok
    mov $(HEIGHT-20), %rax
.sy_ok:
    mov %rax, box_y(%rip)
    LOG msg_moved
.next_evt:
    add $24, %rcx
    dec %rdx
    jmp .process_evt

.redraw:
    call fill_pattern
    call flush_full
    jmp .input_loop

# ── flush_full ──────────────────────────────────────────────────
flush_full:
    sub $20, %rsp
    movl $1, (%rsp)
    movl $0, 4(%rsp)
    movl $0, 8(%rsp)
    movl $WIDTH, 12(%rsp)
    movl $HEIGHT, 16(%rsp)
    lea (%rsp), %rdi
    mov $20, %rsi
    mov $OP_FLUSH, %dl
    call gui_call_sys
    add $20, %rsp
    ret

# ── gui_call_sys ────────────────────────────────────────────────
gui_call_sys:
    movzx %dl, %rax
    mov %rsi, %rdx
    mov %rdi, %rsi
    mov %rax, %rdi
    mov $0x0500, %rax
    syscall
    ret

# ── fill_pattern ────────────────────────────────────────────────
fill_pattern:
    push %rbx
    push %rcx
    push %rdx
    push %r8
    push %r9
    mov box_x(%rip), %r8
    mov box_y(%rip), %r9
    xor %ecx, %ecx
.Lrow:
    cmp $HEIGHT, %ecx
    jge .Ldone
    xor %edx, %edx
.Lcol:
    cmp $WIDTH, %edx
    jge .Lnext
    mov %ecx, %eax
    imul $STRIDE, %eax
    mov %edx, %ebx
    shl $2, %ebx
    add %ebx, %eax
    movl $0x1a1a2e, (%r12, %rax)
    mov %edx, %ebx
    sub %r8d, %ebx
    cmp $20, %ebx
    jge .Lnb
    test %ebx, %ebx
    jl .Lnb
    mov %ecx, %ebx
    sub %r9d, %ebx
    cmp $20, %ebx
    jge .Lnb
    test %ebx, %ebx
    jl .Lnb
    movl $0x00cc00, (%r12, %rax)
.Lnb:
    inc %edx
    jmp .Lcol
.Lnext:
    inc %ecx
    jmp .Lrow
.Ldone:
    pop %r9
    pop %r8
    pop %rdx
    pop %rcx
    pop %rbx
    ret

# ── u64_to_str ──────────────────────────────────────────────────
u64_to_str:
    push %rbx
    push %rcx
    push %rdx
    push %rsi
    push %rdi
    mov %rdi, %rax
    lea 30(%rsi), %rcx
    movb $0, (%rcx)
    mov $10, %rbx
.Ld:
    xor %rdx, %rdx
    div %rbx
    add $'0', %dl
    dec %rcx
    movb %dl, (%rcx)
    test %rax, %rax
    jnz .Ld
    # rsi = dest (caller's buffer), rcx = source (digits)
    # Copy digits to start of buffer
    lea 30(%rsi), %rax
    sub %rcx, %rax       # rax = length
.Lcopy:
    movb (%rcx), %dl
    movb %dl, (%rsi)
    inc %rcx
    inc %rsi
    test %dl, %dl
    jnz .Lcopy
    pop %rdi
    pop %rsi
    pop %rdx
    pop %rcx
    pop %rbx
    ret

.section .rodata
msg_start:  .ascii "[GUI_DEMO] 0. start\n"
msg_start_len = . - msg_start
msg_disp:   .ascii "[GUI_DEMO] 1. display_info\n"
msg_disp_len = . - msg_disp
msg_sw:     .ascii "[GUI_DEMO]    screen width="
msg_sw_len = . - msg_sw
msg_sh:     .ascii "[GUI_DEMO]    screen height="
msg_sh_len = . - msg_sh
msg_shm:    .ascii "[GUI_DEMO] 2. shm_create(504000) id="
msg_shm_len = . - msg_shm
msg_map:    .ascii "[GUI_DEMO] 3. shm_map -> addr="
msg_map_len = . - msg_map
msg_fill:   .ascii "[GUI_DEMO] 4. fill pattern\n"
msg_fill_len = . - msg_fill
msg_conn:   .ascii "[GUI_DEMO] 5. gui_connect\n"
msg_conn_len = . - msg_conn
msg_csurf:  .ascii "[GUI_DEMO] 6. create_surface 420x300\n"
msg_csurf_len = . - msg_csurf
msg_batt:   .ascii "[GUI_DEMO] 7. buffer_attach\n"
msg_batt_len = . - msg_batt
msg_flush:  .ascii "[GUI_DEMO] 8. flush (first commit)\n"
msg_flush_len = . - msg_flush
msg_first:  .ascii "[GUI_DEMO] 9. waiting for input...\n"
msg_first_len = . - msg_first
msg_iwait:  .ascii "[GUI_DEMO]    input_wait_seq\n"
msg_iwait_len = . - msg_iwait
msg_iread:  .ascii "[GUI_DEMO]    input_read\n"
msg_iread_len = . - msg_iread
msg_moved:  .ascii "[GUI_DEMO]    box moved, redraw\n"
msg_moved_len = . - msg_moved
msg_nl:     .ascii "\n"
msg_nl_len = 1
msg_fail:   .ascii "[GUI_DEMO] FAIL\n"
msg_fail_len = . - msg_fail

.section .data
.align 8
box_x:  .quad 100
box_y:  .quad 100

.section .bss
.align 8
disp_info:  .space 32
num_buf:    .space 32
evt_buf:    .space 96
