// A solid colour drawn straight into the pixels must be the bytes the raster pipeline writes.
//
// Whole scenes are drawn twice, once as normal and once with the direct path switched off, on a
// destination that is neither flat nor premultiplied-looking, and every byte is compared. The
// exhaustive test over every coverage and colour is next to the blitter, where the blits can be
// called one by one.

use std::sync::Mutex;
use tiny_skia::*;

/// The switch is global, so the tests that use it take turns.
static SWITCH: Mutex<()> = Mutex::new(());

fn background(width: u32, height: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(width, height).unwrap();
    let mut seed = 7u32;
    for b in pixmap.data_mut() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *b = (seed >> 24) as u8;
    }
    pixmap
}

fn scene(pixmap: &mut PixmapMut, color: Color, mode: BlendMode, anti_alias: bool) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.blend_mode = mode;
    paint.anti_alias = anti_alias;

    let mut seed = 31u32;
    let mut next = move |max: f32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * max
    };
    for _ in 0..60 {
        let (x, y, r) = (next(200.0), next(150.0), 1.0 + next(30.0));
        let mut pb = PathBuilder::new();
        pb.push_circle(x, y, r);
        let circle = pb.finish().unwrap();
        pixmap.fill_path(&circle, &paint, FillRule::Winding, Transform::identity(), None);

        let rect = Rect::from_xywh(next(200.0), next(150.0), 0.3 + next(40.0), 0.3 + next(20.0)).unwrap();
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);

        let mut pb = PathBuilder::new();
        pb.move_to(next(200.0), next(150.0));
        pb.line_to(next(200.0), next(150.0));
        pb.line_to(next(200.0), next(150.0));
        pb.close();
        let triangle = pb.finish().unwrap();
        pixmap.fill_path(&triangle, &paint, FillRule::EvenOdd, Transform::from_rotate(next(90.0)), None);

        let stroke = Stroke { width: 0.2 + next(4.0), ..Stroke::default() };
        pixmap.stroke_path(&circle, &paint, &stroke, Transform::identity(), None);
        let hair = Stroke { width: 0.0, ..Stroke::default() };
        pixmap.stroke_path(&triangle, &paint, &hair, Transform::identity(), None);
    }
}

#[test]
fn scenes_match_the_pipeline() {
    let _turn = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
    let colors = [
        Color::from_rgba8(255, 0, 0, 255),
        Color::from_rgba8(12, 200, 99, 0),
        Color::from_rgba8(12, 200, 99, 1),
        Color::from_rgba8(12, 200, 99, 127),
        Color::from_rgba8(12, 200, 99, 128),
        Color::from_rgba8(200, 100, 50, 254),
        Color::from_rgba8(255, 255, 255, 77),
        Color::from_rgba(0.1234, 0.5678, 0.9101, 0.3333).unwrap(),
    ];
    for &color in &colors {
        for &mode in &[BlendMode::SourceOver, BlendMode::Source] {
            for &anti_alias in &[true, false] {
                let mut direct = background(211, 157);
                scene(&mut direct.as_mut(), color, mode, anti_alias);
                force_pipeline_for_solid_colors(true);
                let mut pipeline = background(211, 157);
                scene(&mut pipeline.as_mut(), color, mode, anti_alias);
                force_pipeline_for_solid_colors(false);
                assert!(
                    direct.data() == pipeline.data(),
                    "{:?} {:?} anti-alias {}",
                    color,
                    mode,
                    anti_alias
                );
            }
        }
    }
}

#[test]
fn windows_match_the_pipeline() {
    let _turn = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
    let color = Color::from_rgba8(30, 140, 220, 140);
    let window = IntRect::from_xywh(37, 21, 91, 67).unwrap();
    let mut results = Vec::new();
    for force in [false, true] {
        force_pipeline_for_solid_colors(force);
        let mut data = vec![0x5Au8; 91 * 67 * 4];
        let mut pixmap = PixmapMut::from_bytes_window(&mut data, window, 211, 157).unwrap();
        scene(&mut pixmap, color, BlendMode::SourceOver, true);
        results.push(data);
    }
    force_pipeline_for_solid_colors(false);
    assert!(results[0] == results[1]);
}
