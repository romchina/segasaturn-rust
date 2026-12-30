OUTPUT_FORMAT("elf32-sh")
OUTPUT_ARCH(sh)
ENTRY(_start)

MEMORY {
  HWRAM (rwx) : ORIGIN = 0x06004000, LENGTH = 0x000FC000
}

SECTIONS {
  .text 0x06004000 : {
    KEEP(*(.text.startup))
    *(.text .text.*)
    . = ALIGN(4);
  } > HWRAM

  .rodata : {
    . = ALIGN(4);
    *(.rodata .rodata.*)
    . = ALIGN(4);
  } > HWRAM

  .data : {
    . = ALIGN(4);
    *(.data .data.*)
    . = ALIGN(4);
  } > HWRAM

  .bss (NOLOAD) : {
    . = ALIGN(4);
    __bss_start = .;
    *(.bss .bss.*)
    *(COMMON)
    . = ALIGN(4);
    __bss_end = .;
  } > HWRAM

  . = ALIGN(16);
  __heap_start = .;
  ___heap_start = .;
  __heap_end = 0x060F0000;
  ___heap_end = 0x060F0000;
  _slave_stack = 0x060F7FFC;
  ___slave_stack = 0x060F7FFC;
  _master_stack = 0x060FFFFC;
  ___master_stack = 0x060FFFFC;
  _stack_top = 0x060FFFFC;

  /DISCARD/ : {
    *(.comment)
    *(.eh_frame*)
    *(.note*)
  }
}
