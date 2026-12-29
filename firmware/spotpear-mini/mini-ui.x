/* Spotpear Mini v1.3 Flash-XIP UI layout (15 MiB factory partition).
 * ESP-IDF v5.5.4 2nd-stage bootloader requires exactly two mapped ROM segments
 * (DROM at 0x40000020 and IROM on the next 64 KiB page + 0x20). */
ENTRY(_flash_start)
/* ESP-IDF esp32p4.rom.ld (pre-ECO5). */
rtc_get_reset_reason = 0x4fc00018;
ets_update_cpu_frequency = 0x4fc00044;
ets_set_appcpu_boot_addr = 0x4fc000a8;
esp_rom_spi_cmd_config = 0x4fc00108;
esp_rom_spi_set_op_mode = 0x4fc00110;
Cache_Invalidate_Addr = 0x4fc003e4;
Cache_WriteBack_Addr = 0x4fc003f4;
ets_hmac_enable = 0x4fc00638;
ets_hmac_disable = 0x4fc0063c;
ets_hmac_calculate_message = 0x4fc00640;
ets_efuse_get_key_purpose = 0x4fc006b4;

MEMORY {
    ROM  (rx) : ORIGIN = 0x40000020, LENGTH = 14M - 32
    /* ECO1 has a hole between low SRAM and the cache-dependent upper bank.
       The ROM data at 0x4ff3ffe4 must survive startup stack painting. */
    SRAM (rwx): ORIGIN = 0x4ff10000, LENGTH = 96K
}
PHDRS {
    iram PT_LOAD FLAGS(5);
    dram PT_LOAD FLAGS(6);
    drom PT_LOAD FLAGS(4);
    irom PT_LOAD FLAGS(5);
}
SECTIONS {
    .iram : {
        KEEP(*(.ram.entry))
        *(.text.p4_v1_timer .text.p4_v1_vdma)
        *(.rwtext .rwtext.*)
        . = ALIGN(128);
    } > SRAM :iram
    .data : {
        *(.data .data.* .sdata .sdata.*)
        . = ALIGN(128);
    } > SRAM :dram
    .bss (NOLOAD) : {
        _bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        . = ALIGN(4);
        _bss_end = .;
    } > SRAM :dram
    .flash.appdesc : {
        KEEP(*(.flash.appdesc))
    } > ROM :drom
    .mini.setup : {
        __mini_setup = .;
        KEEP(*(.mini.setup))
    } > ROM :drom
    .rodata : {
        *(.rodata .rodata.* .srodata .srodata.*)
        . = ALIGN(4);
    } > ROM :drom
    .rom.gap (NOLOAD) : {
        . = ALIGN(0x10000) + 0x20;
    } > ROM :NONE
    .p4.v1_3.ui : {
        KEEP(*(.flash.entry))
        *(.text .text.*)
        . = ALIGN(4);
    } > ROM :irom
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) }
}
_stack_top = ORIGIN(SRAM) + LENGTH(SRAM);
_stack_start_cpu0 = _stack_top;
_stack_end_cpu0 = _stack_start_cpu0 - 80K;
_stack_start_cpu1 = _stack_end_cpu0;
_stack_end_cpu1 = _stack_start_cpu1 - 8K;
_sram_start = ORIGIN(SRAM);
ASSERT(SIZEOF(.flash.appdesc) == 256, "expected one esp_app_desc_t")
ASSERT(_stack_top <= 0x4ff2bbd0, "v1.3 UI stack exceeds low SRAM")
ASSERT(_bss_end <= _stack_end_cpu1, "v1.3 UI firmware overlaps worker stack")
