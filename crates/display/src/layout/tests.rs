use super::*;
use crate::Mask;
use crate::st7102::PORTRAIT_480X854;

#[repr(align(128))]
struct Scratch([u8; SCRATCH_BYTES]);

impl Scratch {
    fn zeroed() -> Self {
        Self([0u8; SCRATCH_BYTES])
    }
}

fn mask(rgb: [u8; 3]) -> Mask<'static> {
    Mask {
        data: &[0; 40],
        stride: 16,
        rgb,
    }
}

#[test]
fn st7102_frame_size_and_contains() {
    let layout = Layout::new(PORTRAIT_480X854.width, PORTRAIT_480X854.height).unwrap();
    assert_eq!(layout.width, 480);
    assert_eq!(layout.height, 854);
    assert_eq!(layout.frame_bytes(), 480 * 854 * 2);
    assert_eq!(layout.frame_bytes(), 819_840);
    assert_eq!(layout.frame_bytes() % ALIGN, 0);

    let pixels = layout.frame_bytes() / 2;
    assert!(layout.contains(pixels, &(0..480), &(0..854)));
    assert!(layout.contains(pixels, &(1..480), &(1..854)));
    assert!(!layout.contains(pixels, &(0..480), &(0..855)));
    assert!(!layout.contains(pixels, &(0..481), &(0..854)));
    assert!(!layout.contains(pixels, &(10..10), &(0..1)));
    assert!(!layout.contains(pixels, &(0..1), &(10..10)));
    assert!(!layout.contains(pixels - 1, &(0..1), &(0..1)));
    assert!(!layout.contains(pixels + 1, &(0..1), &(0..1)));
}

#[test]
fn other_width_layout_and_cache_band() {
    let wide = Layout::new(320, 240).unwrap();
    assert_eq!(wide.frame_bytes(), 320 * 240 * 2);
    assert_eq!(wide.frame_bytes(), 153_600);
    assert_eq!(wide.band(&(0..1)), 0..1);

    let st7102 = Layout::new(480, 854).unwrap();
    assert_eq!(st7102.band(&(0..1)), 0..2);
    assert_eq!(st7102.band(&(3..5)), 2..6);
    assert_eq!(st7102.band(&(4..6)), 4..6);
    assert_eq!(st7102.band(&(851..853)), 850..854);
    assert_eq!(st7102.band(&(853..854)), 852..854);
    assert_eq!(st7102.band(&(852..854)), 852..854);

    for y in [0..1, 1..2, 3..5, 28..29, 851..853, 852..854] {
        let band = st7102.band(&y);
        assert!(band.start <= y.start && y.end <= band.end);
        assert_eq!((band.start * st7102.width * 2) % ALIGN, 0);
        assert_eq!((band.end * st7102.width * 2) % ALIGN, 0);
    }

    let narrow = Layout::new(16, 8).unwrap();
    assert_eq!(narrow.band(&(1..2)), 0..4);
    assert_eq!(narrow.band(&(4..5)), 4..8);
    assert_eq!(narrow.band(&(5..8)), 4..8);
    let band = narrow.band(&(1..2));
    assert_eq!((band.start * narrow.width * 2) % ALIGN, 0);
    assert_eq!((band.end * narrow.width * 2) % ALIGN, 0);
}

#[test]
fn layout_rejects_invalid_geometry() {
    assert!(Layout::new(0, 64).is_none());
    assert!(Layout::new(64, 0).is_none());
    assert!(Layout::new(0, 0).is_none());
    assert!(Layout::new(1 << 14, 64).is_none());
    assert!(Layout::new(64, 1 << 14).is_none());
    assert!(Layout::new(1, 1).is_none());
    assert!(Layout::new(3, 21).is_none());
    assert!(Layout::new(1, 64).is_some());
    assert!(Layout::new((1 << 14) - 1, 64).is_some());
}

#[test]
fn mask_short_last_row_and_stride() {
    let m = mask([1, 2, 3]);
    assert!(m.fits(8, 3));
    assert!(
        !Mask {
            data: &[0; 39],
            ..m
        }
        .fits(8, 3)
    );

    let exact = Mask {
        data: &[0; 12],
        stride: 7,
        rgb: [0; 3],
    };
    assert!(exact.fits(5, 2));
    assert!(
        !Mask {
            data: &[0; 11],
            ..exact
        }
        .fits(5, 2)
    );
    assert!(!Mask { stride: 4, ..exact }.fits(5, 2));
}

#[test]
fn mask_rejects_zero_and_overflow() {
    let base = mask([0; 3]);
    assert!(!base.fits(0, 1));
    assert!(!base.fits(1, 0));

    let huge = Mask {
        data: &[],
        stride: usize::MAX,
        rgb: [0; 3],
    };
    assert!(!huge.fits(1, usize::MAX));
    assert!(!huge.fits(2, 2));
    assert!(!Mask { stride: 8, ..base }.fits(8, usize::MAX));
}

#[test]
fn tile_stages_and_commits_with_offsets() {
    const W: usize = 8;
    const H: usize = 16;
    let layout = Layout::new(W, H).unwrap();

    let mut frame = [0u16; W * H];
    for row in 0..H {
        for col in 0..W {
            frame[row * W + col] = 1000 + (row * W + col) as u16;
        }
    }
    let source = frame;

    let x = 1..6;
    let y = 2..4;
    let alpha_data = [
        10u8, 11, 12, 13, 14, 0xEE, 0xEE, // row 0, short last row below
        20, 21, 22, 23, 24,
    ];
    let m = Mask {
        data: &alpha_data,
        stride: 7,
        rgb: [0; 3],
    };

    let mut scratch = Scratch::zeroed();
    let tile = Tile::stage(&mut scratch.0, &frame, layout, &x, &y, m).unwrap();
    assert_eq!(tile.pitch, 8);
    assert_eq!(tile.background.len(), 64);
    assert_eq!(tile.alpha.len(), 128);

    for i in 0..y.len() {
        for j in 0..x.len() {
            assert_eq!(
                tile.background[i * tile.pitch + j],
                frame[(y.start + i) * W + x.start + j]
            );
            assert_eq!(tile.alpha[i * tile.pitch + j], alpha_data[i * 7 + j]);
        }
        for j in x.len()..tile.pitch {
            assert_eq!(tile.background[i * tile.pitch + j], 0);
            assert_eq!(tile.alpha[i * tile.pitch + j], 0);
        }
    }
    assert_eq!(frame, source);

    for i in 0..y.len() {
        for j in 0..x.len() {
            tile.background[i * tile.pitch + j] = 7000 + (i * 10 + j) as u16;
        }
    }

    let mut dest = [0xAAAAu16; 12 * 6];
    tile.commit(&mut dest, 12, x.clone(), y.clone());

    for row in 0..6 {
        for col in 0..12 {
            let expected = if (y.start..y.end).contains(&row) && (x.start..x.end).contains(&col) {
                7000 + ((row - y.start) * 10 + (col - x.start)) as u16
            } else {
                0xAAAA
            };
            assert_eq!(dest[row * 12 + col], expected);
        }
    }
}

#[test]
fn tile_rejects_bad_inputs_and_oversized_region() {
    let layout = Layout::new(8, 16).unwrap();
    let frame = [0u16; 128];
    let x = 0..8;
    let y = 0..2;
    let m = Mask {
        data: &[0; 16],
        stride: 8,
        rgb: [0; 3],
    };

    let mut scratch = Scratch::zeroed();
    assert!(
        Tile::stage(
            &mut scratch.0[..SCRATCH_BYTES - 1],
            &frame,
            layout,
            &x,
            &y,
            m
        )
        .is_none()
    );
    assert!(Tile::stage(&mut scratch.0, &[0u16; 127], layout, &x, &y, m).is_none());
    assert!(Tile::stage(&mut scratch.0, &frame, layout, &(1..1), &y, m).is_none());
    assert!(Tile::stage(&mut scratch.0, &frame, layout, &x, &(15..17), m).is_none());
    assert!(
        Tile::stage(
            &mut scratch.0,
            &frame,
            layout,
            &x,
            &y,
            Mask {
                data: &[0; 15],
                ..m
            }
        )
        .is_none()
    );

    let big_layout = Layout::new(64, 128).unwrap();
    let big_frame = [0u16; 64 * 128];
    let big_mask_data = [0u8; 65 * 64];
    let big_mask = Mask {
        data: &big_mask_data,
        stride: 64,
        rgb: [0; 3],
    };
    assert!(
        Tile::stage(
            &mut scratch.0,
            &big_frame,
            big_layout,
            &(0..64),
            &(0..65),
            big_mask
        )
        .is_none()
    );
}
