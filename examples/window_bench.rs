// Times many small paths drawn on a whole canvas, and on the same canvas as bands (windows) one
// after the other. Run: cargo run --release --example window_bench
use std::time::Instant;
use tiny_skia::*;

fn blob(cx: f32, cy: f32, r: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.cubic_to(cx - r, cy - r * 1.3, cx + r * 0.2, cy - r * 1.1, cx + r, cy - r * 0.1);
    pb.quad_to(cx + r * 1.2, cy + r, cx + r * 0.1, cy + r * 0.8);
    pb.cubic_to(cx - r * 0.4, cy + r * 1.4, cx - r * 1.1, cy + r * 0.9, cx - r, cy);
    pb.close();
    pb.finish().unwrap()
}

fn scene(pixmap: &mut PixmapMut, paths: &[(Path, Paint<'static>)], strokes: bool) {
    let stroke = Stroke {
        width: 1.5,
        ..Stroke::default()
    };
    for (path, paint) in paths {
        if strokes {
            pixmap.stroke_path(path, paint, &stroke, Transform::identity(), None);
        } else {
            pixmap.fill_path(path, paint, FillRule::Winding, Transform::identity(), None);
        }
    }
}

fn main() {
    let (w, h) = (1920u32, 1080u32);
    let mut seed = 7u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let mut paths = Vec::new();
    for _ in 0..100_000 {
        let mut paint = Paint::default();
        paint.set_color_rgba8((rnd() * 255.0) as u8, (rnd() * 255.0) as u8, 90, 200);
        paths.push((blob(rnd() * w as f32, rnd() * h as f32, 2.0 + rnd() * 6.0), paint));
    }

    // The same paths with a gradient instead of a color.
    let gradient: Vec<(Path, Paint<'static>)> = paths
        .iter()
        .take(20_000)
        .map(|(path, _)| {
            let b = path.bounds();
            let mut paint = Paint::default();
            paint.shader = LinearGradient::new(
                Point::from_xy(b.left(), b.top()),
                Point::from_xy(b.right(), b.bottom()),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(255, 0, 0, 255)),
                    GradientStop::new(1.0, Color::from_rgba8(0, 0, 255, 255)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap();
            (path.clone(), paint)
        })
        .collect();
    {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let t = Instant::now();
            scene(&mut pixmap.as_mut(), &gradient, false);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!("gradient 20k paths: whole {:.1} ms", best);
    }

    for &strokes in &[false, true] {
        let mut best_whole = f64::MAX;
        let mut best_bands = f64::MAX;
        for _ in 0..3 {
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let t = Instant::now();
            scene(&mut pixmap.as_mut(), &paths, strokes);
            best_whole = best_whole.min(t.elapsed().as_secs_f64() * 1000.0);

            // 16 bands, one after the other.
            let mut bands = vec![0u8; w as usize * h as usize * 4];
            let rows = h / 16 + 1;
            let t = Instant::now();
            for (i, chunk) in bands.chunks_mut(w as usize * rows as usize * 4).enumerate() {
                let y = i as u32 * rows;
                let bh = (chunk.len() / (w as usize * 4)) as u32;
                let window = IntRect::from_xywh(0, y as i32, w, bh).unwrap();
                let mut band = PixmapMut::from_bytes_window(chunk, window, w, h).unwrap();
                scene(&mut band, &paths, strokes);
            }
            best_bands = best_bands.min(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(bands, pixmap.data());
        }
        println!(
            "{} 100k paths: whole {:.1} ms, 16 bands in a row {:.1} ms",
            if strokes { "stroke" } else { "fill  " },
            best_whole,
            best_bands
        );
    }
}
