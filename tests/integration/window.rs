// A window of a canvas must hold, byte for byte, what the same part of a whole-canvas draw holds.
//
// Each scene draws on a whole canvas once. Then the same scene draws on many windows of the same
// canvas (each its own `PixmapMut::from_bytes_window` over its own bytes) and every window is
// compared with the same part of the whole canvas. Nothing is allowed to differ by one bit.

use tiny_skia::*;

type Scene = fn(&mut PixmapMut, &Mask);

/// A background that is not transparent and not flat, so blending, clearing and masking show.
fn background(width: u32, height: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(width, height).unwrap();
    for (i, p) in pixmap.pixels_mut().iter_mut().enumerate() {
        let x = (i as u32 % width) as u8;
        let y = (i as u32 / width) as u8;
        *p = PremultipliedColorU8::from_rgba(x / 2, y / 3, x.wrapping_add(y) / 4, 200).unwrap();
    }
    pixmap
}

/// The pixels of `window` in a pixmap, tightly packed.
fn crop(pixmap: &Pixmap, window: IntRect) -> Vec<u8> {
    let mut out = Vec::new();
    for y in window.top()..window.bottom() {
        let start = (y as usize * pixmap.width() as usize + window.left() as usize) * 4;
        out.extend_from_slice(&pixmap.data()[start..start + window.width() as usize * 4]);
    }
    out
}

/// The part of a mask in `window`.
fn crop_mask(mask: &Mask, window: IntRect) -> Mask {
    let mut data = Vec::new();
    for y in window.top()..window.bottom() {
        let start = y as usize * mask.width() as usize + window.left() as usize;
        data.extend_from_slice(&mask.data()[start..start + window.width() as usize]);
    }
    Mask::from_vec(data, IntSize::from_wh(window.width(), window.height()).unwrap()).unwrap()
}

/// Windows over a canvas: its whole, single pixels, odd sizes (not multiples of the 8 and 16
/// pixel steps of the pipeline), the edges and corners, and a spread of positions.
fn windows(width: u32, height: u32) -> Vec<IntRect> {
    let mut list = vec![IntRect::from_xywh(0, 0, width, height).unwrap()];
    let sizes = [
        (1, 1),
        (2, 3),
        (7, 1),
        (1, 9),
        (16, 16),
        (17, 5),
        (33, 41),
        (64, 7),
        (width / 2, height / 3 + 1),
        (width, 5),
        (5, height),
        (width - 1, height - 1),
    ];
    let mut seed = 12345u32;
    let mut next = |max: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) % max.max(1)
    };
    for &(w, h) in &sizes {
        let w = w.clamp(1, width);
        let h = h.clamp(1, height);
        // The four corners.
        for &(x, y) in &[(0, 0), (width - w, 0), (0, height - h), (width - w, height - h)] {
            list.push(IntRect::from_xywh(x as i32, y as i32, w, h).unwrap());
        }
        // Some in the middle.
        for _ in 0..4 {
            let x = next(width - w + 1);
            let y = next(height - h + 1);
            list.push(IntRect::from_xywh(x as i32, y as i32, w, h).unwrap());
        }
    }
    list
}

fn check_with(scene: Scene, width: u32, height: u32, windows: &[IntRect]) {
    // A mask that is neither all on nor all off.
    let mut mask = Mask::new(width, height).unwrap();
    {
        let mut pb = PathBuilder::new();
        pb.push_circle(width as f32 * 0.5, height as f32 * 0.5, height as f32 * 0.45);
        pb.push_circle(width as f32 * 0.3, height as f32 * 0.4, height as f32 * 0.2);
        let path = pb.finish().unwrap();
        mask.fill_path(&path, FillRule::EvenOdd, true, Transform::identity());
    }

    let mut whole = background(width, height);
    scene(&mut whole.as_mut(), &mask);
    assert_ne!(whole.data(), background(width, height).data(), "the scene draws nothing");

    for &window in windows {
        let source = background(width, height);
        let mut data = crop(&source, window);
        let window_mask = crop_mask(&mask, window);
        {
            let mut pixmap =
                PixmapMut::from_bytes_window(&mut data, window, width, height).unwrap();
            assert_eq!(pixmap.window(), window);
            assert_eq!(pixmap.canvas_size(), (width, height));
            assert_eq!((pixmap.width(), pixmap.height()), (window.width(), window.height()));
            scene(&mut pixmap, &window_mask);
        }
        let expected = crop(&whole, window);
        if data != expected {
            let first = data.iter().zip(&expected).position(|(a, b)| a != b).unwrap();
            let pixel = first / 4;
            panic!(
                "window {:?} of {}x{} differs from the whole canvas at its pixel {}, {} \
                 (canvas {}, {}): got {:?} expected {:?}",
                window,
                width,
                height,
                pixel as u32 % window.width(),
                pixel as u32 / window.width(),
                window.x() as u32 + pixel as u32 % window.width(),
                window.y() as u32 + pixel as u32 / window.width(),
                &data[pixel * 4..pixel * 4 + 4],
                &expected[pixel * 4..pixel * 4 + 4],
            );
        }
    }
}

fn check(scene: Scene) {
    check_with(scene, 211, 157, &windows(211, 157));
}

/// The mask of the part of the canvas a pixmap holds: the scene gets one of the window's size.
fn solid(r: u8, g: u8, b: u8, a: u8, anti_alias: bool) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint.anti_alias = anti_alias;
    paint
}

fn blob(cx: f32, cy: f32, r: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.cubic_to(cx - r, cy - r * 1.3, cx + r * 0.2, cy - r * 1.1, cx + r, cy - r * 0.1);
    pb.quad_to(cx + r * 1.2, cy + r, cx + r * 0.1, cy + r * 0.8);
    pb.cubic_to(cx - r * 0.4, cy + r * 1.4, cx - r * 1.1, cy + r * 0.9, cx - r, cy);
    pb.close();
    pb.finish().unwrap()
}

fn star(cx: f32, cy: f32, r: f32) -> Path {
    let mut pb = PathBuilder::new();
    for i in 0..5 {
        let a = i as f32 * 4.0 * core::f32::consts::PI / 5.0 - 1.5707964;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.close();
    pb.finish().unwrap()
}

fn paths(pixmap: &mut PixmapMut, anti_alias: bool) {
    let ts = Transform::identity();
    pixmap.fill_path(
        &blob(60.3, 50.7, 40.2),
        &solid(220, 40, 30, 200, anti_alias),
        FillRule::Winding,
        ts,
        None,
    );
    pixmap.fill_path(
        &star(140.4, 80.2, 60.7),
        &solid(20, 90, 230, 180, anti_alias),
        FillRule::EvenOdd,
        ts,
        None,
    );
    pixmap.fill_path(
        &star(100.5, 100.5, 50.0),
        &solid(250, 250, 20, 255, anti_alias),
        FillRule::Winding,
        ts,
        None,
    );
    // Reaching past every edge of the canvas.
    pixmap.fill_path(
        &blob(100.0, 80.0, 400.0),
        &solid(0, 0, 0, 40, anti_alias),
        FillRule::Winding,
        ts,
        None,
    );
    // A thin sliver and a path that starts above the canvas.
    let mut pb = PathBuilder::new();
    pb.move_to(-30.2, -40.7);
    pb.line_to(250.3, 200.1);
    pb.line_to(250.0, 200.9);
    pb.line_to(-30.0, -39.9);
    pb.close();
    pixmap.fill_path(
        &pb.finish().unwrap(),
        &solid(0, 200, 0, 255, anti_alias),
        FillRule::Winding,
        ts,
        None,
    );
}

#[test]
fn fill_path_anti_aliased() {
    check(|p, _| paths(p, true));
}

#[test]
fn fill_path_aliased() {
    check(|p, _| paths(p, false));
}

#[test]
fn fill_path_transformed() {
    check(|p, _| {
        let ts = Transform::from_row(0.9, 0.35, -0.3, 1.1, 20.3, -5.7);
        p.fill_path(
            &blob(80.0, 60.0, 50.0),
            &solid(200, 30, 90, 220, true),
            FillRule::Winding,
            ts,
            None,
        );
        p.fill_path(
            &star(120.0, 90.0, 70.0),
            &solid(30, 130, 90, 150, false),
            FillRule::EvenOdd,
            Transform::from_rotate_at(33.0, 100.0, 80.0),
            None,
        );
    });
}

#[test]
fn fill_rect_all_kinds() {
    check(|p, _| {
        let ts = Transform::identity();
        for &aa in &[true, false] {
            let off = if aa { 0.0 } else { 70.0 };
            p.fill_rect(
                Rect::from_ltrb(10.3 + off, 12.6, 80.4 + off, 40.5).unwrap(),
                &solid(200, 100, 20, 255, aa),
                ts,
                None,
            );
            // Thin ones: one pixel wide and one pixel tall, and under one.
            p.fill_rect(
                Rect::from_ltrb(30.2 + off, 5.0, 31.1 + off, 150.0).unwrap(),
                &solid(10, 200, 100, 160, aa),
                ts,
                None,
            );
            p.fill_rect(
                Rect::from_ltrb(3.0, 90.3 + off / 10.0, 205.0, 90.6 + off / 10.0).unwrap(),
                &solid(10, 20, 200, 200, aa),
                ts,
                None,
            );
            p.fill_rect(
                Rect::from_ltrb(-20.0, -10.0, 300.0, 400.0).unwrap(),
                &solid(255, 255, 255, 30, aa),
                ts,
                None,
            );
            p.fill_rect(
                Rect::from_ltrb(50.5 + off, 60.5, 120.5 + off, 120.5).unwrap(),
                &solid(90, 20, 160, 255, aa),
                Transform::from_row(1.0, 0.2, -0.2, 1.0, 5.0, 3.0),
                None,
            );
        }
    });
}

fn strokes(pixmap: &mut PixmapMut, anti_alias: bool) {
    let ts = Transform::identity();
    let mut stroke = Stroke::default();
    stroke.width = 9.5;
    stroke.line_join = LineJoin::Round;
    stroke.line_cap = LineCap::Round;
    pixmap.stroke_path(&blob(70.2, 60.4, 40.0), &solid(200, 30, 30, 220, anti_alias), &stroke, ts, None);

    stroke.width = 14.0;
    stroke.line_join = LineJoin::Miter;
    stroke.line_cap = LineCap::Square;
    pixmap.stroke_path(&star(140.0, 90.0, 55.0), &solid(30, 30, 200, 200, anti_alias), &stroke, ts, None);

    stroke.width = 3.3;
    stroke.line_join = LineJoin::Bevel;
    stroke.line_cap = LineCap::Butt;
    stroke.dash = StrokeDash::new(vec![9.0, 4.5, 1.5, 4.5], 2.0);
    pixmap.stroke_path(&blob(100.0, 80.0, 70.0), &solid(0, 0, 0, 255, anti_alias), &stroke, ts, None);

    // Hairlines: zero width and thinner than a pixel, straight and curved.
    for (i, width) in [0.0f32, 0.3, 0.8, 1.0].iter().enumerate() {
        let mut thin = Stroke::default();
        thin.width = *width;
        thin.line_cap = [LineCap::Butt, LineCap::Round, LineCap::Square, LineCap::Butt][i];
        let mut pb = PathBuilder::new();
        pb.move_to(5.5, 10.0 + i as f32 * 33.0);
        pb.cubic_to(60.0, 10.0 + i as f32 * 33.0 + 60.0, 120.0, -30.0, 205.5, 20.0 + i as f32 * 35.0);
        pb.quad_to(100.0, 150.0, 20.0, 5.0 + i as f32 * 30.0);
        pb.line_to(150.0, 3.0);
        pixmap.stroke_path(
            &pb.finish().unwrap(),
            &solid(10, 150, 60, 255, anti_alias),
            &thin,
            ts,
            None,
        );
    }

    // Under a transform, thick and thin.
    let mut s = Stroke::default();
    s.width = 5.0;
    pixmap.stroke_path(
        &star(100.0, 80.0, 60.0),
        &solid(120, 0, 120, 255, anti_alias),
        &s,
        Transform::from_row(1.2, 0.3, -0.4, 0.9, 10.0, 5.0),
        None,
    );
    s.width = 0.4;
    pixmap.stroke_path(
        &star(100.0, 80.0, 60.0),
        &solid(0, 120, 120, 255, anti_alias),
        &s,
        Transform::from_scale(0.9, 1.1),
        None,
    );
}

#[test]
fn stroke_anti_aliased() {
    check(|p, _| strokes(p, true));
}

#[test]
fn stroke_aliased() {
    check(|p, _| strokes(p, false));
}

#[test]
fn gradients() {
    check(|p, _| {
        let stops = || {
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 40, 40, 255)),
                GradientStop::new(0.4, Color::from_rgba8(40, 255, 40, 128)),
                GradientStop::new(1.0, Color::from_rgba8(40, 40, 255, 255)),
            ]
        };
        let two = || {
            vec![
                GradientStop::new(0.0, Color::from_rgba8(10, 10, 10, 255)),
                GradientStop::new(1.0, Color::from_rgba8(250, 240, 230, 255)),
            ]
        };
        let rect = Rect::from_ltrb(0.0, 0.0, 211.0, 157.0).unwrap();

        for (i, mode) in [SpreadMode::Pad, SpreadMode::Repeat, SpreadMode::Reflect]
            .iter()
            .enumerate()
        {
            let mut paint = Paint::default();
            paint.anti_alias = i != 1;
            paint.shader = LinearGradient::new(
                Point::from_xy(20.3 + i as f32 * 10.0, 14.2),
                Point::from_xy(70.1 + i as f32 * 5.0, 50.9),
                stops(),
                *mode,
                Transform::from_rotate_at(10.0 * i as f32, 50.0, 50.0),
            )
            .unwrap();
            p.fill_path(
                &blob(40.0 + 60.0 * i as f32, 70.0, 45.0),
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );

            let mut paint = Paint::default();
            paint.shader = RadialGradient::new(
                Point::from_xy(100.0, 80.0),
                0.0 + 10.0 * i as f32,
                Point::from_xy(130.0, 70.0),
                50.0 + 10.0 * i as f32,
                two(),
                *mode,
                Transform::identity(),
            )
            .unwrap();
            paint.blend_mode = BlendMode::Multiply;
            p.fill_rect(rect, &paint, Transform::identity(), None);
        }

        let mut paint = Paint::default();
        paint.shader = SweepGradient::new(
            Point::from_xy(105.0, 78.0),
            0.0,
            360.0,
            stops(),
            SpreadMode::Pad,
            Transform::from_scale(1.0, 0.7),
        )
        .unwrap();
        paint.colorspace = ColorSpace::FullSRGBGamma;
        p.fill_path(&star(105.0, 78.0, 70.0), &paint, FillRule::EvenOdd, Transform::identity(), None);

        // The high quality pipeline.
        let mut paint = Paint::default();
        paint.force_hq_pipeline = true;
        paint.shader = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(211.0, 157.0),
            two(),
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        paint.blend_mode = BlendMode::Screen;
        p.fill_path(&blob(150.0, 100.0, 50.0), &paint, FillRule::Winding, Transform::identity(), None);
    });
}

#[test]
fn patterns_and_pixmaps() {
    check(|p, _| {
        let mut tile = Pixmap::new(23, 17).unwrap();
        tile.fill_path(
            &star(11.5, 8.5, 9.0),
            &solid(250, 80, 20, 255, true),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        tile.fill_rect(
            Rect::from_ltrb(0.0, 0.0, 6.0, 6.0).unwrap(),
            &solid(20, 80, 250, 120, false),
            Transform::identity(),
            None,
        );

        for (i, quality) in [FilterQuality::Nearest, FilterQuality::Bilinear, FilterQuality::Bicubic]
            .iter()
            .enumerate()
        {
            for (j, mode) in [SpreadMode::Pad, SpreadMode::Repeat, SpreadMode::Reflect]
                .iter()
                .enumerate()
            {
                let mut paint = Paint::default();
                paint.anti_alias = (i + j) % 2 == 0;
                paint.shader = Pattern::new(
                    tile.as_ref(),
                    *mode,
                    *quality,
                    0.8,
                    Transform::from_row(1.3, 0.2, -0.3, 1.2, 7.0 + i as f32 * 60.0, 5.0 + j as f32 * 50.0),
                );
                p.fill_path(
                    &blob(35.0 + i as f32 * 70.0, 28.0 + j as f32 * 50.0, 26.0),
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }

        let paint = PixmapPaint {
            opacity: 0.7,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        p.draw_pixmap(-5, 20, tile.as_ref(), &paint, Transform::identity(), None);
        p.draw_pixmap(190, 140, tile.as_ref(), &paint, Transform::identity(), None);
        p.draw_pixmap(
            30,
            30,
            tile.as_ref(),
            &paint,
            Transform::from_row(2.3, 0.4, -0.5, 2.9, 40.0, 10.0),
            None,
        );
        let mut nearest = paint;
        nearest.quality = FilterQuality::Nearest;
        nearest.blend_mode = BlendMode::Plus;
        p.draw_pixmap(100, 60, tile.as_ref(), &nearest, Transform::identity(), None);
    });
}

#[test]
fn blend_modes() {
    check(|p, _| {
        let modes = [
            BlendMode::Clear,
            BlendMode::Source,
            BlendMode::DestinationOver,
            BlendMode::SourceIn,
            BlendMode::DestinationOut,
            BlendMode::Xor,
            BlendMode::Plus,
            BlendMode::Multiply,
            BlendMode::Screen,
            BlendMode::Overlay,
            BlendMode::ColorDodge,
            BlendMode::SoftLight,
            BlendMode::Difference,
            BlendMode::Hue,
            BlendMode::Luminosity,
        ];
        for (i, mode) in modes.iter().enumerate() {
            let mut paint = solid(200, 90, 40, 190, i % 2 == 0);
            paint.blend_mode = *mode;
            p.fill_path(
                &blob(20.0 + (i % 5) as f32 * 42.0, 25.0 + (i / 5) as f32 * 50.0, 24.0),
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
            let mut stroke = Stroke::default();
            stroke.width = 3.0 + i as f32 * 0.3;
            p.stroke_path(
                &star(20.0 + (i % 5) as f32 * 42.0, 25.0 + (i / 5) as f32 * 50.0, 22.0),
                &paint,
                &stroke,
                Transform::identity(),
                None,
            );
        }
    });
}

#[test]
fn masks() {
    check(|p, canvas_mask| {
        // The scene gets a mask of the window's size: the part of the canvas mask there.
        assert_eq!((canvas_mask.width(), canvas_mask.height()), (p.width(), p.height()));
        let mask = canvas_mask.clone();
        let mask_ref = Some(&mask);
        let ts = Transform::identity();

        p.fill_path(&blob(100.0, 80.0, 90.0), &solid(220, 30, 30, 255, true), FillRule::Winding, ts, mask_ref);
        p.fill_path(&star(100.0, 80.0, 90.0), &solid(30, 30, 220, 200, false), FillRule::EvenOdd, ts, mask_ref);
        p.fill_rect(Rect::from_ltrb(10.5, 10.5, 200.0, 140.2).unwrap(), &solid(0, 200, 0, 100, true), ts, mask_ref);
        let mut stroke = Stroke::default();
        stroke.width = 6.0;
        p.stroke_path(&blob(100.0, 80.0, 60.0), &solid(0, 0, 0, 255, true), &stroke, ts, mask_ref);
        stroke.width = 0.5;
        p.stroke_path(&star(100.0, 80.0, 80.0), &solid(0, 0, 0, 255, true), &stroke, ts, mask_ref);

        let mut tile = Pixmap::new(12, 12).unwrap();
        tile.fill(Color::from_rgba8(255, 255, 0, 255));
        p.draw_pixmap(70, 60, tile.as_ref(), &PixmapPaint::default(), ts, mask_ref);

        // And a mask applied after drawing.
        p.apply_mask(&mask);
    });
}

#[test]
fn hostile_numbers() {
    check(|p, _| {
        let ts = Transform::identity();
        let mut pb = PathBuilder::new();
        pb.move_to(-1.0e6, -1.0e6);
        pb.line_to(1.0e6, 3.0e5);
        pb.cubic_to(2.0e6, 1.0e3, -1.0e3, 9.0e5, 10.0, 10.0);
        pb.close();
        let huge = pb.finish().unwrap();
        for &aa in &[true, false] {
            p.fill_path(&huge, &solid(10, 20, 30, 100, aa), FillRule::Winding, ts, None);
            let mut stroke = Stroke::default();
            stroke.width = 5000.0;
            stroke.dash = StrokeDash::new(vec![3.0, 2.0], 0.0);
            p.stroke_path(&blob(100.0, 80.0, 30.0), &solid(0, 0, 0, 90, aa), &stroke, ts, None);
            stroke.width = 0.2;
            p.stroke_path(&huge, &solid(0, 0, 0, 255, aa), &stroke, ts, None);
        }
    });
}

#[test]
fn canvases_past_the_tile_size() {
    // Wider and taller than the 8191 a tile holds: the windows reach across the seams.
    fn scene(p: &mut PixmapMut, _: &Mask) {
        let ts = Transform::identity();
        let (w, h) = p.canvas_size();
        let mut paint = solid(220, 40, 30, 200, true);
        paint.shader = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(w as f32, h as f32),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 0, 0, 255)),
                GradientStop::new(1.0, Color::from_rgba8(0, 0, 255, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let mut pb = PathBuilder::new();
        pb.move_to(3.3, 2.2);
        pb.cubic_to(w as f32 * 0.4, h as f32 * 1.2, w as f32 * 0.6, -(h as f32) * 0.2, w as f32 - 2.5, h as f32 - 1.5);
        pb.line_to(w as f32 * 0.5, h as f32 * 0.9);
        pb.close();
        let path = pb.finish().unwrap();
        p.fill_path(&path, &paint, FillRule::Winding, ts, None);
        p.fill_path(&path, &solid(0, 0, 0, 120, false), FillRule::EvenOdd, Transform::from_translate(1.5, 0.5), None);
        let mut stroke = Stroke::default();
        stroke.width = 0.0;
        p.stroke_path(&path, &solid(0, 255, 0, 255, true), &stroke, ts, None);
        stroke.width = 2.5;
        p.stroke_path(&path, &solid(255, 255, 0, 200, true), &stroke, ts, None);
        p.fill_rect(Rect::from_ltrb(w as f32 * 0.3, 1.0, w as f32 * 0.9, h as f32 - 1.0).unwrap(), &solid(9, 99, 199, 99, true), ts, None);
    }

    // 9000 wide: a seam at 8191.
    let (w, h) = (9000, 30);
    let mut list = vec![
        IntRect::from_xywh(0, 0, w, h).unwrap(),
        IntRect::from_xywh(8180, 0, 30, 30).unwrap(),
        IntRect::from_xywh(8191, 3, 40, 5).unwrap(),
        IntRect::from_xywh(8190, 0, 2, 30).unwrap(),
        IntRect::from_xywh(8000, 10, 1000, 11).unwrap(),
        IntRect::from_xywh(0, 0, 8191, 30).unwrap(),
        IntRect::from_xywh(8191, 0, 809, 30).unwrap(),
        IntRect::from_xywh(100, 1, 7, 7).unwrap(),
    ];
    check_with(scene, w, h, &list);

    // 30 wide, 9000 tall.
    let (w, h) = (30, 9000);
    list = vec![
        IntRect::from_xywh(0, 0, w, h).unwrap(),
        IntRect::from_xywh(0, 8180, 30, 30).unwrap(),
        IntRect::from_xywh(3, 8191, 5, 40).unwrap(),
        IntRect::from_xywh(0, 8190, 30, 2).unwrap(),
        IntRect::from_xywh(10, 8000, 11, 1000).unwrap(),
        IntRect::from_xywh(2, 4000, 9, 9).unwrap(),
    ];
    check_with(scene, w, h, &list);
}

#[test]
fn constructor_checks() {
    let mut data = vec![0u8; 4 * 10 * 10];
    let canvas = 20;
    let ok = |window: IntRect, len: usize| {
        let mut d = vec![0u8; len];
        PixmapMut::from_bytes_window(&mut d, window, canvas, canvas).is_some()
    };
    assert!(ok(IntRect::from_xywh(10, 10, 10, 10).unwrap(), 400));
    assert!(!ok(IntRect::from_xywh(11, 10, 10, 10).unwrap(), 400)); // past the canvas
    assert!(!ok(IntRect::from_xywh(-1, 0, 10, 10).unwrap(), 400)); // before it
    assert!(!ok(IntRect::from_xywh(0, 0, 10, 10).unwrap(), 399)); // too little data
    assert!(PixmapMut::from_bytes_window(&mut data, IntRect::from_xywh(0, 0, 10, 10).unwrap(), 0, 20).is_none());

    // An ordinary pixmap is its own window.
    let mut pixmap = Pixmap::new(7, 5).unwrap();
    let pm = pixmap.as_mut();
    assert_eq!(pm.window(), IntRect::from_xywh(0, 0, 7, 5).unwrap());
    assert_eq!(pm.canvas_size(), (7, 5));
}

#[test]
fn huge_numbers_never_index_outside_the_pixels() {
    // Paths and strokes with coordinates and widths near the limits of f32, on small canvases and
    // on windows. They draw something or nothing, and never panic.
    let mut lines = PathBuilder::new();
    lines.move_to(0.0, 0.0);
    lines.line_to(1.0e30, 1.0e30);
    let lines = lines.finish().unwrap();
    let mut short = PathBuilder::new();
    short.move_to(0.0, 0.0);
    short.line_to(10.0, 10.0);
    let short = short.finish().unwrap();
    let circle = PathBuilder::from_circle(1.0e30, -1.0e30, 1.0e30).unwrap();
    let rect = PathBuilder::from_rect(Rect::from_ltrb(-1.0e9, -1.0e9, 1.0e9, 1.0e9).unwrap());
    let blob = blob(10.0, 10.0, 1.0e20);

    for &(w, h) in &[(20u32, 20u32), (1, 1), (17, 3), (5000, 4), (3, 4000)] {
        for &aa in &[true, false] {
            for window in [None, Some(IntRect::from_xywh(0, 0, w.min(3), h.min(3)).unwrap())] {
                let mut data = vec![0u8; w as usize * h as usize * 4];
                let mut pixmap = match window {
                    Some(win) => {
                        let len = win.width() as usize * win.height() as usize * 4;
                        data.truncate(len);
                        PixmapMut::from_bytes_window(&mut data, win, w, h).unwrap()
                    }
                    None => PixmapMut::from_bytes(&mut data, w, h).unwrap(),
                };
                let paint = solid(1, 2, 3, 255, aa);
                for path in [&lines, &short, &circle, &rect, &blob] {
                    for width in [0.0f32, 0.5, 5.0, 1.0e10, 1.0e30, 3.0e38] {
                        let mut stroke = Stroke::default();
                        stroke.width = width;
                        pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
                        stroke.dash = StrokeDash::new(vec![1.0e-30, 1.0e-30], 0.0);
                        pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
                        stroke.line_cap = LineCap::Round;
                        stroke.line_join = LineJoin::Round;
                        stroke.dash = None;
                        pixmap.stroke_path(path, &paint, &stroke, Transform::from_scale(1.0e-5, 1.0e5), None);
                    }
                    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
                    pixmap.fill_path(path, &paint, FillRule::EvenOdd, Transform::from_rotate(33.0), None);
                    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::from_scale(1.0e30, 1.0e-30), None);
                }
            }
        }
    }
}

/// A path of many segments of every kind that wanders over the whole height of a tall canvas: its
/// edges lie above, across and below any window, so the jump to a window's top and the skipping of
/// segments away from it are both used.
fn long_path(width: f32, height: f32, turns: u32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(5.0, 3.0);
    for i in 0..turns {
        let t = i as f32 / turns as f32;
        let y = 3.0 + t * (height - 6.0);
        let x = width * 0.5 + (t * 37.0).sin() * (width * 0.45);
        match i % 3 {
            0 => pb.line_to(x, y),
            1 => pb.quad_to(width - x, y - 4.0, x, y),
            _ => pb.cubic_to(x, y - 9.0, width - x, y + 7.0, width * 0.5 + (t * 11.0).cos() * 20.0, y),
        }
    }
    pb.finish().unwrap()
}

fn long_outlines(pixmap: &mut PixmapMut, anti_alias: bool) {
    let (w, h) = (180.0, 700.0);
    let ts = Transform::identity();
    let path = long_path(w, h, 400);

    // A closed shape of many segments, both fill rules.
    pixmap.fill_path(&path, &solid(20, 120, 200, 230, anti_alias), FillRule::Winding, ts, None);
    pixmap.fill_path(&path, &solid(220, 120, 20, 120, anti_alias), FillRule::EvenOdd, Transform::from_translate(9.0, 0.0), None);

    // A long dashed stroke: thousands of small outline pieces.
    let mut stroke = Stroke::default();
    stroke.width = 4.5;
    stroke.line_join = LineJoin::Round;
    stroke.dash = StrokeDash::new(vec![5.0, 3.0, 1.0, 3.0], 1.5);
    pixmap.stroke_path(&path, &solid(0, 0, 0, 255, anti_alias), &stroke, ts, None);

    // A thick undashed stroke of the same path, under a transform.
    stroke.dash = None;
    stroke.width = 11.0;
    stroke.line_join = LineJoin::Miter;
    pixmap.stroke_path(
        &long_path(w, h, 90),
        &solid(120, 0, 160, 140, anti_alias),
        &stroke,
        Transform::from_row(1.0, 0.05, -0.1, 0.97, 8.0, -4.0),
        None,
    );
}

fn tall_windows(width: u32, height: u32) -> Vec<IntRect> {
    let mut list = vec![IntRect::from_xywh(0, 0, width, height).unwrap()];
    // Bands as the renderer cuts them, and odd places and sizes between.
    for &(y, h) in &[
        (0u32, 128u32),
        (128, 128),
        (256, 128),
        (384, 128),
        (512, 188),
        (699, 1),
        (0, 1),
        (333, 17),
        (101, 250),
        (640, 60),
    ] {
        list.push(IntRect::from_xywh(0, y as i32, width, h).unwrap());
        list.push(IntRect::from_xywh(31, y as i32, width - 47, h).unwrap());
    }
    list
}

#[test]
fn long_outlines_anti_aliased() {
    check_with(|p, _| long_outlines(p, true), 180, 700, &tall_windows(180, 700));
}

#[test]
fn long_outlines_aliased() {
    check_with(|p, _| long_outlines(p, false), 180, 700, &tall_windows(180, 700));
}
