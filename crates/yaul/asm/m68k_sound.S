/*
 * Motorola 68EC000 (11.3 MHz) polyphonic SCSP sound driver + hardware DSP
 * echo/reverb engine for yaul-rust.
 *
 * Pure MC68000 ISA only (no 68020+ opcodes, no immediate shifts > 8,
 * 16-bit accesses only to SCSP I/O registers at 0x100000).
 *
 * Sound RAM layout (M68K address space; add 0x25A00000 on SH-2):
 *   0x000000..0x0003FF : Vector table (SSP = 0x00000FF0, PC = _start)
 *   0x000400..0x000BFF : Driver code + DSP MPRO/preset tables
 *   0x001000..0x00107F : Shared SH-2 <-> M68K mailbox (%a5)
 *   0x001080..0x0010BF : 32-word SCSP slot word-0 (KYONB/flags) shadow table
 *   0x010000..0x06FFFF : PCM waveform RAM
 *   0x070000..0x07FFFF : SCSP DSP 64 KiB stereo delay ring buffer
 */

    .section .vectors, "a"
    .global _vectors
_vectors:
    .long 0x00000FF0            /* Vector 0: Initial SSP */
    .long _start                /* Vector 1: Initial PC */
    .rept 254
    .long _unhandled_isr        /* Vectors 2..255: Safe RTE handler */
    .endr

    .section .text, "ax"
    .global _start
    .global _unhandled_isr

/* Mailbox offsets relative to %a5 (0x00001000) */
.equ MB_MAGIC,        0x00
.equ MB_HEARTBEAT,    0x04
.equ MB_TIMER_TICKS,  0x08
.equ MB_ACK_SEQ,      0x0C
.equ MB_CMDS_HANDLED, 0x0E
.equ MB_ACTIVE_MASK,  0x10
.equ MB_MASTER_VOL,   0x12
.equ MB_DRIVER_VER,   0x14
.equ MB_LAST_OPCODE,  0x16
.equ MB_SLOT_CA,      0x18
.equ MB_DSP_PRESET,   0x28
.equ MB_DSP_WET_LVL,  0x2A
.equ MB_EFREG_PEAK_L, 0x2C
.equ MB_EFREG_PEAK_R, 0x2E
.equ MB_DSP_RING_NZ,  0x30
.equ MB_EFREG_RAW_L,  0x32
.equ MB_EFREG_RAW_R,  0x34
.equ MB_EG_ACTIVE_LO, 0x36      /* Bitmask: slots 0..15 with real SCSP EG[4:0] < 0x1F */
.equ MB_EG_ACTIVE_HI, 0x38      /* Bitmask: slots 16..31 with real SCSP EG[4:0] < 0x1F */
.equ MB_SLOT0_RAW_MON, 0x3A     /* Raw SCSP_MSLC_CA & 0x07FF for slot 0: CA|SGC|EG */

.equ MB_CMD_SEQ,      0x40
.equ MB_OPCODE,       0x42
.equ MB_SLOT,         0x44
.equ MB_W0_FLAGS,     0x46
.equ MB_W1_SA_LO,     0x48
.equ MB_W2_LSA,       0x4A
.equ MB_W3_LEA,       0x4C
.equ MB_W4_ENV1,      0x4E
.equ MB_W5_ENV2,      0x50
.equ MB_W6_TL,        0x52
.equ MB_W8_PITCH,     0x54
.equ MB_W11_MIX,      0x56
.equ MB_PARAM0,       0x58
.equ MB_W10_DSP,      0x5A
.equ MB_W0_SHADOW,    0x80      /* 32-word shadow table (0x001080..0x0010BF) */

/* SCSP register offsets relative to %a6 (0x00100000) */
.equ SCSP_SLOT14_W11, 0x01D6
.equ SCSP_SLOT15_W11, 0x01F6
.equ SCSP_SLOT16_W11, 0x0216
.equ SCSP_SLOT17_W11, 0x0236
.equ SCSP_MVOL,       0x0400
.equ SCSP_RBL_RBP,    0x0402
.equ SCSP_MSLC_CA,    0x0408
.equ SCSP_TIMA,       0x0418
.equ SCSP_SCIEB,      0x041E
.equ SCSP_SCIPD,      0x0420
.equ SCSP_SCIRE,      0x0422
.equ SCSP_COEF,       0x0700
.equ SCSP_MADRS,      0x0780
.equ SCSP_MPRO,       0x0800
.equ SCSP_EFREG14,    0x0EDC
.equ SCSP_EFREG15,    0x0EDE

/* Opcodes */
.equ OP_PLAY_VOICE,     1
.equ OP_STOP_VOICE,     2
.equ OP_STOP_ALL,       3
.equ OP_SET_MASTER_VOL, 4
.equ OP_SET_PITCH,      5
.equ OP_SET_MIX,        6
.equ OP_SET_DSP_PRESET, 7
.equ OP_SET_VOICE_DSP,  8
.equ OP_SET_CDDA_VOL,   9

/* Timer A reload: TACTL = 4 (/16 samples), TIMA = 0xE4 (28 ticks -> ~98.4 Hz) */
.equ TIMA_RELOAD,     0x04E4
.equ TIMER_A_BIT,     0x0040
.equ SAMPLE_IRQ_BIT,  0x0400

/* Ring buffer: RBL = 2 (32K samples = 64 KiB), RBP = 0x38 (0x070000) */
.equ DSP_RBL_RBP_CFG, 0x0138
.equ DSP_RING_ADDR,   0x00070000

_unhandled_isr:
    rte

_start:
    ori.w   #0x0700, %sr
    movea.l #0x00001000, %a5
    movea.l #0x00100000, %a6
    moveq   #0, %d5             /* Running EFREG[14] peak L */
    moveq   #0, %d6             /* Running EFREG[15] peak R */

    /* Disable and clear all SCSP sound CPU interrupts (polled mode). */
    move.w  #0x0000, SCSP_SCIEB(%a6)
    move.w  #0x07FF, SCSP_SCIRE(%a6)

    /* Clear mailbox (0x1000..0x107E, 64 words) and W0 shadow table (0x1080..0x10BE, 32 words). */
    movea.l %a5, %a0
    moveq   #95, %d7
.Lclear_mb:
    clr.w   (%a0)+
    dbra    %d7, .Lclear_mb

    /* Clear all 12 words (0x00..0x16) of all 32 SCSP slots using pure write cycles
     * (avoiding MC68000 CLR dummy reads on SCSP I/O), set TL=0xFF, and key off. */
    movea.l %a6, %a0
    moveq   #0, %d0
    move.w  #0x00FF, %d1
    moveq   #31, %d7
.Linit_slots:
    move.w  %d0, 0x00(%a0)
    move.w  %d0, 0x02(%a0)
    move.w  %d0, 0x04(%a0)
    move.w  %d0, 0x06(%a0)
    move.w  %d0, 0x08(%a0)
    move.w  %d0, 0x0A(%a0)
    move.w  %d1, 0x0C(%a0)
    move.w  %d0, 0x0E(%a0)
    move.w  %d0, 0x10(%a0)
    move.w  %d0, 0x12(%a0)
    move.w  %d0, 0x14(%a0)
    move.w  %d0, 0x16(%a0)
    adda.w  #0x20, %a0
    dbra    %d7, .Linit_slots
    bsr     _do_kyonex
    bsr     _wait_one_sample

    /* Enable 4 Mbit (512 KiB) Sound DRAM and set master volume 15. */
    move.w  #0x020F, SCSP_MVOL(%a6)

    /* Initialize SCSP Hardware DSP: clear ring buffer, load MPRO[0..23], then clear MPRO[24..127]
     * so the final write lands on 0x0BFE (MPRO[127] word 3), committing microcode on SSF. */
    move.w  #DSP_RBL_RBP_CFG, SCSP_RBL_RBP(%a6)
    bsr     _clear_dsp_ring

    lea     _dsp_mpro(%pc), %a1
    lea     SCSP_MPRO(%a6), %a0
    moveq   #95, %d7            /* 24 steps * 4 words = 96 words (0x0800..0x08BE) */
.Lload_mpro:
    move.w  (%a1)+, (%a0)+
    dbra    %d7, .Lload_mpro

    moveq   #0, %d0
    move.w  #415, %d7           /* Remaining 104 steps * 4 words = 416 words (0x08C0..0x0BFE) */
.Lclear_mpro:
    move.w  %d0, (%a0)+
    dbra    %d7, .Lclear_mpro

    /* Load preset 0 (OFF, wet = 0) so DSP runs silently until enabled. */
    moveq   #0, %d0
    moveq   #0, %d1
    bsr     _apply_dsp_preset

    /* Start SCSP Timer A. */
    move.w  #TIMA_RELOAD, SCSP_TIMA(%a6)

    move.w  #15, MB_MASTER_VOL(%a5)
    move.w  #0x0100, MB_DRIVER_VER(%a5)

    /* Write magic signature "YAUL" last so SH-2 observes initialized state. */
    move.l  #0x5941554C, MB_MAGIC(%a5)

.Lmain_loop:
    addq.l  #1, MB_HEARTBEAT(%a5)

    /* Sample EFREG[14..15] every 16 loop iterations for wet peak metering. */
    move.w  MB_HEARTBEAT+2(%a5), %d0
    andi.w  #0x000F, %d0
    bne.s   .Lcheck_timer

    move.w  SCSP_EFREG14(%a6), %d0
    move.w  %d0, MB_EFREG_RAW_L(%a5)
    tst.w   %d0
    bpl.s   .Lefl_pos
    neg.w   %d0
    bvc.s   .Lefl_pos
    move.w  #0x7FFF, %d0
.Lefl_pos:
    cmp.w   %d5, %d0
    ble.s   .Lefl_done
    move.w  %d0, %d5
.Lefl_done:

    move.w  SCSP_EFREG15(%a6), %d0
    move.w  %d0, MB_EFREG_RAW_R(%a5)
    tst.w   %d0
    bpl.s   .Lefr_pos
    neg.w   %d0
    bvc.s   .Lefr_pos
    move.w  #0x7FFF, %d0
.Lefr_pos:
    cmp.w   %d6, %d0
    ble.s   .Lcheck_timer
    move.w  %d0, %d6

.Lcheck_timer:
    /* Poll SCSP Timer A overflow flag. */
    move.w  SCSP_SCIPD(%a6), %d0
    andi.w  #TIMER_A_BIT, %d0
    beq.s   .Lcheck_cmd

    move.w  #TIMER_A_BIT, SCSP_SCIRE(%a6)
    move.w  #TIMA_RELOAD, SCSP_TIMA(%a6)
    addq.l  #1, MB_TIMER_TICKS(%a5)

    /* Publish and decay EFREG stereo wet peak meters at ~98.4 Hz. */
    move.w  %d5, MB_EFREG_PEAK_L(%a5)
    move.w  %d6, MB_EFREG_PEAK_R(%a5)
    lsr.w   #1, %d5
    lsr.w   #1, %d6

    bsr     _probe_dsp_ring
    bsr     _poll_slot_cas

.Lcheck_cmd:
    move.w  MB_CMD_SEQ(%a5), %d2
    cmp.w   MB_ACK_SEQ(%a5), %d2
    beq.s   .Lmain_loop

    move.w  MB_OPCODE(%a5), %d3

    cmpi.w  #OP_PLAY_VOICE, %d3
    beq.w   .Lop_play
    cmpi.w  #OP_STOP_VOICE, %d3
    beq.w   .Lop_stop
    cmpi.w  #OP_STOP_ALL, %d3
    beq.w   .Lop_stop_all
    cmpi.w  #OP_SET_MASTER_VOL, %d3
    beq.w   .Lop_mvol
    cmpi.w  #OP_SET_PITCH, %d3
    beq.w   .Lop_pitch
    cmpi.w  #OP_SET_MIX, %d3
    beq.w   .Lop_mix
    cmpi.w  #OP_SET_DSP_PRESET, %d3
    beq.w   .Lop_dsp_preset
    cmpi.w  #OP_SET_VOICE_DSP, %d3
    beq.w   .Lop_voice_dsp
    cmpi.w  #OP_SET_CDDA_VOL, %d3
    beq.w   .Lop_cdda_vol
    bra     .Lcmd_done

.Lop_play:
    move.w  MB_SLOT(%a5), %d4
    andi.w  #0x001F, %d4
    move.w  %d4, %d0
    lsl.w   #5, %d0
    lea     0(%a6, %d0.w), %a0      /* %a0 = SCSP slot base */
    move.w  %d4, %d0
    add.w   %d0, %d0
    lea     MB_W0_SHADOW(%a5), %a1
    adda.w  %d0, %a1                /* %a1 = &W0_shadow[slot] */

    /* Silence and key off target slot first (pure writes, zero SCSP slot reads),
     * then wait one sample period for clean retrigger. */
    moveq   #0, %d0
    move.w  %d0, 0x16(%a0)
    move.w  %d0, 0x14(%a0)
    move.w  #0x00FF, 0x0C(%a0)
    move.w  %d0, (%a0)
    move.w  %d0, (%a1)
    bsr     _do_kyonex
    bsr     _wait_one_sample

    moveq   #0, %d0
    move.w  MB_W1_SA_LO(%a5), 0x02(%a0)
    move.w  MB_W2_LSA(%a5),   0x04(%a0)
    move.w  MB_W3_LEA(%a5),   0x06(%a0)
    move.w  MB_W4_ENV1(%a5),  0x08(%a0)
    move.w  MB_W5_ENV2(%a5),  0x0A(%a0)
    move.w  MB_W6_TL(%a5),    0x0C(%a0)
    move.w  %d0,              0x0E(%a0)
    move.w  MB_W8_PITCH(%a5), 0x10(%a0)
    move.w  %d0,              0x12(%a0)
    move.w  MB_W10_DSP(%a5),  0x14(%a0)
    move.w  MB_W11_MIX(%a5),  0x16(%a0)

    move.w  MB_W0_FLAGS(%a5), %d0
    andi.w  #0x07FF, %d0
    ori.w   #0x0800, %d0        /* KYONB = 1 */
    move.w  %d0, (%a1)          /* shadow[slot] = W0 */
    move.w  %d0, (%a0)          /* SCSP slot W0 */
    bsr     _do_kyonex
    bsr     _wait_one_sample

    cmpi.w  #16, %d4
    bhs.s   .Lplay_poll
    moveq   #1, %d0
    lsl.w   %d4, %d0
    or.w    %d0, MB_ACTIVE_MASK(%a5)
.Lplay_poll:
    bsr     _poll_slot_cas
    bra     .Lcmd_done

.Lop_stop:
    move.w  MB_SLOT(%a5), %d4
    andi.w  #0x001F, %d4
    move.w  %d4, %d0
    lsl.w   #5, %d0
    lea     0(%a6, %d0.w), %a0      /* %a0 = SCSP slot base */
    move.w  %d4, %d0
    add.w   %d0, %d0
    lea     MB_W0_SHADOW(%a5), %a1
    adda.w  %d0, %a1                /* %a1 = &W0_shadow[slot] */

    moveq   #0, %d0
    move.w  %d0, 0x16(%a0)
    move.w  %d0, 0x14(%a0)
    move.w  #0x00FF, 0x0C(%a0)
    move.w  %d0, (%a0)
    move.w  %d0, (%a1)
    bsr     _do_kyonex
    bsr     _wait_one_sample

    cmpi.w  #16, %d4
    bhs.s   .Lstop_poll
    moveq   #1, %d0
    lsl.w   %d4, %d0
    not.w   %d0
    and.w   %d0, MB_ACTIVE_MASK(%a5)
.Lstop_poll:
    bsr     _poll_slot_cas
    bra     .Lcmd_done

.Lop_stop_all:
    movea.l %a6, %a0
    lea     MB_W0_SHADOW(%a5), %a1
    moveq   #0, %d0
    move.w  #0x00FF, %d1
    moveq   #31, %d7
.Lstop_all_loop:
    move.w  %d0, 0x16(%a0)
    move.w  %d0, 0x14(%a0)
    move.w  %d1, 0x0C(%a0)
    move.w  %d0, (%a0)
    move.w  %d0, (%a1)+
    adda.w  #0x20, %a0
    dbra    %d7, .Lstop_all_loop
    move.w  #0x1000, (%a6)      /* KYONEX = 1, KYONB = 0 across all 32 slots */
    bsr     _wait_one_sample
    /* Preserve DSP wet return on slots 14..15 when DSP is enabled (DISDL stays 0). */
    tst.w   MB_DSP_PRESET(%a5)
    beq.s   .Lstop_all_done
    move.w  MB_DSP_WET_LVL(%a5), %d1
    andi.w  #0x0007, %d1
    bsr     _set_dsp_return
.Lstop_all_done:
    clr.w   MB_ACTIVE_MASK(%a5)
    bsr     _poll_slot_cas
    bra     .Lcmd_done

.Lop_mvol:
    move.w  MB_PARAM0(%a5), %d0
    andi.w  #0x000F, %d0
    move.w  %d0, MB_MASTER_VOL(%a5)
    ori.w   #0x0200, %d0        /* Preserve MEM4MB = 1 */
    move.w  %d0, SCSP_MVOL(%a6)
    bra.s   .Lcmd_done

.Lop_pitch:
    move.w  MB_SLOT(%a5), %d0
    andi.w  #0x001F, %d0
    lsl.w   #5, %d0
    lea     0(%a6, %d0.w), %a0
    move.w  MB_W8_PITCH(%a5), 0x10(%a0)
    bra.s   .Lcmd_done

.Lop_mix:
    move.w  MB_SLOT(%a5), %d0
    andi.w  #0x001F, %d0
    lsl.w   #5, %d0
    lea     0(%a6, %d0.w), %a0
    move.w  MB_W6_TL(%a5), 0x0C(%a0)
    move.w  MB_W11_MIX(%a5), 0x16(%a0)
    bra.s   .Lcmd_done

.Lop_dsp_preset:
    move.w  MB_PARAM0(%a5), %d0
    andi.w  #0x0003, %d0
    move.w  MB_SLOT(%a5), %d1
    andi.w  #0x0007, %d1
    bsr     _apply_dsp_preset
    bra.s   .Lcmd_done

.Lop_voice_dsp:
    move.w  MB_SLOT(%a5), %d0
    andi.w  #0x001F, %d0
    lsl.w   #5, %d0
    lea     0(%a6, %d0.w), %a0
    move.w  MB_W10_DSP(%a5), 0x14(%a0)
    bra.s   .Lcmd_done

.Lop_cdda_vol:
    move.w  MB_W11_MIX(%a5), SCSP_SLOT16_W11(%a6)
    move.w  MB_PARAM0(%a5), SCSP_SLOT17_W11(%a6)

.Lcmd_done:
    move.w  %d3, MB_LAST_OPCODE(%a5)
    addq.w  #1, MB_CMDS_HANDLED(%a5)
    move.w  %d2, MB_ACK_SEQ(%a5)
    bra     .Lmain_loop

/* Apply DSP preset (%d0 = 0..3) and wet return level (%d1 = 0..7). Preserves %d5/%d6. */
_apply_dsp_preset:
    move.w  %d0, MB_DSP_PRESET(%a5)
    move.w  %d1, MB_DSP_WET_LVL(%a5)

    mulu    #22, %d0
    lea     _dsp_presets(%pc), %a0
    adda.w  %d0, %a0

    move.w  (%a0)+, SCSP_COEF+0(%a6)
    move.w  (%a0)+, SCSP_COEF+2(%a6)
    move.w  (%a0)+, SCSP_COEF+4(%a6)
    move.w  (%a0)+, SCSP_COEF+6(%a6)
    move.w  (%a0)+, SCSP_COEF+8(%a6)

    move.w  (%a0)+, SCSP_MADRS+0(%a6)
    move.w  (%a0)+, SCSP_MADRS+2(%a6)
    move.w  (%a0)+, SCSP_MADRS+4(%a6)
    move.w  (%a0)+, SCSP_MADRS+6(%a6)
    move.w  (%a0)+, SCSP_MADRS+8(%a6)
    move.w  (%a0)+, SCSP_MADRS+10(%a6)
    move.w  #0x0000, 0x0BFE(%a6) /* Touch MPRO[127] word 3 to re-commit DSP state on SSF */

    tst.w   MB_DSP_PRESET(%a5)
    bne.s   _set_dsp_return

    move.w  #0x0000, SCSP_SLOT14_W11(%a6)
    move.w  #0x0000, SCSP_SLOT15_W11(%a6)
    bsr     _clear_dsp_ring
    moveq   #0, %d5
    moveq   #0, %d6
    clr.w   MB_EFREG_PEAK_L(%a5)
    clr.w   MB_EFREG_PEAK_R(%a5)
    clr.w   MB_DSP_RING_NZ(%a5)
    rts

_set_dsp_return:
    lsl.w   #5, %d1             /* EFSDL[7:5] */
    move.w  %d1, %d0
    ori.w   #0x001F, %d0        /* EFPAN = 0x1F (full left) */
    move.w  %d0, SCSP_SLOT14_W11(%a6)
    ori.w   #0x000F, %d1        /* EFPAN = 0x0F (full right) */
    move.w  %d1, SCSP_SLOT15_W11(%a6)
    rts

/* Zero the 64 KiB SCSP DSP delay ring buffer (0x070000..0x07FFFF). Preserves %d5/%d6. */
_clear_dsp_ring:
    movea.l #DSP_RING_ADDR, %a0
    move.w  #16383, %d7
.Lclr_ring:
    clr.l   (%a0)+
    dbra    %d7, .Lclr_ring
    rts

/* Sample 4 rotating words from the DSP ring buffer to publish live MWT activity. */
_probe_dsp_ring:
    move.w  MB_TIMER_TICKS+2(%a5), %d0
    andi.w  #0x01FF, %d0
    lsl.w   #4, %d0
    movea.l #DSP_RING_ADDR, %a0
    adda.w  %d0, %a0
    moveq   #0, %d1

    move.w  (%a0), %d0
    bsr.s   .Lupd_ring_max
    move.w  0x1000(%a0), %d0
    bsr.s   .Lupd_ring_max
    move.w  0x4000(%a0), %d0
    bsr.s   .Lupd_ring_max
    move.w  0x5000(%a0), %d0
    bsr.s   .Lupd_ring_max

    move.w  %d1, MB_DSP_RING_NZ(%a5)
    rts

.Lupd_ring_max:
    tst.w   %d0
    bpl.s   .Lrm_pos
    neg.w   %d0
    bvc.s   .Lrm_pos
    move.w  #0x7FFF, %d0
.Lrm_pos:
    cmp.w   %d1, %d0
    ble.s   .Lrm_done
    move.w  %d0, %d1
.Lrm_done:
    rts

/* Trigger KYONEX across all 32 slots via slot 0 word 0 bit 12 using W0 shadow (zero reads). */
_do_kyonex:
    move.w  MB_W0_SHADOW(%a5), %d0
    ori.w   #0x1000, %d0
    move.w  %d0, (%a6)
    rts

/* Wait for one SCSP 44.1 kHz sample IRQ flag (bounded timeout). */
_wait_one_sample:
    move.w  #SAMPLE_IRQ_BIT, SCSP_SCIRE(%a6)
    move.w  #2000, %d1
.Lwait_sample:
    move.w  SCSP_SCIPD(%a6), %d0
    andi.w  #SAMPLE_IRQ_BIT, %d0
    bne.s   .Lwait_sample_done
    dbra    %d1, .Lwait_sample
.Lwait_sample_done:
    rts

/* Poll MSLC/CA for slots 0..7 (plus rotating 8-slot EG monitor bank across slots 8..31)
 * and publish 4-bit CA words, 32-bit live EG active mask (EG[4:0] < 0x1F), and raw slot 0
 * monitor word (CA[10:7] | SGC[6:5] | EG[4:0]) to mailbox.
 * Wait two 44.1 kHz sample IRQs after writing MSLC so real YMF292-F hardware completes
 * at least one full 32-slot pass before reading back CA/EG, then park MSLC back on slot 0.
 * Preserves %d2-%d6 and %a5-%a6. */
_poll_slot_cas:
    movem.l %d2-%d4, -(%sp)
    lea     MB_SLOT_CA(%a5), %a1
    moveq   #0, %d1
    moveq   #0, %d2
    moveq   #1, %d3
    moveq   #7, %d7
.Lpoll_ca_loop:
    move.w  %d1, SCSP_MSLC_CA(%a6)
    move.w  %d1, -(%sp)
    bsr     _wait_one_sample
    bsr     _wait_one_sample
    move.w  (%sp)+, %d1
    move.w  SCSP_MSLC_CA(%a6), %d0
    tst.w   %d1
    bne.s   .Lpoll_ca_not0
    move.w  %d0, %d4
    andi.w  #0x07FF, %d4
    move.w  %d4, MB_SLOT0_RAW_MON(%a5)
.Lpoll_ca_not0:
    move.w  %d0, %d4
    andi.w  #0x001F, %d4
    cmpi.w  #0x001F, %d4
    bhs.s   .Lpoll_ca_eg_off
    or.w    %d3, %d2
.Lpoll_ca_eg_off:
    lsr.w   #7, %d0
    andi.w  #0x000F, %d0
    move.w  %d0, (%a1)+
    add.w   %d3, %d3
    add.w   #0x0800, %d1
    dbra    %d7, .Lpoll_ca_loop

    andi.w  #0xFF00, MB_EG_ACTIVE_LO(%a5)
    or.w    %d2, MB_EG_ACTIVE_LO(%a5)

    /* Rotating 8-slot EG monitor bank across slots 8..31 keyed off Timer A ticks & 3. */
    move.w  MB_TIMER_TICKS+2(%a5), %d4
    andi.w  #0x0003, %d4
    beq.w   .Lpoll_ca_park

    move.w  %d4, %d1
    lsl.w   #7, %d1
    lsl.w   #7, %d1             /* bank 1->0x4000, 2->0x8000, 3->0xC000 */
    moveq   #0, %d2
    moveq   #1, %d3
    moveq   #7, %d7
.Lpoll_eg_loop:
    move.w  %d1, SCSP_MSLC_CA(%a6)
    move.w  %d1, -(%sp)
    bsr     _wait_one_sample
    bsr     _wait_one_sample
    move.w  (%sp)+, %d1
    move.w  SCSP_MSLC_CA(%a6), %d0
    andi.w  #0x001F, %d0
    cmpi.w  #0x001F, %d0
    bhs.s   .Lpoll_eg_off
    or.w    %d3, %d2
.Lpoll_eg_off:
    add.w   %d3, %d3
    add.w   #0x0800, %d1
    dbra    %d7, .Lpoll_eg_loop

    cmpi.w  #1, %d4
    bne.s   .Lpoll_eg_chk2
    lsl.w   #8, %d2
    andi.w  #0x00FF, MB_EG_ACTIVE_LO(%a5)
    or.w    %d2, MB_EG_ACTIVE_LO(%a5)
    bra.s   .Lpoll_ca_park
.Lpoll_eg_chk2:
    cmpi.w  #2, %d4
    bne.s   .Lpoll_eg_bank3
    andi.w  #0xFF00, MB_EG_ACTIVE_HI(%a5)
    or.w    %d2, MB_EG_ACTIVE_HI(%a5)
    bra.s   .Lpoll_ca_park
.Lpoll_eg_bank3:
    lsl.w   #8, %d2
    andi.w  #0x00FF, MB_EG_ACTIVE_HI(%a5)
    or.w    %d2, MB_EG_ACTIVE_HI(%a5)

.Lpoll_ca_park:
    move.w  #0x0000, SCSP_MSLC_CA(%a6)
    movem.l (%sp)+, %d2-%d4
    rts

/*
 * 24-step SCSP Hardware DSP stereo cross-feedback echo/reverb microprogram.
 * NOFL is bit 8 (0x0100) of w3; MRT/MWT occur on odd steps; IWT follows MRT by 2 steps.
 */
    .align 2
_dsp_mpro:
    .word 0x0000, 0x0000, 0x0000, 0x0000    /* Step 00: NOP */
    .word 0x0000, 0x0000, 0x2000, 0x0104    /* Step 01: MRT | NOFL | MASA(1) */
    .word 0x0000, 0x0000, 0x0000, 0x0000    /* Step 02: NOP */
    .word 0x0000, 0x0020, 0x2000, 0x0108    /* Step 03: IWT(0) | MRT | NOFL | MASA(2) */
    .word 0x0000, 0x0000, 0x0000, 0x0000    /* Step 04: NOP */
    .word 0x0000, 0x0021, 0x2000, 0x0110    /* Step 05: IWT(1) | MRT | NOFL | MASA(4) */
    .word 0x0000, 0x0000, 0x0000, 0x0000    /* Step 06: NOP */
    .word 0x0000, 0x0022, 0x2000, 0x0114    /* Step 07: IWT(2) | MRT | NOFL | MASA(5) */
    .word 0x0000, 0x0000, 0x0000, 0x0000    /* Step 08: NOP */
    .word 0x0000, 0x0023, 0x0000, 0x0000    /* Step 09: IWT(3) */
    .word 0x0000, 0xA800, 0x0002, 0x0000    /* Step 10: ACC  = MIXS[0] * COEF[0] */
    .word 0x0000, 0xA000, 0x0001, 0x0200    /* Step 11: ACC += MEMS[0] * COEF[1] */
    .word 0x0000, 0xA080, 0x0001, 0x0400    /* Step 12: ACC += MEMS[2] * COEF[2] */
    .word 0x0000, 0x0000, 0x4000, 0x0100    /* Step 13: MWT | NOFL | MASA(0) (L delay) */
    .word 0x0000, 0xA840, 0x0002, 0x0000    /* Step 14: ACC  = MIXS[1] * COEF[0] */
    .word 0x0000, 0xA080, 0x0001, 0x0200    /* Step 15: ACC += MEMS[2] * COEF[1] */
    .word 0x0000, 0xA000, 0x0001, 0x0400    /* Step 16: ACC += MEMS[0] * COEF[2] */
    .word 0x0000, 0x0000, 0x4000, 0x010C    /* Step 17: MWT | NOFL | MASA(3) (R delay) */
    .word 0x0000, 0xA000, 0x0002, 0x0600    /* Step 18: ACC  = MEMS[0] * COEF[3] */
    .word 0x0000, 0xA040, 0x0001, 0x0800    /* Step 19: ACC += MEMS[1] * COEF[4] */
    .word 0x0000, 0x0000, 0x1E00, 0x0000    /* Step 20: EWT | EWA(14) -> EFREG[14] */
    .word 0x0000, 0xA080, 0x0002, 0x0600    /* Step 21: ACC  = MEMS[2] * COEF[3] */
    .word 0x0000, 0xA0C0, 0x0001, 0x0800    /* Step 22: ACC += MEMS[3] * COEF[4] */
    .word 0x0000, 0x0000, 0x1F00, 0x0000    /* Step 23: EWT | EWA(15) -> EFREG[15] */

/*
 * 4 DSP presets: 5 COEF words + 6 MADRS words = 11 words (22 bytes) each.
 */
    .align 2
_dsp_presets:
    /* Preset 0: OFF */
    .word 0x0000, 0x0000, 0x0000, 0x0000, 0x0000
    .word 0x0000, 100, 200, 0x4000, 0x4064, 0x40C8

    /* Preset 1: STEREO ECHO */
    .word 0x4CC8, 0x3D70, 0x1998, 0x5330, 0x2668
    .word 0x0000, 8820, 13230, 0x4000, 0x4000 + 11025, 0x4000 + 14700

    /* Preset 2: HALL REVERB */
    .word 0x4668, 0x4290, 0x28F8, 0x4668, 0x3998
    .word 0x0000, 3109, 7487, 0x4000, 0x4000 + 4219, 0x4000 + 9613

    /* Preset 3: ROOM SLAP */
    .word 0x4F60, 0x2CD0, 0x1708, 0x5998, 0x2CD0
    .word 0x0000, 1985, 3749, 0x4000, 0x4000 + 2734, 0x4000 + 4851
