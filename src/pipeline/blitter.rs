// Copyright 2016 Google Inc.
// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use crate::{BlendMode, Color, LengthU32, Paint, PixmapRef, PremultipliedColorU8, Shader};
use crate::{ALPHA_U8_OPAQUE, ALPHA_U8_TRANSPARENT};

use crate::alpha_runs::AlphaRun;
use crate::blitter::{Blitter, Mask};
use crate::color::AlphaU8;
use crate::geom::ScreenIntRect;
use crate::mask::SubMaskRef;
use crate::math::LENGTH_U32_ONE;
use crate::pipeline::{self, RasterPipeline, RasterPipelineBuilder};
use crate::pixmap::SubPixmapMut;

/// What the three pipelines of a blitter are made from.
enum Source<'a> {
    /// A paint: its shader, the blend mode it ended up with and whether a mask is applied.
    Paint {
        paint: &'a Paint<'a>,
        blend_mode: BlendMode,
        has_mask: bool,
    },
    /// Writing coverage into an 8 bit mask.
    Coverage,
}

#[derive(Copy, Clone)]
enum Kind {
    AntiH,
    Rect,
    Mask,
}

impl Source<'_> {
    /// Makes one of the pipelines. `None` when the shader cannot make its stages.
    fn build(&self, kind: Kind) -> Option<RasterPipeline> {
        match *self {
            Source::Paint {
                paint,
                blend_mode,
                has_mask,
            } => {
                let mut p = RasterPipelineBuilder::new();
                p.set_force_hq_pipeline(paint.force_hq_pipeline);
                if !paint.shader.push_stages(paint.colorspace, &mut p) {
                    return None;
                }

                if has_mask {
                    p.push(pipeline::Stage::MaskU8);
                }

                match kind {
                    Kind::AntiH | Kind::Mask => {
                        let (scale, lerp) = match kind {
                            Kind::AntiH => (pipeline::Stage::Scale1Float, pipeline::Stage::Lerp1Float),
                            _ => (pipeline::Stage::ScaleU8, pipeline::Stage::LerpU8),
                        };
                        if blend_mode.should_pre_scale_coverage() {
                            p.push(scale);
                            p.push(pipeline::Stage::LoadDestination);
                            if let Some(stage) = paint.colorspace.expand_dest_stage() {
                                p.push(stage);
                            }
                            if let Some(blend_stage) = blend_mode.to_stage() {
                                p.push(blend_stage);
                            }
                        } else {
                            p.push(pipeline::Stage::LoadDestination);
                            if let Some(stage) = paint.colorspace.expand_dest_stage() {
                                p.push(stage);
                            }
                            if let Some(blend_stage) = blend_mode.to_stage() {
                                p.push(blend_stage);
                            }

                            p.push(lerp);
                        }

                        if let Some(stage) = paint.colorspace.compress_stage() {
                            p.push(stage);
                        }
                        p.push(pipeline::Stage::Store);
                    }
                    Kind::Rect => {
                        if blend_mode == BlendMode::SourceOver && !has_mask {
                            if let Some(stage) = paint.colorspace.compress_stage() {
                                p.push(stage);
                            }
                            // TODO: ignore when dither_rate is non-zero
                            p.push(pipeline::Stage::SourceOverRgba);
                        } else {
                            if blend_mode != BlendMode::Source {
                                p.push(pipeline::Stage::LoadDestination);
                                if let Some(blend_stage) = blend_mode.to_stage() {
                                    if let Some(stage) = paint.colorspace.expand_dest_stage() {
                                        p.push(stage);
                                    }
                                    p.push(blend_stage);
                                }
                            }

                            if let Some(stage) = paint.colorspace.compress_stage() {
                                p.push(stage);
                            }
                            p.push(pipeline::Stage::Store);
                        }
                    }
                }

                Some(p.compile())
            }
            Source::Coverage => {
                let color = Color::WHITE.premultiply();
                let mut p = RasterPipelineBuilder::new();
                p.push_uniform_color(color);
                match kind {
                    Kind::AntiH => {
                        p.push(pipeline::Stage::LoadDestinationU8);
                        p.push(pipeline::Stage::Lerp1Float);
                    }
                    Kind::Rect => {}
                    Kind::Mask => {
                        p.push(pipeline::Stage::LoadDestinationU8);
                        p.push(pipeline::Stage::LerpU8);
                    }
                }
                p.push(pipeline::Stage::StoreU8);
                Some(p.compile())
            }
        }
    }
}

/// The pipeline of `kind`, made the first time it is needed (most draws use one or two of the
/// three).
fn pipeline_of<'p>(
    slot: &'p mut Option<RasterPipeline>,
    source: &Source,
    kind: Kind,
) -> Option<&'p mut RasterPipeline> {
    if slot.is_none() {
        *slot = source.build(kind);
    }
    slot.as_mut()
}

/// While true, no blitter takes the direct path for solid colours, so tests can compare it with
/// the raster pipeline.
static FORCE_PIPELINE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Makes every blitter made after this call use the raster pipeline for solid colours too, or lets
/// it use the direct path again. For tests that compare the two; not part of the API.
#[doc(hidden)]
pub fn force_pipeline_for_solid_colors(on: bool) {
    FORCE_PIPELINE.store(on, core::sync::atomic::Ordering::Relaxed);
}

/// A solid colour drawn straight into the pixels, with the sums the low precision pipeline does
/// for the same stages: no stage list, no function pointers, no 16 pixel steps for a run of one.
#[derive(Copy, Clone)]
struct Direct {
    /// The premultiplied colour as the pipeline holds it: `(channel * 255 + 0.5) as u16`.
    s: [u16; 4],
    /// SourceOver (coverage scales the colour, then the colour goes over) or Source (coverage
    /// lerps the destination to the colour).
    over: bool,
}

/// One pixel is `((d * k + b) >> 8) + a` per channel, `d` being the destination channel. Both blend
/// modes and every coverage reduce to this.
#[derive(Copy, Clone)]
struct Params {
    k: u16,
    b: [u16; 4],
    a: [u16; 4],
}

impl Direct {
    /// The sums for a coverage of `c` (0..=255): `scale_1_float` or `scale_u8` then `source_over`
    /// for SourceOver, `lerp_1_float` or `lerp_u8` for Source.
    #[inline(always)]
    fn mask(&self, c: u16) -> Params {
        let s = self.s;
        if self.over {
            let a = [
                (s[0] * c + 255) >> 8,
                (s[1] * c + 255) >> 8,
                (s[2] * c + 255) >> 8,
                (s[3] * c + 255) >> 8,
            ];
            Params {
                k: 255 - a[3],
                b: [255; 4],
                a,
            }
        } else {
            Params {
                k: 255 - c,
                b: [s[0] * c + 255, s[1] * c + 255, s[2] * c + 255, s[3] * c + 255],
                a: [0; 4],
            }
        }
    }

    /// The sums for full coverage with SourceOver: `source_over_rgba`.
    #[inline(always)]
    fn rect(&self) -> Params {
        Params {
            k: 255 - self.s[3],
            b: [255; 4],
            a: self.s,
        }
    }
}

#[inline(always)]
fn apply(p: &mut PremultipliedColorU8, q: &Params) {
    let d: &mut [u8; 4] = bytemuck::cast_mut(p);
    d[0] = (((d[0] as u16 * q.k + q.b[0]) >> 8).wrapping_add(q.a[0])) as u8;
    d[1] = (((d[1] as u16 * q.k + q.b[1]) >> 8).wrapping_add(q.a[1])) as u8;
    d[2] = (((d[2] as u16 * q.k + q.b[2]) >> 8).wrapping_add(q.a[2])) as u8;
    d[3] = (((d[3] as u16 * q.k + q.b[3]) >> 8).wrapping_add(q.a[3])) as u8;
}

/// The coverage of an anti-aliased run as the pipeline's `from_float` makes it.
#[inline(always)]
fn coverage_of(alpha: AlphaU8) -> u16 {
    let f = alpha as f32 * (1.0 / 255.0);
    (f * 255.0 + 0.5) as u16
}

pub struct RasterPipelineBlitter<'a, 'b: 'a> {
    mask: Option<SubMaskRef<'a>>,
    pixmap_src: PixmapRef<'a>,
    pixmap: &'a mut SubPixmapMut<'b>,
    /// The pixels the pixmap has, in draw coordinates. Every blit is clipped to it.
    bounds: ScreenIntRect,
    memset2d_color: Option<PremultipliedColorU8>,
    /// Set for a solid colour that needs no pipeline.
    direct: Option<Direct>,
    source: Source<'a>,
    blit_anti_h_rp: Option<RasterPipeline>,
    blit_rect_rp: Option<RasterPipeline>,
    blit_mask_rp: Option<RasterPipeline>,
    is_mask: bool,
}

impl<'a, 'b: 'a> RasterPipelineBlitter<'a, 'b> {
    pub fn new(
        paint: &'a Paint<'a>,
        mask: Option<SubMaskRef<'a>>,
        pixmap: &'a mut SubPixmapMut<'b>,
    ) -> Option<Self> {
        // Make sure that `mask` has the same size as `pixmap`.
        if let Some(mask) = mask {
            if mask.size.width() != pixmap.size.width()
                || mask.size.height() != pixmap.size.height()
            {
                log::warn!("Pixmap and Mask are expected to have the same size");
                return None;
            }
        }

        // Fast-reject.
        // This is basically SkInterpretXfermode().
        match paint.blend_mode {
            // `Destination` keep the pixmap unchanged. Nothing to do here.
            BlendMode::Destination => return None,
            BlendMode::DestinationIn if paint.shader.is_opaque() && paint.is_solid_color() => {
                return None
            }
            _ => {}
        }

        // We can strength-reduce SourceOver into Source when opaque.
        let mut blend_mode = paint.blend_mode;
        if paint.shader.is_opaque() && blend_mode == BlendMode::SourceOver && mask.is_none() {
            blend_mode = BlendMode::Source;
        }

        // When we're drawing a constant color in Source mode, we can sometimes just memset.
        let mut memset2d_color = None;
        if paint.is_solid_color() && blend_mode == BlendMode::Source && mask.is_none() {
            // Unlike Skia, our shader cannot be constant.
            // Therefore there is no need to run a raster pipeline to get shader's color.
            if let Shader::SolidColor(ref color) = paint.shader {
                memset2d_color = Some(color.premultiply().to_color_u8());
            }
        };

        // A solid colour in SourceOver or Source, linear, without a mask, needs no pipeline at all.
        let mut direct = None;
        if mask.is_none()
            && !paint.force_hq_pipeline
            && paint.colorspace.expand_dest_stage().is_none()
            && paint.colorspace.compress_stage().is_none()
            && matches!(paint.blend_mode, BlendMode::SourceOver | BlendMode::Source)
            && !FORCE_PIPELINE.load(core::sync::atomic::Ordering::Relaxed)
        {
            if let Shader::SolidColor(ref color) = paint.shader {
                let c = paint.colorspace.expand_color(*color).premultiply();
                direct = Some(Direct {
                    s: [
                        (c.red() * 255.0 + 0.5) as u16,
                        (c.green() * 255.0 + 0.5) as u16,
                        (c.blue() * 255.0 + 0.5) as u16,
                        (c.alpha() * 255.0 + 0.5) as u16,
                    ],
                    over: blend_mode == BlendMode::SourceOver,
                });
            }
        }

        // Clear is just a transparent color memset.
        if blend_mode == BlendMode::Clear && !paint.anti_alias && mask.is_none() {
            blend_mode = BlendMode::Source;
            memset2d_color = Some(PremultipliedColorU8::TRANSPARENT);
        }

        let source = Source::Paint {
            paint,
            blend_mode,
            has_mask: mask.is_some(),
        };

        // A solid color always makes its stages. Any other shader may not (a gradient that cannot
        // be made), and then there is nothing to draw: find out now, with the pipeline that an
        // anti-aliased edge needs.
        let mut blit_anti_h_rp = None;
        if !paint.is_solid_color() {
            blit_anti_h_rp = Some(source.build(Kind::AntiH)?);
        }

        let pixmap_src = match paint.shader {
            Shader::Pattern(ref patt) => patt.pixmap,
            // Just a dummy one.
            _ => PixmapRef::from_bytes(&[0, 0, 0, 0], 1, 1).unwrap(),
        };

        let bounds = pixmap_bounds(pixmap)?;
        Some(RasterPipelineBlitter {
            mask,
            pixmap_src,
            pixmap,
            bounds,
            memset2d_color,
            direct,
            source,
            blit_anti_h_rp,
            blit_rect_rp: None,
            blit_mask_rp: None,
            is_mask: false,
        })
    }

    pub fn new_mask(pixmap: &'a mut SubPixmapMut<'b>) -> Option<Self> {
        let color = Color::WHITE.premultiply();

        let memset2d_color = Some(color.to_color_u8());

        let bounds = pixmap_bounds(pixmap)?;
        Some(RasterPipelineBlitter {
            mask: None,
            pixmap_src: PixmapRef::from_bytes(&[0, 0, 0, 0], 1, 1).unwrap(),
            pixmap,
            bounds,
            memset2d_color,
            direct: None,
            source: Source::Coverage,
            blit_anti_h_rp: None,
            blit_rect_rp: None,
            blit_mask_rp: None,
            is_mask: true,
        })
    }
}

/// The draw coordinates the pixmap has pixels at.
fn pixmap_bounds(pixmap: &SubPixmapMut) -> Option<ScreenIntRect> {
    ScreenIntRect::from_xywh(
        pixmap.origin_x,
        pixmap.origin_y,
        pixmap.size.width(),
        pixmap.size.height(),
    )
}

/// Clips the horizontal run `x..x + width` to the columns of `bounds`.
#[inline(always)]
fn clip_run(bounds: &ScreenIntRect, x: u32, width: u32) -> Option<(u32, LengthU32)> {
    let x0 = x.max(bounds.left());
    let x1 = x.saturating_add(width).min(bounds.right());
    if x0 >= x1 {
        return None;
    }
    LengthU32::new(x1 - x0).map(|w| (x0, w))
}

impl Blitter for RasterPipelineBlitter<'_, '_> {
    fn blit_h(&mut self, x: u32, y: u32, width: LengthU32) {
        if y < self.bounds.top() || y >= self.bounds.bottom() {
            return;
        }
        if let Some((x, width)) = clip_run(&self.bounds, x, width.get()) {
            let r = ScreenIntRect::from_xywh_safe(x, y, width, LENGTH_U32_ONE);
            self.blit_rect_clipped(&r);
        }
    }

    fn blit_anti_h(&mut self, mut x: u32, y: u32, aa: &mut [AlphaU8], runs: &mut [AlphaRun]) {
        if y < self.bounds.top() || y >= self.bounds.bottom() {
            return;
        }

        let mask_ctx = self.mask.map(|c| c.mask_ctx()).unwrap_or_default();

        let mut aa_offset = 0;
        let mut run_offset = 0;
        let mut run_opt = runs[0];
        while let Some(run) = run_opt {
            let width = LengthU32::from(run);

            // The part of the run that is on the pixmap.
            if let Some((cx, cw)) = clip_run(&self.bounds, x, width.get()) {
                match aa[aa_offset] {
                    ALPHA_U8_TRANSPARENT => {}
                    ALPHA_U8_OPAQUE => {
                        let r = ScreenIntRect::from_xywh_safe(cx, y, cw, LENGTH_U32_ONE);
                        self.blit_rect_clipped(&r);
                    }
                    alpha if self.direct.is_some() => {
                        let q = self.direct.unwrap().mask(coverage_of(alpha));
                        let start = self.pixmap.offset(cx as usize, y as usize);
                        for p in &mut self.pixmap.pixels_mut()[start..start + cw.get() as usize] {
                            apply(p, &q);
                        }
                    }
                    alpha => {
                        let rp = match pipeline_of(&mut self.blit_anti_h_rp, &self.source, Kind::AntiH) {
                            Some(v) => v,
                            None => return,
                        };
                        rp.ctx.current_coverage = alpha as f32 * (1.0 / 255.0);

                        let rect = ScreenIntRect::from_xywh_safe(cx, y, cw, LENGTH_U32_ONE);
                        rp.run(
                            &rect,
                            pipeline::AAMaskCtx::default(),
                            mask_ctx,
                            self.pixmap_src,
                            self.pixmap,
                        );
                    }
                }
            }

            x += width.get();
            run_offset += usize::from(run.get());
            aa_offset += usize::from(run.get());
            run_opt = runs[run_offset];
        }
    }

    fn blit_v(&mut self, x: u32, y: u32, height: LengthU32, alpha: AlphaU8) {
        if let Some(d) = self.direct {
            let r = ScreenIntRect::from_xywh_safe(x, y, LENGTH_U32_ONE, height);
            if let Some(r) = clip_rect(&self.bounds, &r) {
                let q = d.mask(alpha as u16);
                for yy in r.y()..r.bottom() {
                    let i = self.pixmap.offset(r.x() as usize, yy as usize);
                    apply(&mut self.pixmap.pixels_mut()[i], &q);
                }
            }
            return;
        }
        let bounds = ScreenIntRect::from_xywh_safe(x, y, LENGTH_U32_ONE, height);

        let mask = Mask {
            image: [alpha, alpha],
            bounds,
            row_bytes: 0, // so we reuse the 1 "row" for all of height
        };

        self.blit_mask(&mask, &bounds);
    }

    fn blit_anti_h2(&mut self, x: u32, y: u32, alpha0: AlphaU8, alpha1: AlphaU8) {
        if let Some(d) = self.direct {
            let r = ScreenIntRect::from_xywh(x, y, 2, 1).unwrap();
            if let Some(r) = clip_rect(&self.bounds, &r) {
                for xx in r.x()..r.right() {
                    let q = d.mask((if xx == x { alpha0 } else { alpha1 }) as u16);
                    let i = self.pixmap.offset(xx as usize, y as usize);
                    apply(&mut self.pixmap.pixels_mut()[i], &q);
                }
            }
            return;
        }
        let bounds = ScreenIntRect::from_xywh(x, y, 2, 1).unwrap();

        let mask = Mask {
            image: [alpha0, alpha1],
            bounds,
            row_bytes: 2,
        };

        self.blit_mask(&mask, &bounds);
    }

    fn blit_anti_v2(&mut self, x: u32, y: u32, alpha0: AlphaU8, alpha1: AlphaU8) {
        if let Some(d) = self.direct {
            let r = ScreenIntRect::from_xywh(x, y, 1, 2).unwrap();
            if let Some(r) = clip_rect(&self.bounds, &r) {
                for yy in r.y()..r.bottom() {
                    let q = d.mask((if yy == y { alpha0 } else { alpha1 }) as u16);
                    let i = self.pixmap.offset(x as usize, yy as usize);
                    apply(&mut self.pixmap.pixels_mut()[i], &q);
                }
            }
            return;
        }
        let bounds = ScreenIntRect::from_xywh(x, y, 1, 2).unwrap();

        let mask = Mask {
            image: [alpha0, alpha1],
            bounds,
            row_bytes: 1,
        };

        self.blit_mask(&mask, &bounds);
    }

    fn blit_rect(&mut self, rect: &ScreenIntRect) {
        if let Some(rect) = clip_rect(&self.bounds, rect) {
            self.blit_rect_clipped(&rect);
        }
    }

    fn blit_mask(&mut self, mask: &Mask, clip: &ScreenIntRect) {
        // The mask keeps its own bounds (its pixels are addressed from them); only the part
        // that is on the pixmap is drawn.
        let clip = match clip_rect(&self.bounds, clip) {
            Some(v) => v,
            None => return,
        };

        let aa_mask_ctx = pipeline::AAMaskCtx {
            pixels: mask.image,
            stride: mask.row_bytes,
            shift: (mask.bounds.left() + mask.bounds.top() * mask.row_bytes) as usize,
        };

        let mask_ctx = self.mask.map(|c| c.mask_ctx()).unwrap_or_default();

        if let Some(rp) = pipeline_of(&mut self.blit_mask_rp, &self.source, Kind::Mask) {
            rp.run(&clip, aa_mask_ctx, mask_ctx, self.pixmap_src, self.pixmap);
        }
    }
}

/// The part of `rect` inside `bounds`.
#[inline(always)]
fn clip_rect(bounds: &ScreenIntRect, rect: &ScreenIntRect) -> Option<ScreenIntRect> {
    let x0 = rect.left().max(bounds.left());
    let y0 = rect.top().max(bounds.top());
    let x1 = rect.right().min(bounds.right());
    let y1 = rect.bottom().min(bounds.bottom());
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    ScreenIntRect::from_xywh(x0, y0, x1 - x0, y1 - y0)
}

impl RasterPipelineBlitter<'_, '_> {
    /// Blits a rect that is already inside the pixmap.
    fn blit_rect_clipped(&mut self, rect: &ScreenIntRect) {
        if let Some(c) = self.memset2d_color {
            if self.is_mask {
                for y in 0..rect.height() {
                    let start = self
                        .pixmap
                        .offset(rect.x() as usize, (rect.y() + y) as usize);
                    let end = start + rect.width() as usize;
                    self.pixmap.data[start..end]
                        .iter_mut()
                        .for_each(|p| *p = c.alpha());
                }
            } else {
                for y in 0..rect.height() {
                    let start = self
                        .pixmap
                        .offset(rect.x() as usize, (rect.y() + y) as usize);
                    let end = start + rect.width() as usize;
                    self.pixmap.pixels_mut()[start..end]
                        .iter_mut()
                        .for_each(|p| *p = c);
                }
            }

            return;
        }

        if let Some(d) = self.direct {
            // Source is a memset above, so this is SourceOver.
            let q = d.rect();
            for y in rect.y()..rect.bottom() {
                let start = self.pixmap.offset(rect.x() as usize, y as usize);
                for p in &mut self.pixmap.pixels_mut()[start..start + rect.width() as usize] {
                    apply(p, &q);
                }
            }
            return;
        }

        let mask_ctx = self.mask.map(|c| c.mask_ctx()).unwrap_or_default();

        if let Some(rp) = pipeline_of(&mut self.blit_rect_rp, &self.source, Kind::Rect) {
            rp.run(
                rect,
                pipeline::AAMaskCtx::default(),
                mask_ctx,
                self.pixmap_src,
                self.pixmap,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Pixmap, PixmapMut};
    use core::num::NonZeroU16;

    /// A destination that has every channel value, including colours that are not premultiplied.
    fn background() -> Pixmap {
        let mut pixmap = Pixmap::new(40, 12).unwrap();
        let mut seed = 99u32;
        for b in pixmap.data_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (seed >> 24) as u8;
        }
        pixmap
    }

    /// Every blit the scan converters make, with `alpha` as the coverage.
    fn draw(paint: &Paint, alpha: u8, forced: bool, pixmap: &mut Pixmap) {
        let mut mut_pixmap: PixmapMut = pixmap.as_mut();
        let mut sub = mut_pixmap.as_subpixmap();
        let mut blitter = RasterPipelineBlitter::new(paint, None, &mut sub).unwrap();
        assert_eq!(blitter.direct.is_some(), !forced);

        // A run on the first row, one that passes the right edge, and one of a single pixel.
        for &(x, y, width) in &[(3u32, 0u32, 37u16), (30, 1, 20), (0, 2, 1), (39, 3, 1), (0, 4, 40)] {
            let mut runs = [None; 64];
            let mut aa = [0u8; 64];
            runs[0] = NonZeroU16::new(width);
            aa[0] = alpha;
            blitter.blit_anti_h(x, y, &mut aa, &mut runs);
        }
        blitter.blit_v(5, 5, LengthU32::new(4).unwrap(), alpha);
        blitter.blit_v(6, 10, LengthU32::new(9).unwrap(), alpha);
        blitter.blit_anti_h2(10, 5, alpha, alpha.wrapping_mul(7));
        blitter.blit_anti_h2(39, 6, alpha, alpha.wrapping_mul(3));
        blitter.blit_anti_v2(20, 6, alpha, alpha.wrapping_mul(5));
        blitter.blit_anti_v2(21, 11, alpha, alpha);
    }

    fn draw_rects(paint: &Paint, forced: bool, pixmap: &mut Pixmap) {
        let mut mut_pixmap: PixmapMut = pixmap.as_mut();
        let mut sub = mut_pixmap.as_subpixmap();
        let mut blitter = RasterPipelineBlitter::new(paint, None, &mut sub).unwrap();
        assert_eq!(blitter.direct.is_some(), !forced);
        blitter.blit_rect(&ScreenIntRect::from_xywh(1, 1, 38, 6).unwrap());
        blitter.blit_rect(&ScreenIntRect::from_xywh(30, 8, 30, 9).unwrap());
        blitter.blit_h(2, 9, LengthU32::new(37).unwrap());
        blitter.blit_h(0, 10, LengthU32::new(3).unwrap());
    }

    /// The direct path writes the bytes of the pipeline, for every colour, blend mode, coverage and
    /// destination.
    #[test]
    fn direct_path_equals_pipeline() {
        let mut colors = alloc::vec![];
        for &a in &[0u8, 1, 2, 64, 127, 128, 129, 200, 254, 255] {
            for &(r, g, b) in &[(0u8, 0u8, 0u8), (255, 255, 255), (255, 0, 0), (12, 200, 99), (127, 128, 129), (1, 254, 3)] {
                colors.push(Color::from_rgba8(r, g, b, a));
            }
        }
        colors.push(Color::from_rgba(0.1234, 0.5678, 0.9101, 0.3333).unwrap());
        colors.push(Color::from_rgba(1.0, 0.5, 0.25, 0.5).unwrap());

        let mut compared = 0;
        for &color in &colors {
            for &mode in &[BlendMode::SourceOver, BlendMode::Source] {
                let mut paint = Paint::default();
                paint.set_color(color);
                paint.blend_mode = mode;

                for alpha in 0..=255u8 {
                    let mut direct = background();
                    draw(&paint, alpha, false, &mut direct);
                    force_pipeline_for_solid_colors(true);
                    let mut pipeline = background();
                    draw(&paint, alpha, true, &mut pipeline);
                    force_pipeline_for_solid_colors(false);
                    assert!(
                        direct.data() == pipeline.data(),
                        "{:?} {:?} coverage {}",
                        color,
                        mode,
                        alpha
                    );
                    compared += 1;
                }

                let mut direct = background();
                draw_rects(&paint, false, &mut direct);
                force_pipeline_for_solid_colors(true);
                let mut pipeline = background();
                draw_rects(&paint, true, &mut pipeline);
                force_pipeline_for_solid_colors(false);
                assert!(direct.data() == pipeline.data(), "{:?} {:?} rects", color, mode);
            }
        }
        assert!(compared > 10_000);
    }
}
