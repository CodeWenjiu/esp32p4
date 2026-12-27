/* P4 v1.3 low SRAM, below both the ROM download buffers (0x4ff296b8)
 * and the second-stage loader. No dependence on the L2 cache split. */
ENTRY(_flash_start)
/* ESP-IDF esp32p4.rom.ld (pre-ECO5). */
rtc_get_reset_reason = 0x4fc00018;
ets_update_cpu_frequency = 0x4fc00044;
ets_set_appcpu_boot_addr = 0x4fc000a8;
esp_rom_spi_cmd_config = 0x4fc00108;
esp_rom_spi_set_op_mode = 0x4fc00110;
Cache_Invalidate_Addr = 0x4fc003e4;
Cache_WriteBack_Addr = 0x4fc003f4;
MEMORY {
    DROM (r)  : ORIGIN = 0x40000020, LENGTH = 256
    IROM (rx) : ORIGIN = 0x40010020, LENGTH = 512K - 32
    SRAM (rwx): ORIGIN = 0x4ff10000, LENGTH = 96K
}
PHDRS {
    desc PT_LOAD FLAGS(4);
    entry PT_LOAD FLAGS(5);
    code PT_LOAD FLAGS(5);
    ram PT_LOAD FLAGS(6);
}
SECTIONS {
    /* Keep both boot and the SRAM diagnostic self-contained. Only the
     * Flash application accepts the USB trigger for the mapped radio task. */
    .flash.appdesc : { KEEP(*(.flash.appdesc)) } > DROM :desc
    .p4.v1_3.entry : {
        KEEP(*(.flash.entry))
        *(.text.*5radio* .text.*7network* .text.*7smoltcp* .text.*6hosted* .text.*6sdhost*)
        *libsmoltcp-*.rlib:*(.text.* .rodata.*)
        *libnetwork-*.rlib:*(.text.* .rodata.*)
        *libwireless-*.rlib:*(.text.* .rodata.*)
        *libsha2-*.rlib:*(.text.* .rodata.*)
        . = ALIGN(4);
    } > IROM :entry
    .text : {
        KEEP(*(.ram.entry))
        *(.text .text.*)
        *(.rodata .rodata.* .srodata .srodata.*)
        /* No implicit gap before cache-line-aligned DMA storage, even if
         * .data is empty. The image verifier requires contiguous sections. */
        . = ALIGN(128);
    } > SRAM :code
    .data : {
        *(.data .data.* .sdata .sdata.*)
        . = ALIGN(128);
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
_stack_start_cpu0 = _stack_top;
_stack_end_cpu0 = _stack_start_cpu0 - 16K;
_stack_start_cpu1 = _stack_end_cpu0;
_stack_end_cpu1 = _stack_start_cpu1 - 4K;
_sram_start = ORIGIN(SRAM);
ASSERT(SIZEOF(.flash.appdesc) == 256, "expected one esp_app_desc_t")
ASSERT(_flash_start == ORIGIN(IROM), "unexpected Flash entry")
ASSERT(_ram_start == ORIGIN(SRAM), "unexpected ROM download entry")
ASSERT(_bss_end <= _stack_end_cpu1, "v1.3 firmware overlaps worker stack")
