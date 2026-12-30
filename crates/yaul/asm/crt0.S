/* Minimal bare-metal SH-2 startup routine for Sega Saturn (Master CPU). */

        .section .text.startup, "ax"
        .align 2
        .global _start
        .type _start, @function

_start:
        mov     #0xF0, r0
        mov.l   .L_stack, r15           /* Master stack pointer at top of HWRAM */
        ldc     r0, sr                  /* Mask all interrupts (I3..I0 = 0xF) */

        /* Zero-initialize .bss (4-byte aligned by linker script) */
        mov.l   .L_bss_start, r1
        mov.l   .L_bss_end, r2
        mov     #0, r0
.L_bss_loop:
        cmp/hs  r2, r1
        bt      .L_bss_done
        mov.l   r0, @r1
        add     #4, r1
        bra     .L_bss_loop
        nop

.L_bss_done:
        mov.l   .L_main, r0
        jmp     @r0
        nop

        .align 4
.L_stack:
        .long   _stack_top
.L_bss_start:
        .long   __bss_start
.L_bss_end:
        .long   __bss_end
.L_main:
        .long   _saturn_main
