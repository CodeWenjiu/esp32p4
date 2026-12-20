/* Keep the event and render hot paths out of the external-memory cache
   shared by flash and PSRAM. Include monomorphizations in the app itself. */
SECTIONS {
  .slint_hot : ALIGN(4) {
    *(.text.*i_slint_core*partial_renderer* .text.*i_slint_core*item_rendering*)
    *(.text.*i_slint_core*item_tree*visit* .text.*i_slint_core*item_tree*ItemRc*)
    *(.text.*i_slint_core*properties* .text.*i_slint_core*textlayout* .text.*i_slint_core*items*text*)
    *(.text.*i_slint_core*process_mouse_input* .text.*i_slint_core*dispatch_event* .text.*i_slint_core*mouse_event*)
    *(.text.*i_slint_renderer_software*RenderToBuffer* .text.*i_slint_renderer_software*pixelfont*)
    *(.text.*i_slint_renderer_software*PhysicalRegion* .text.*i_slint_renderer_software*region_line_ranges*)
    /* At 200 MHz, keep repeated tree walks and temporary clip allocations in SRAM. */
    *(.text.*i_slint_core*item_tree*item_geometry* .text.*get_item_ref* .text.*vtable*VRc*ItemTree*drop*)
    *(.text.*i_slint_core*model*visit_instances* .text.*i_slint_core*model*ensure_children_instantiated*)
    *(.text.*i_slint_core*TouchArea* .text.*i_slint_core*handle_mouse_grab* .text.*i_slint_core*resolved_font_request*)
    *(.text.*i_slint_core*model*ensure_updated* .text.*i_slint_renderer_software*fonts*)
    *(.text.*i_slint_renderer_software*draw_texture_line*Rgb565Pixel* .text.*from_target_texture*)
    *(.text.*linked_list_allocator* .text.*embedded_alloc* .text.*__rust_*alloc*)
    *(.text.*esp_hal*critical_section* .text.*esp_sync*LockGuard*)
    __slint_backend_start = .;
    *(.text.*slint_backend*surface* .text.*slint_backend*RenderCache* .text.*slint_backend*scene*)
    __slint_backend_end = .;
    *(.text.*display*p4*ppa*)
    . = ALIGN(4);
  } > RWTEXT
}
INSERT BEFORE .rwtext;
/* Like .rwtext, this code may still refer to flash. */
NOCROSSREFS_TO(.slint_hot .rwtext.checked)
ASSERT(__slint_backend_start > ADDR(.slint_hot), "No Slint text matched: check the compiler and renderer section names");
ASSERT(__slint_backend_end > __slint_backend_start, "No slint-backend raster code matched: check the crate and section names");
ASSERT(SIZEOF(.stack) >= 96K, "Slint SRAM placement leaves less than 96 KiB for the stack");
