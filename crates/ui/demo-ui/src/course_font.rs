//! A single static software-renderer font, using the same Slint 1.19 types
//! as the generated UI. All character data stays in memory-mapped Flash.
use slint::{
    ComponentHandle, SharedString,
    private_unstable_api::re_exports::{BitmapFont, BitmapGlyph, BitmapGlyphs, Slice, WindowInner},
};

include!(concat!(env!("OUT_DIR"), "/course-font.rs"));

const fn glyph(
    offset: usize,
    x: i16,
    y: i16,
    width: i16,
    height: i16,
    advance: i16,
) -> BitmapGlyph {
    const ALPHA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/course-alpha.bin"));
    let bytes = ALPHA
        .split_at(offset)
        .1
        .split_at((width * height) as usize)
        .0;
    BitmapGlyph {
        x: x * 64,
        y: y * 64,
        width,
        height,
        x_advance: advance,
        data: Slice::from_slice(bytes),
    }
}

static FONT: BitmapFont = BitmapFont {
    family_name: Slice::from_slice(b"Course Sans"),
    character_map: Slice::from_slice(&CHARS),
    units_per_em: METRICS[0],
    ascent: METRICS[1],
    descent: METRICS[2],
    x_height: METRICS[3],
    cap_height: METRICS[4],
    glyphs: Slice::from_slice(&[BitmapGlyphs {
        pixel_size: SIZE,
        glyph_data: Slice::from_slice(&GLYPHS),
    }]),
    weight: 400,
    italic: false,
    sdf: false,
};

pub(crate) fn register(ui: &crate::Demo) {
    // SoftwareRenderer deduplicates static fonts by pointer on the UI thread.
    WindowInner::from_pub(ui.window())
        .window_adapter()
        .renderer()
        .register_bitmap_font(&FONT);
}

/// Slint's bitmap renderer leaves missing glyphs blank. Mark them visibly
/// without changing the source data or allocating a second string.
pub(crate) fn text(value: &str) -> SharedString {
    let supported = |ch| CHARS.binary_search(&ch).is_ok();
    if value.chars().all(supported) {
        // The common case needs just one allocation of the exact UTF-8 size.
        return value.into();
    }
    value
        .chars()
        .map(|ch| if supported(ch) { ch } else { '□' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_labels_have_ink_and_explicit_missing_glyphs() {
        assert!(CHARS.windows(2).all(|pair| pair[0] < pair[1]));
        let label = "量子力学（Ⅱ）·龚老师 A-1…";
        assert_eq!(text(label), label);
        assert_eq!(text("张🙂"), "张□");
        for ch in label.chars().chain(['□']) {
            let g = &GLYPHS[CHARS.binary_search(&ch).unwrap()];
            assert!(g.x_advance > 0);
            if ch != ' ' {
                assert!(g.data.iter().any(|&alpha| alpha > 0), "blank {ch}");
            }
        }
    }
}
