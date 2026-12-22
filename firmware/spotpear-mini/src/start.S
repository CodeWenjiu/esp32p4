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
    la t0, _bss_start
    la t1, _bss_end
1:
    bgeu t0, t1, 2f
    sw zero, 0(t0)
    addi t0, t0, 4
    j 1b
2:
    la t0, .Lfault
    ori t0, t0, 3
    csrw mtvec, t0
    la t0, .Lvectors
    csrw 0x307, t0
    fence.i
    tail {main}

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
    .word .Ltimer
    .rept 47 - {line}
    .word .Lfault
    .endr

/* The only enabled interrupt. Don't call Rust, re-enable MIE, or clobber
 * mcause (CLIC mret needs the interrupted priority stored in it). */
.Ltimer:
    addi sp, sp, -16
    sw t0, 0(sp)
    sw t1, 4(sp)
    li t0, 0x500e2000
    sw zero, 0x64(t0)  /* SYSTIMER_INT_ENA */
    li t1, 1
    sw t1, 0x6c(t0)    /* SYSTIMER_INT_CLR: TARGET0 */
    fence iorw, iorw
    la t0, {irqs}
    amoadd.w.rl zero, t1, (t0)
    lw t1, 4(sp)
    lw t0, 0(sp)
    addi sp, sp, 16
    mret
.option pop
