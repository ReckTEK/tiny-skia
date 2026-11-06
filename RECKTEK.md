# The ReckTEK fork of tiny-skia

Branch `recktek/0.12.0`, over upstream `e48b902`. [Tessera](https://github.com/ReckTEK/tessera) draws SVG through it, and the patches stay here. No patch may change a pixel: upstream's tests still pass, and the tests below hold the new paths to upstream's bytes.

| Patch | What it does |
|---|---|
| `PixmapMut::from_bytes_window(data, window, canvas_width, canvas_height)` | Holds only a window's pixels while everything draws in canvas coordinates. Every numeric decision uses the canvas as its clip, and only the writes are clipped, so a window gets the bytes a whole-canvas draw would give it |
| Direct solid colours in `RasterPipelineBlitter` | SourceOver and Source fills in linear space write pixels without starting the pipeline, with the exact sums of the lowp stages |
| Edge skipping | Segments outside the window are skipped before conversion, and active edges jump to the window's top with `x += dx * rows`, which is exact in fixed point |
| Reuse | Edge lists, `AlphaRuns` and a scratch path through thread-locals, with pipelines built lazily and `Path::transform_into` |
| Clipped blits | Spans beyond the pixmap used to index out of bounds and panic |
| Wrapping `u16x16` arithmetic | Overlay's blend overflowed in debug builds. Release builds always wrapped, so the bytes are the same |

`tests/integration/window.rs` draws scenes on many windows and compares each with a whole-canvas draw, byte for byte. `tests/integration/direct.rs` compares the direct path with the pipeline on every coverage. `force_pipeline_for_solid_colors` is a hidden switch for that test only.

`Cargo.lock` is committed here, because the ReckTEK pipeline builds with `--locked`.
