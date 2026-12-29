/* A .text.* input falls back to flash without this extension. No KEEP:
   functions not reachable from this image should still be garbage-collected. */
SECTIONS {
  .ram_hot : ALIGN(4) {
    __ram_hot_start = .;
    *(.text.ram_hot .text.ram_hot.*)
    . = ALIGN(4);
    __ram_hot_end = .;
  } > RWTEXT

  /* Third-party code cannot be annotated in this workspace. Keep the
     version-sensitive selectors and their SRAM cost separate. */
  .ram_dependencies : ALIGN(4) {
    __slint_dependency_start = .;
    /* The offscreen renderer is instantiated in demo_ui, the live Surface in
       the firmware. Do not pull two sets of renderer visitors into SRAM. */
    *(EXCLUDE_FILE (*demo_ui*) .text.*i_slint_core*partial_renderer* EXCLUDE_FILE (*demo_ui*) .text.*i_slint_core*item_rendering*)
    *(EXCLUDE_FILE (*demo_ui*) .text.*i_slint_core*item_tree*visit*)
    /* Keep clipping and geometry hot, not keyboard focus traversal or the
       per-input dispatchers. The radio task now also holds BLE host state. */
    *(.text.*i_slint_core*item_tree*ItemRc*geometry* .text.*i_slint_core*item_tree*ItemRc*clip*)
    *(.text.*i_slint_core*item_tree*ItemRc*map_to_window* .text.*i_slint_core*item_tree*ItemRc*parent_item*)
    /* Keep text layout hot, but not the text editor, context menus or drop glue. */
    /* Keep generic property bindings and repeater construction in flash: each
       screen adds specializations, competing with the station task for SRAM. */
    *(.text.*i_slint_core*textlayout* .text.*i_slint_core*items*text_layout_info*)

    *(EXCLUDE_FILE (*demo_ui*) .text.*i_slint_renderer_software*RenderToBuffer* EXCLUDE_FILE (*demo_ui*) .text.*i_slint_renderer_software*pixelfont*)
    *(.text.*i_slint_renderer_software*PhysicalRegion* .text.*i_slint_renderer_software*region_line_ranges*)
    /* The shared UI also generates geometry for Mini-only screens. Reserve
       SRAM for repeatedly animated trees and scrolling network rows. */
    *(.text.*InnerDemo*item_geometry* .text.*InnerPulse*item_geometry*)
    *(.text.*InnerNetworks*item_geometry* .text.*get_item_ref*)
    *(.text.*i_slint_core*model*visit_instances* .text.*i_slint_core*model*ensure_children_instantiated*)
    /* Responsive geometry needs SRAM on every frame. Keep infrequent pointer
       dispatch in flash rather than reducing the reserved stack. */
    *(.text.*i_slint_core*resolved_font_request*)
    *(EXCLUDE_FILE (*demo_ui*) .text.*i_slint_renderer_software*fonts*)
    *(EXCLUDE_FILE (*demo_ui*) .text.*i_slint_renderer_software*draw_texture_line*Rgb565Pixel* EXCLUDE_FILE (*demo_ui*) .text.*from_target_texture*)
    __slint_dependency_end = .;

    *(.text.*linked_list_allocator* .text.*embedded_alloc* .text.*__rust_*alloc*)
    *(.text.*esp_hal*critical_section* .text.*esp_sync*LockGuard*)

    . = ALIGN(4);
  } > RWTEXT
}
INSERT BEFORE .rwtext;
/* Like `.rwtext`, this code may still refer to flash. */
NOCROSSREFS_TO(.ram_hot .rwtext.checked)
NOCROSSREFS_TO(.ram_dependencies .rwtext.checked)
ASSERT(__ram_hot_end > __ram_hot_start, "No #[ram_hot] functions matched; check the linker script and target");
ASSERT(__slint_dependency_end > __slint_dependency_start, "No Slint text matched: check the compiler and renderer section names");
ASSERT(SIZEOF(.stack) >= 96K, "Hot SRAM placement leaves less than 96 KiB for the stack");
