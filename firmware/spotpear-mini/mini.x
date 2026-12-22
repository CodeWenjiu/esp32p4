/* ESP32-P4 v1.3. Use the intersection of the ROM stub IRAM window and
 * the early bootloader's low SRAM, regardless of the cache configuration. */
ENTRY(_flash_start)
MEMORY {
    DROM (r)  : ORIGIN = 0x40000020, LENGTH = 256
    IROM (rx) : ORIGIN = 0x40010020, LENGTH = 32
    SRAM (rwx): ORIGIN = 0x4ff10000, LENGTH = 16K
}
PHDRS {
    desc PT_LOAD FLAGS(4);
    entry PT_LOAD FLAGS(5);
    code PT_LOAD FLAGS(5);
    ram PT_LOAD FLAGS(6);
}
SECTIONS {
    /* The P4 bootloader requires exactly two MMU mappings. Neither is
     * referenced after the Flash trampoline branches into SRAM. */
    .flash.appdesc : { KEEP(*(.flash.appdesc)) } > DROM :desc
    .p4.v1_3.entry : { KEEP(*(.flash.entry)) } > IROM :entry
    .text : {
        KEEP(*(.ram.entry))
        *(.text .text.*)
        *(.rodata .rodata.* .srodata .srodata.*)
        . = ALIGN(16);
    } > SRAM :code
    .data : {
        *(.data .data.* .sdata .sdata.*)
        . = ALIGN(16);
    } > SRAM :ram
    .bss (NOLOAD) : {
        _bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        . = ALIGN(4);
        _bss_end = .;
    } > SRAM :ram
    /* Workspace feature unification can enable defmt in the PAC. This
     * image has only a text console and never loads a defmt dictionary. */
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .defmt .defmt.*) }
}
_stack_top = ORIGIN(SRAM) + LENGTH(SRAM);
ASSERT(SIZEOF(.flash.appdesc) == 256, "expected one esp_app_desc_t")
ASSERT(_flash_start == ORIGIN(IROM), "unexpected Flash entry")
ASSERT(_ram_start == ORIGIN(SRAM), "unexpected ROM download entry")
ASSERT(_bss_end <= _stack_top - 4K, "v1.3 firmware overlaps stack")
