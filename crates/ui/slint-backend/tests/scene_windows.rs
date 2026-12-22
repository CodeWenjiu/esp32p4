use core::{ops::Range, time::Duration};
use display::{Accelerator, Mask};
use slint::PhysicalSize;
use slint_backend::{RenderCache, Scene, Ui};

const WIDTH: usize = 800;
const HEIGHT: usize = 400;
const SENTINEL: u16 = 0xdead;

slint::slint! {
    #[edition = "1.19"]
    export component PlanUi inherits Window {
        width: 800px;
        height: 400px;
        background: black;
        in-out property <bool> first: false;
        in-out property <bool> second: false;

        // Three overlapping rectangles per group. Each group splits into four
        // disjoint strips, and the two groups cannot cheaply merge.
        Rectangle { x: 0px; y: 0px; width: 160px; height: 80px;
            background: root.first ? white : red; }
        Rectangle { x: 80px; y: 40px; width: 160px; height: 80px;
            background: root.first ? white : red; }
        Rectangle { x: 160px; y: 80px; width: 160px; height: 80px;
            background: root.first ? white : red; }

        Rectangle { x: 400px; y: 200px; width: 160px; height: 80px;
            background: root.second ? white : green; }
        Rectangle { x: 480px; y: 240px; width: 160px; height: 80px;
            background: root.second ? white : green; }
        Rectangle { x: 560px; y: 280px; width: 160px; height: 80px;
            background: root.second ? white : green; }
    }
}

struct RejectAccelerator;

impl Accelerator for RejectAccelerator {
    type Error = core::fmt::Error;

    fn fill(
        &mut self,
        _: &mut [u16],
        _: Range<usize>,
        _: Range<usize>,
        _: u16,
    ) -> Result<(), Self::Error> {
        Err(core::fmt::Error)
    }

    fn copy(
        &mut self,
        _: &mut [u16],
        _: &[u16],
        _: Range<usize>,
        _: Range<usize>,
    ) -> Result<(), Self::Error> {
        Err(core::fmt::Error)
    }

    fn blend(
        &mut self,
        _: &mut [u16],
        _: Range<usize>,
        _: Range<usize>,
        _: Mask<'_>,
    ) -> Result<(), Self::Error> {
        Err(core::fmt::Error)
    }
}

#[test]
fn more_than_six_unmergeable_windows_still_copy_every_dirty_pixel() {
    let view = Ui::new(
        PhysicalSize::new(WIDTH as u32, HEIGHT as u32),
        || Duration::ZERO,
        PlanUi::new,
    );
    let mut canvas = vec![0x5555u16; WIDTH * HEIGHT];
    let mut back = vec![SENTINEL; WIDTH * HEIGHT];
    let mut cache_storage = [];
    let mut cache = RenderCache::new(&mut cache_storage);
    let mut accelerator = RejectAccelerator;

    {
        let mut scene = Scene::new(&mut canvas);

        // Seed the scene and Slint's partial-rendering cache.
        scene
            .draw(&view, &mut back, &mut cache, &mut accelerator)
            .unwrap();

        view.component.set_first(true);
        back.fill(SENTINEL);
        let first_damage = scene
            .draw(&view, &mut back, &mut cache, &mut accelerator)
            .unwrap();
        assert_eq!(first_damage.iter().count(), 4);

        view.component.set_second(true);
        back.fill(SENTINEL);
        let second_damage = scene
            .draw(&view, &mut back, &mut cache, &mut accelerator)
            .unwrap();
        assert_eq!(second_damage.iter().count(), 4);
    }

    let rects = [
        (0..160, 0..80),
        (80..240, 40..120),
        (160..320, 80..160),
        (400..560, 200..280),
        (480..640, 240..320),
        (560..720, 280..360),
    ];
    for (xs, ys) in rects {
        for y in ys {
            for x in xs.clone() {
                let index = y * WIDTH + x;
                assert_eq!(back[index], canvas[index]);
                assert_ne!(back[index], SENTINEL);
            }
        }
    }
}
