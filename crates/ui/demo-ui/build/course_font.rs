//! The Slint compiler bakes every literal into every font at every UI size.
//! Render the dynamic course labels once at their actual size instead.
use std::{collections::BTreeSet, env, fmt::Write, fs, path::PathBuf};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
    zeno::Format,
};

const SIZE: i16 = 20;

fn characters() -> BTreeSet<char> {
    // GBK preserves the two GB2312 Han levels at rows 16–87. The final
    // five cells of level one are unassigned in GB2312.
    let mut chars = BTreeSet::new();
    for row in 0xb0..=0xf7 {
        let end = if row == 0xd7 { 0xf9 } else { 0xfe };
        for column in 0xa1..=end {
            let bytes = [row, column];
            let decoded = encoding_rs::GBK
                .decode_without_bom_handling_and_without_replacement(&bytes)
                .expect("GB2312 Han character");
            chars.extend(decoded.chars());
        }
    }
    assert_eq!(chars.len(), 6763);
    chars.extend(' '..='~');
    chars.extend('！'..='～');
    chars.extend('Ⅰ'..='Ⅻ');
    chars.extend('α'..='ω');
    chars.extend('Α'..='Ω');
    chars.extend("□…·—–‘’“”《》〈〉「」『』【】、。〇×÷±≈≤≥℃°²³".chars());
    chars
}

pub fn generate() {
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let paths = env::var_os("SLINT_FONT_PATH").unwrap();
    let path = env::split_paths(&paths)
        .find(|path| path.is_file())
        .expect("expected the Source Han Sans SC face from nix develop");
    let bytes = fs::read(path).expect("read course font");
    let font = FontRef::from_index(&bytes, 0).expect("parse course font");
    let cmap = font.charmap();
    let metrics = font.metrics(&[]);
    let advances = font.glyph_metrics(&[]);
    let scale = f32::from(SIZE) / f32::from(metrics.units_per_em);
    let mut context = ScaleContext::new();
    let mut scaler = context.builder(font).size(f32::from(SIZE)).build();
    let mut render = Render::new(&[Source::Outline]);
    render.format(Format::Alpha);

    let mut chars = Vec::new();
    let mut alpha = Vec::new();
    let mut glyphs = String::new();
    for ch in characters() {
        let id = cmap.map(ch);
        if id == 0 {
            assert!(!matches!(ch, '\u{4e00}'..='\u{9fff}' | '□'), "missing {ch}");
            continue;
        }
        let advance = (advances.advance_width(id) * scale * 64.0).round() as i16;
        let image = render.render(&mut scaler, id).unwrap_or_default();
        let p = image.placement;
        assert_eq!(image.data.len(), (p.width * p.height) as usize);
        assert!(ch == ' ' || !image.data.is_empty(), "empty glyph for {ch}");
        chars.push(ch);
        writeln!(
            glyphs,
            "glyph({}, {}, {}, {}, {}, {advance}),",
            alpha.len(),
            p.left,
            p.top - p.height as i32,
            p.width,
            p.height,
        )
        .unwrap();
        alpha.extend_from_slice(&image.data);
    }
    // Keep the large alpha maps in a single binary blob. Rust only parses
    // the character map and one small descriptor per glyph.
    let count = chars.len();
    let dimensions = [
        f32::from(metrics.units_per_em),
        metrics.ascent,
        -metrics.descent,
        metrics.x_height,
        metrics.cap_height,
    ];
    let source = format!(
        "const SIZE: i16 = {SIZE};
         const METRICS: [f32; 5] = {dimensions:?};
         static CHARS: [char; {count}] = {chars:?};
         static GLYPHS: [BitmapGlyph; {count}] = [{glyphs}];"
    );
    fs::write(dir.join("course-alpha.bin"), alpha).expect("write course glyphs");
    fs::write(dir.join("course-font.rs"), source).expect("write course font index");
}
