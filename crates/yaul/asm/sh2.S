/* Low-level SH-2 primitives exported with leading underscore for sh2eb-elf ABI. */

        .text

        .align 2
        .global _sh2_sr_get
        .type _sh2_sr_get, @function
_sh2_sr_get:
        stc     sr, r0
        rts
        nop

        .align 2
        .global _sh2_sr_set
        .type _sh2_sr_set, @function
_sh2_sr_set:
        ldc     r4, sr
        rts
        nop

        .align 2
        .global _sh2_vbr_get
        .type _sh2_vbr_get, @function
_sh2_vbr_get:
        stc     vbr, r0
        rts
        nop

        .align 2
        .global _sh2_vbr_set
        .type _sh2_vbr_set, @function
_sh2_vbr_set:
        ldc     r4, vbr
        rts
        nop

        .align 2
        .global _sh2_nop
        .type _sh2_nop, @function
_sh2_nop:
        rts
        nop

        .align 2
        .global _sh2_sleep
        .type _sh2_sleep, @function
_sh2_sleep:
        sleep
        rts
        nop

        .align 2
        .global _sh2_cache_purge
        .type _sh2_cache_purge, @function
_sh2_cache_purge:
        mov.l   .L_uncached_purge, r0
        jmp     @r0
        nop

        .align 4
.L_uncached_purge:
        .long   _sh2_cache_purge_uncached + 0x20000000

        .align 4
_sh2_cache_purge_uncached:
        mov.l   .L_ccr, r1
        mov.b   @r1, r0
        mov     #0xFE, r2
        and     r2, r0                  /* Disable cache (CE = 0) */
        mov.b   r0, @r1
        mov     #0x10, r2
        or      r2, r0                  /* Purge cache (CP = 1) */
        mov.b   r0, @r1
        mov     #0x01, r2
        or      r2, r0                  /* Re-enable cache (CE = 1) */
        mov.b   r0, @r1
        rts
        nop

        .align 4
.L_ccr:
        .long   0xFFFFFE92

        .section .text._yaul_slave_polling_trampoline,"ax",@progbits
        .align 4
        .global _yaul_slave_polling_trampoline
        .type _yaul_slave_polling_trampoline, @function
_yaul_slave_polling_trampoline:
        mov.l   .L_slave_poll_stack, r15
        mov.l   .L_slave_poll_entry, r1
        jmp     @r1
        mov     r15, r14

        .align 4
.L_slave_poll_stack:
        .long   ___slave_stack
.L_slave_poll_entry:
        .long   _yaul_slave_polling_entry

        .section .text._yaul_slave_ici_trampoline,"ax",@progbits
        .align 4
        .global _yaul_slave_ici_trampoline
        .type _yaul_slave_ici_trampoline, @function
_yaul_slave_ici_trampoline:
        mov.l   .L_slave_ici_stack, r15
        mov.l   .L_slave_ici_entry, r1
        jmp     @r1
        mov     r15, r14

        .align 4
.L_slave_ici_stack:
        .long   ___slave_stack
.L_slave_ici_entry:
        .long   _yaul_slave_ici_entry

        .section .text._yaul_master_ici_isr,"ax",@progbits
        .align 2
        .global _yaul_master_ici_isr
        .type _yaul_master_ici_isr, @function
_yaul_master_ici_isr:
        mov.l   r0, @-r15
        mov.l   r1, @-r15
        mov.l   r2, @-r15
        mov.l   r3, @-r15
        mov.l   r4, @-r15
        mov.l   r5, @-r15
        mov.l   r6, @-r15
        mov.l   r7, @-r15
        sts.l   mach, @-r15
        sts.l   macl, @-r15
        sts.l   pr, @-r15
        mov.l   .L_master_ici_dispatch, r0
        jsr     @r0
        nop
        lds.l   @r15+, pr
        lds.l   @r15+, macl
        lds.l   @r15+, mach
        mov.l   @r15+, r7
        mov.l   @r15+, r6
        mov.l   @r15+, r5
        mov.l   @r15+, r4
        mov.l   @r15+, r3
        mov.l   @r15+, r2
        mov.l   @r15+, r1
        mov.l   @r15+, r0
        rte
        nop

        .align 4
.L_master_ici_dispatch:
        .long   _yaul_master_ici_dispatch

        .section .text._yaul_slave_ici_isr,"ax",@progbits
        .align 2
        .global _yaul_slave_ici_isr
        .type _yaul_slave_ici_isr, @function
_yaul_slave_ici_isr:
        mov.l   r0, @-r15
        mov.l   r1, @-r15
        mov.l   r2, @-r15
        mov.l   r3, @-r15
        mov.l   r4, @-r15
        mov.l   r5, @-r15
        mov.l   r6, @-r15
        mov.l   r7, @-r15
        sts.l   mach, @-r15
        sts.l   macl, @-r15
        sts.l   pr, @-r15
        mov.l   .L_slave_ici_dispatch, r0
        jsr     @r0
        nop
        lds.l   @r15+, pr
        lds.l   @r15+, macl
        lds.l   @r15+, mach
        mov.l   @r15+, r7
        mov.l   @r15+, r6
        mov.l   @r15+, r5
        mov.l   @r15+, r4
        mov.l   @r15+, r3
        mov.l   @r15+, r2
        mov.l   @r15+, r1
        mov.l   @r15+, r0
        rte
        nop

        .align 4
.L_slave_ici_dispatch:
        .long   _yaul_slave_ici_dispatch

        .section .text._yaul_wdt_isr,"ax",@progbits
        .align 2
        .global _yaul_wdt_isr
        .type _yaul_wdt_isr, @function
_yaul_wdt_isr:
        mov.l   r0, @-r15
        mov.l   r1, @-r15
        mov.l   r2, @-r15
        mov.l   r3, @-r15
        mov.l   r4, @-r15
        mov.l   r5, @-r15
        mov.l   r6, @-r15
        mov.l   r7, @-r15
        sts.l   mach, @-r15
        sts.l   macl, @-r15
        sts.l   pr, @-r15
        mov.l   .L_wdt_dispatch, r0
        jsr     @r0
        nop
        lds.l   @r15+, pr
        lds.l   @r15+, macl
        lds.l   @r15+, mach
        mov.l   @r15+, r7
        mov.l   @r15+, r6
        mov.l   @r15+, r5
        mov.l   @r15+, r4
        mov.l   @r15+, r3
        mov.l   @r15+, r2
        mov.l   @r15+, r1
        mov.l   @r15+, r0
        rte
        nop

        .align 4
.L_wdt_dispatch:
        .long   _yaul_wdt_dispatch

        .section .text._yaul_dmac0_isr,"ax",@progbits
        .align 2
        .global _yaul_dmac0_isr
        .type _yaul_dmac0_isr, @function
_yaul_dmac0_isr:
        mov.l   r0, @-r15
        mov.l   r1, @-r15
        mov.l   r2, @-r15
        mov.l   r3, @-r15
        mov.l   r4, @-r15
        mov.l   r5, @-r15
        mov.l   r6, @-r15
        mov.l   r7, @-r15
        sts.l   mach, @-r15
        sts.l   macl, @-r15
        sts.l   pr, @-r15
        mov.l   .L_dmac0_dispatch, r0
        jsr     @r0
        nop
        lds.l   @r15+, pr
        lds.l   @r15+, macl
        lds.l   @r15+, mach
        mov.l   @r15+, r7
        mov.l   @r15+, r6
        mov.l   @r15+, r5
        mov.l   @r15+, r4
        mov.l   @r15+, r3
        mov.l   @r15+, r2
        mov.l   @r15+, r1
        mov.l   @r15+, r0
        rte
        nop

        .align 4
.L_dmac0_dispatch:
        .long   _yaul_dmac0_dispatch

        .section .text._yaul_dmac1_isr,"ax",@progbits
        .align 2
        .global _yaul_dmac1_isr
        .type _yaul_dmac1_isr, @function
_yaul_dmac1_isr:
        mov.l   r0, @-r15
        mov.l   r1, @-r15
        mov.l   r2, @-r15
        mov.l   r3, @-r15
        mov.l   r4, @-r15
        mov.l   r5, @-r15
        mov.l   r6, @-r15
        mov.l   r7, @-r15
        sts.l   mach, @-r15
        sts.l   macl, @-r15
        sts.l   pr, @-r15
        mov.l   .L_dmac1_dispatch, r0
        jsr     @r0
        nop
        lds.l   @r15+, pr
        lds.l   @r15+, macl
        lds.l   @r15+, mach
        mov.l   @r15+, r7
        mov.l   @r15+, r6
        mov.l   @r15+, r5
        mov.l   @r15+, r4
        mov.l   @r15+, r3
        mov.l   @r15+, r2
        mov.l   @r15+, r1
        mov.l   @r15+, r0
        rte
        nop

        .align 4
.L_dmac1_dispatch:
        .long   _yaul_dmac1_dispatch

/* SH-2 exception trampolines matching #[repr(C)] ExceptionFrame (92 bytes):
 *   0x00..0x38: r0..r14 (15 words)
 *   0x3C:       r15 (pre-exception SP = entry SP + 8)
 *   0x40:       pr
 *   0x44:       gbr
 *   0x48:       mach
 *   0x4C:       macl
 *   0x50:       kind (vector code)
 *   0x54:       pc   (pushed by SH-2 CPU on exception entry)
 *   0x58:       sr   (pushed by SH-2 CPU on exception entry)
 */
        .section .text._yaul_exceptions,"ax",@progbits

        .align 2
        .global _yaul_exc_illegal
        .type _yaul_exc_illegal, @function
_yaul_exc_illegal:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #4, r0

        .align 2
        .global _yaul_exc_slot_illegal
        .type _yaul_exc_slot_illegal, @function
_yaul_exc_slot_illegal:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #6, r0

        .align 2
        .global _yaul_exc_cpu_addr
        .type _yaul_exc_cpu_addr, @function
_yaul_exc_cpu_addr:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #9, r0

        .align 2
        .global _yaul_exc_dma_addr
        .type _yaul_exc_dma_addr, @function
_yaul_exc_dma_addr:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #10, r0

        .align 2
        .global _yaul_exc_nmi
        .type _yaul_exc_nmi, @function
_yaul_exc_nmi:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #11, r0

        .align 2
        .global _yaul_exc_ubc
        .type _yaul_exc_ubc, @function
_yaul_exc_ubc:
        mov.l   r0, @-r15
        bra     _yaul_exc_common
        mov     #12, r0

        .align 2
_yaul_exc_common:
        /* Entry: r0 = kind, r15 = S-12, @(0,r15)=orig_r0, @(4,r15)=pc, @(8,r15)=sr */
        sts.l   macl, @-r15             /* S-16 (0x4C) = macl */
        sts.l   mach, @-r15             /* S-20 (0x48) = mach */
        add     #-4, r15                /* S-24 (0x44) = slot for gbr */
        sts.l   pr, @-r15               /* S-28 (0x40) = pr */
        add     #-4, r15                /* S-32 (0x3C) = slot for orig_r15 */
        mov.l   r14, @-r15              /* S-36 (0x38) = r14 */
        mov.l   r13, @-r15              /* S-40 (0x34) = r13 */
        mov.l   r12, @-r15              /* S-44 (0x30) = r12 */
        mov.l   r11, @-r15              /* S-48 (0x2C) = r11 */
        mov.l   r10, @-r15              /* S-52 (0x28) = r10 */
        mov.l   r9, @-r15               /* S-56 (0x24) = r9 */
        mov.l   r8, @-r15               /* S-60 (0x20) = r8 */
        mov.l   r7, @-r15               /* S-64 (0x1C) = r7 */
        mov.l   r6, @-r15               /* S-68 (0x18) = r6 */
        mov.l   r5, @-r15               /* S-72 (0x14) = r5 */
        mov.l   r4, @-r15               /* S-76 (0x10) = r4 */
        mov.l   r3, @-r15               /* S-80 (0x0C) = r3 */
        mov.l   r2, @-r15               /* S-84 (0x08) = r2 */
        mov.l   r1, @-r15               /* S-88 (0x04) = r1 */
        add     #-4, r15                /* S-92 (0x00) = slot for orig_r0 */

        mov     r15, r2
        add     #64, r2                 /* r2 = frame base + 0x40 */
        mov.l   @(16, r2), r1           /* r1 = orig_r0 from 0x50 */
        mov.l   r0, @(16, r2)           /* frame.kind (0x50) = kind */
        mov.l   r1, @r15                /* frame.r[0] (0x00) = orig_r0 */
        stc     gbr, r1
        mov.l   r1, @(4, r2)            /* frame.gbr (0x44) = gbr */
        mov     r15, r1
        add     #92, r1                 /* r1 = pre-exception SP (S) */
        mov.l   r1, @(60, r15)          /* frame.r15 (0x3C) = orig_r15 */

        mov     r0, r4                  /* arg0: kind */
        mov     r15, r5                 /* arg1: *mut ExceptionFrame */
        mov.l   .L_exc_dispatch, r0
        jsr     @r0
        nop

        mov     r15, r2
        add     #64, r2                 /* r2 = frame base + 0x40 */
        mov.l   @(4, r2), r1            /* restore gbr (0x44) */
        ldc     r1, gbr
        mov.l   @r15, r1                /* copy restored r0 (0x00) into 0x50 */
        mov.l   r1, @(16, r2)

        add     #4, r15                 /* S-88 (0x04) */
        mov.l   @r15+, r1
        mov.l   @r15+, r2
        mov.l   @r15+, r3
        mov.l   @r15+, r4
        mov.l   @r15+, r5
        mov.l   @r15+, r6
        mov.l   @r15+, r7
        mov.l   @r15+, r8
        mov.l   @r15+, r9
        mov.l   @r15+, r10
        mov.l   @r15+, r11
        mov.l   @r15+, r12
        mov.l   @r15+, r13
        mov.l   @r15+, r14              /* S-32 (0x3C) */
        add     #4, r15                 /* S-28 (0x40: pr) */
        lds.l   @r15+, pr               /* S-24 (0x44: gbr) */
        add     #4, r15                 /* S-20 (0x48: mach) */
        lds.l   @r15+, mach             /* S-16 (0x4C: macl) */
        lds.l   @r15+, macl             /* S-12 (0x50: restored r0) */
        mov.l   @r15+, r0               /* S-8  (0x54: pc, 0x58: sr) */
        rte
        nop

        .align 4
.L_exc_dispatch:
        .long   _yaul_exception_dispatch
