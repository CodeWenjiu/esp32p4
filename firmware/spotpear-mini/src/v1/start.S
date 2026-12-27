.option push
.option norelax
.option norvc
.section .flash.entry,"ax",@progbits
.global _flash_start
_flash_start:
    li a0, 1
    tail .Lstart

.section .ram.entry,"ax",@progbits
.global _ram_start
_ram_start:
    li a0, 0
.Lstart:
    csrci mstatus, 8
    la sp, _stack_top
    /* Paint before Rust or any interrupt can claim the stack. */
    la t0, _stack_end_cpu0
    li t1, 0xa55ac33c
3:
    sw t1, 0(t0)
    addi t0, t0, 4
    bltu t0, sp, 3b
    la t0, _bss_start
    la t1, _bss_end
1:
    bgeu t0, t1, 2f
    sw zero, 0(t0)
    addi t0, t0, 4
    j 1b
2:
    beqz a0, 4f
    /* Invalidate stale L1 DCache + L2 Cache lines left at 0x4000_0000 by the
     * 2nd-stage bootloader (same workaround as esp-hal's esp32p4 riscv_preinit). */
    mv s0, a0
    li a0, 0x30
    li a1, 0x40000000
    li a2, 0x04000000
    call Cache_Invalidate_Addr
    mv a0, s0
4:
    la a1, {main}
    j .Lvectors_init

/* ROM entry on hart 1. Never clear BSS or reuse hart 0's stack. */
.balign 4
.global __p4_v1_start_worker
__p4_v1_start_worker:
    csrci mstatus, 8
    la sp, _stack_start_cpu1
    la a1, __p4_v1_worker
.Lvectors_init:
    /* FS=Initial if the ROM left the FPU disabled. */
    li t0, 0x2000
    csrs mstatus, t0
    la t0, .Lfault
    ori t0, t0, 3
    csrw mtvec, t0
    la t0, .Lvectors
    csrw 0x307, t0
    fence.i
    jr a1

.balign 64
.Lfault:
    csrci mstatus, 8
    csrr a0, mcause
    csrr a1, mepc
    tail {fault}

.balign 256
.Lvectors:
    .rept {line}
    .word .Lfault
    .endr
    .word __p4_v1_timer
    .word __p4_v1_dma
    .word __p4_v1_ipi
    .word __p4_v1_vdma
    .rept 44 - {line}
    .word .Lfault
    .endr
.option pop
