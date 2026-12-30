OUTPUT_ARCH(m68k)
ENTRY(_start)

SECTIONS
{
    . = 0x00000000;
    .vectors 0x00000000 : {
        KEEP(*(.vectors))
    }

    . = 0x00000400;
    .text 0x00000400 : {
        *(.text .text.*)
        *(.rodata .rodata.*)
    }

    /DISCARD/ : {
        *(.comment)
        *(.note*)
        *(.eh_frame*)
    }
}
