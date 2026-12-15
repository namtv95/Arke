//! A pattern over the frame (the sidebar, the top bar): dots, a grid, lines, a checker in the
//! text's color, a film grain of light and dark specks, or a picture of the user's own, repeated. It is drawn over the frame's fill (and
//! its grain under a material) and never under the paper (the file list, the pages), so the list
//! reads as before.
//!
//! The papers say where they are while the window is laid out ([`paper_mark`]); the pattern,
//! painted after every element has its place, covers the window less those boxes. It is drawn
//! from one tile, made once per pattern, color and scale (a picture is decoded in the
//! background), anchored at the window's corner so the sidebar and the top bar line up.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{
    AnyElement, App, Bounds, Corners, Pixels, RenderImage, Rgba, Window, canvas, point, prelude::*,
    px, size,
};

use crate::settings::{FramePattern, Settings};
use crate::theme;

/// Side of a drawn pattern's tile, about, in device pixels: a whole number of cells.
const TILE: u32 = 256;
/// Side of the grain's tile in device pixels: larger, so its repeat isn't seen.
const GRAIN_TILE: u32 = 512;
/// Largest side of a picture, in pixels; a bigger one is scaled down to it.
const IMAGE_MAX: u32 = 512;

/// What is drawn now: the pattern, its picture and its strength (0..1).
#[derive(Clone, Debug, PartialEq)]
struct Spec {
    kind: FramePattern,
    image: Option<PathBuf>,
    opacity: f32,
}

/// A picture's tile is made for this: the file, as it was, at this strength.
#[derive(Clone, Debug, PartialEq)]
struct ImageKey {
    path: PathBuf,
    modified: Option<SystemTime>,
    opacity: u8,
}

/// A picture's tile, as far as it got.
enum ImageTile {
    Loading(ImageKey),
    Ready(ImageKey, Arc<RenderImage>, (u32, u32)),
    Failed(ImageKey),
}

/// What a drawn tile was made for: pattern, color, strength, cell (or speck).
type TileKey = (u8, u32, u8, u32);

thread_local! {
    /// The pattern in use, set with the rest of the look ([`set`]); `None` is no pattern.
    static SPEC: RefCell<Option<Spec>> = const { RefCell::new(None) };
    /// The papers laid out in the window being drawn, in window coordinates.
    static PAPERS: RefCell<Vec<Bounds<Pixels>>> = const { RefCell::new(Vec::new()) };
    /// The drawn pattern's tile and what it was made for.
    static DRAWN: RefCell<Option<(TileKey, Arc<RenderImage>)>> = const { RefCell::new(None) };
    /// The picture's tile.
    static IMAGE: RefCell<Option<ImageTile>> = const { RefCell::new(None) };
}

/// Takes the pattern from the settings. Returns whether it changed.
pub(super) fn set(s: &Settings) -> bool {
    let spec = match s.frame_pattern {
        FramePattern::None => None,
        FramePattern::Image if s.frame_pattern_image.is_none() => None,
        kind => Some(Spec {
            kind,
            image: s.frame_pattern_image.clone(),
            opacity: f32::from(s.frame_pattern_opacity.clamp(2, 60)) / 100.,
        }),
    };
    SPEC.with_borrow_mut(|current| {
        let changed = *current != spec;
        *current = spec;
        changed
    })
}

/// Whether a pattern is drawn.
fn on() -> bool {
    SPEC.with_borrow(Option::is_some)
}

/// An empty element filling a paper that tells the pattern where that paper is, so it isn't
/// drawn under it. `None` while there is no pattern.
pub(crate) fn paper_mark() -> Option<AnyElement> {
    on().then(|| {
        canvas(
            |bounds, _, _| PAPERS.with_borrow_mut(|papers| papers.push(bounds)),
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    })
}

/// The pattern as a layer of the window, over the frame's fill and under everything else; `None`
/// while there is no pattern.
pub(super) fn layer(cx: &mut App) -> Option<AnyElement> {
    let spec = SPEC.with_borrow(Clone::clone)?;
    if spec.kind == FramePattern::Image {
        load_image(&spec, cx);
    }
    Some(
        canvas(
            // Laid out before the papers: they mark themselves after this.
            |_, _, _| PAPERS.with_borrow_mut(Vec::clear),
            move |bounds, (), window, cx| paint(bounds, &spec, window, cx),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element(),
    )
}

/// Covers `bounds`, less the papers, with the pattern's tile from the window's corner.
fn paint(bounds: Bounds<Pixels>, spec: &Spec, window: &mut Window, cx: &mut App) {
    let scale = window.scale_factor();
    let Some((tile, (w, h))) = tile(spec, scale, cx) else {
        return;
    };
    let tile_w = px(w as f32 / scale);
    let tile_h = px(h as f32 / scale);
    let papers = PAPERS.with_borrow(Clone::clone);
    for region in uncovered(bounds, &papers) {
        // The tiles over this region, on the window's grid.
        let first_col = ((region.left() - bounds.left()) / tile_w).floor();
        let first_row = ((region.top() - bounds.top()) / tile_h).floor();
        let mut y = bounds.top() + tile_h * first_row;
        while y < region.bottom() {
            let mut x = bounds.left() + tile_w * first_col;
            while x < region.right() {
                let at = Bounds::new(point(x, y), size(tile_w, tile_h));
                if window
                    .paint_image(region, at, Corners::default(), Arc::clone(&tile), 0, false)
                    .is_err()
                {
                    log::debug!("frame pattern not drawn");
                    return;
                }
                x += tile_w;
            }
            y += tile_h;
        }
    }
}

/// `area` less `holes`, as boxes: in vertical strips between the holes' edges, each strip less
/// the holes that span it.
fn uncovered(area: Bounds<Pixels>, holes: &[Bounds<Pixels>]) -> Vec<Bounds<Pixels>> {
    let holes: Vec<Bounds<Pixels>> = holes
        .iter()
        .map(|h| h.intersect(&area))
        .filter(|h| h.size.width > Pixels::ZERO && h.size.height > Pixels::ZERO)
        .collect();
    let mut xs = vec![area.left(), area.right()];
    for h in &holes {
        xs.push(h.left());
        xs.push(h.right());
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup();
    let mut out = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        let mut spans: Vec<(Pixels, Pixels)> = holes
            .iter()
            .filter(|h| h.left() <= x0 && h.right() >= x1)
            .map(|h| (h.top(), h.bottom()))
            .collect();
        spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut y = area.top();
        for (top, bottom) in spans {
            if top > y {
                out.push(Bounds::new(point(x0, y), size(x1 - x0, top - y)));
            }
            if bottom > y {
                y = bottom;
            }
        }
        if area.bottom() > y {
            out.push(Bounds::new(point(x0, y), size(x1 - x0, area.bottom() - y)));
        }
    }
    out
}

/// The tile to draw and its size in device pixels; `None` while a picture loads or if it can't.
fn tile(spec: &Spec, scale: f32, cx: &mut App) -> Option<(Arc<RenderImage>, (u32, u32))> {
    if spec.kind == FramePattern::Image {
        return IMAGE.with_borrow(|image| match image {
            Some(ImageTile::Ready(_, tile, dims)) => Some((Arc::clone(tile), *dims)),
            _ => None,
        });
    }
    let ink = theme::text();
    if spec.kind == FramePattern::Grain {
        return grain(spec.opacity, scale, cx);
    }
    let cell = cell_for(spec.kind, scale);
    let strength = channel(spec.opacity);
    let key = (spec.kind as u8, pack(ink), strength, cell);
    DRAWN.with_borrow_mut(|drawn| {
        if let Some((made_for, tile)) = drawn.as_ref()
            && *made_for == key
        {
            let side = tile_side(cell);
            return Some((Arc::clone(tile), (side, side)));
        }
        let side = tile_side(cell);
        let tile = Arc::new(drawn_tile(spec.kind, ink, spec.opacity, cell, scale)?);
        if let Some((_, old)) = drawn.replace((key, Arc::clone(&tile))) {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
        Some((tile, (side, side)))
    })
}

/// A pattern's cell in device pixels.
fn cell_for(kind: FramePattern, scale: f32) -> u32 {
    let logical = match kind {
        FramePattern::Dots => 14.,
        FramePattern::Diagonal => 10.,
        FramePattern::Crosshatch => 12.,
        FramePattern::Grid
        | FramePattern::Checker
        | FramePattern::None
        | FramePattern::Grain
        | FramePattern::Image => 16.,
    };
    ((logical * scale).round() as u32).max(4)
}

/// The tile's side: whole cells, about [`TILE`].
fn tile_side(cell: u32) -> u32 {
    cell * TILE.div_ceil(cell).max(1)
}

/// A tile of the pattern (BGRA, unpremultiplied, as GPUI draws images): `ink` where the pattern
/// is, at `opacity`, clear elsewhere.
fn drawn_tile(
    kind: FramePattern,
    ink: Rgba,
    opacity: f32,
    cell: u32,
    scale: f32,
) -> Option<RenderImage> {
    let side = tile_side(cell);
    let line = scale.round().max(1.);
    let bgr = [channel(ink.b), channel(ink.g), channel(ink.r)];
    let mut bytes = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let cover = coverage(kind, x % cell, y % cell, (x / cell, y / cell), cell, line);
            bytes.extend_from_slice(&bgr);
            bytes.push(channel(cover * opacity * ink.a));
        }
    }
    let buffer = image::RgbaImage::from_raw(side, side, bytes)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// How much of the pixel at (`x`, `y`) in its cell the pattern covers (0..1); `at` is the cell.
fn coverage(kind: FramePattern, x: u32, y: u32, at: (u32, u32), cell: u32, line: f32) -> f32 {
    let (fx, fy, c) = (x as f32 + 0.5, y as f32 + 0.5, cell as f32);
    match kind {
        FramePattern::Dots => {
            let r = 1.3 * line;
            let d = ((fx - c / 2.).powi(2) + (fy - c / 2.).powi(2)).sqrt();
            (r + 0.5 - d).clamp(0., 1.)
        }
        FramePattern::Grid => f32::from(x < line as u32 || y < line as u32),
        FramePattern::Diagonal => {
            let d = (x + y) % cell;
            f32::from((d as f32) < line * 1.4)
        }
        FramePattern::Crosshatch => {
            let a = (x + y) % cell;
            let b = (x + cell - y % cell) % cell;
            f32::from((a as f32) < line || (b as f32) < line)
        }
        FramePattern::Checker => {
            if (at.0 + at.1).is_multiple_of(2) {
                0.6
            } else {
                0.
            }
        }
        FramePattern::None | FramePattern::Grain | FramePattern::Image => 0.,
    }
}

/// The grain's tile, made once per strength and speck size (it is the same in both themes: half
/// its specks lighten, half darken).
fn grain(opacity: f32, scale: f32, cx: &mut App) -> Option<(Arc<RenderImage>, (u32, u32))> {
    let speck = speck_for(scale);
    let key = (FramePattern::Grain as u8, 0, channel(opacity), speck);
    DRAWN.with_borrow_mut(|drawn| {
        if let Some((made_for, tile)) = drawn.as_ref()
            && *made_for == key
        {
            return Some((Arc::clone(tile), (GRAIN_TILE, GRAIN_TILE)));
        }
        let tile = Arc::new(grain_tile(opacity, speck)?);
        if let Some((_, old)) = drawn.replace((key, Arc::clone(&tile))) {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
        Some((tile, (GRAIN_TILE, GRAIN_TILE)))
    })
}

/// A grain speck's side in device pixels: one logical pixel, so it looks the same at any scale.
fn speck_for(scale: f32) -> u32 {
    (scale.round() as u32).clamp(1, 4)
}

/// A tile of grain (BGRA, unpremultiplied): each speck white or black at a random share of
/// `opacity`, so the frame's color is kept on average and the grain reads on light and dark.
fn grain_tile(opacity: f32, speck: u32) -> Option<RenderImage> {
    let mut bytes = Vec::with_capacity((GRAIN_TILE * GRAIN_TILE * 4) as usize);
    let specks = GRAIN_TILE / speck;
    for y in 0..GRAIN_TILE {
        for x in 0..GRAIN_TILE {
            // Wrapped to the tile, so it repeats without a seam.
            let h = noise((x / speck) % specks, (y / speck) % specks);
            let level = if h & 0x100 == 0 { 255 } else { 0 };
            // Darker specks show more than lighter ones on a light frame: a little less of them.
            let weight = if level == 0 { 0.8 } else { 1. };
            let amount = (h & 0xff) as f32 / 255.;
            bytes.extend_from_slice(&[level, level, level]);
            bytes.push(channel(amount * opacity * weight));
        }
    }
    let buffer = image::RgbaImage::from_raw(GRAIN_TILE, GRAIN_TILE, bytes)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// A hash of the speck's place (lowbias32): white noise without a pattern the eye could find,
/// the same every time the tile is made.
const fn noise(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    h
}

/// Starts making the picture's tile if it isn't made (or making) for this picture and strength.
fn load_image(spec: &Spec, cx: &mut App) {
    let Some(path) = spec.image.clone() else {
        return;
    };
    let key = ImageKey {
        modified: std::fs::metadata(&path).and_then(|m| m.modified()).ok(),
        path,
        opacity: channel(spec.opacity),
    };
    let current = IMAGE.with_borrow(|image| match image {
        Some(ImageTile::Loading(k) | ImageTile::Ready(k, ..) | ImageTile::Failed(k)) => *k == key,
        None => false,
    });
    if current {
        return;
    }
    let old = IMAGE.with_borrow_mut(|image| image.replace(ImageTile::Loading(key.clone())));
    if let Some(ImageTile::Ready(_, old, _)) = old {
        cx.defer(move |cx| cx.drop_image(old, None));
    }
    let made = cx.background_spawn({
        let key = key.clone();
        async move { image_tile(&key.path, key.opacity) }
    });
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| {
            // Only if the picture wasn't changed again meanwhile.
            let wanted = IMAGE
                .with_borrow(|image| matches!(image, Some(ImageTile::Loading(k)) if *k == key));
            if !wanted {
                return;
            }
            let next = if let Some((tile, dims)) = made {
                ImageTile::Ready(key, Arc::new(tile), dims)
            } else {
                log::warn!("frame pattern picture could not be read");
                ImageTile::Failed(key)
            };
            IMAGE.with_borrow_mut(|image| *image = Some(next));
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The picture at `path` as a tile: scaled down to [`IMAGE_MAX`], its opacity times `opacity`,
/// repeated to about [`TILE`] a side so a small picture takes few sprites.
fn image_tile(path: &Path, opacity: u8) -> Option<(RenderImage, (u32, u32))> {
    let picture = image::open(path).ok()?;
    let picture = if picture.width() > IMAGE_MAX || picture.height() > IMAGE_MAX {
        picture.thumbnail(IMAGE_MAX, IMAGE_MAX)
    } else {
        picture
    };
    let picture = picture.to_rgba8();
    let (w, h) = picture.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let (across, down) = (TILE.div_ceil(w).max(1), TILE.div_ceil(h).max(1));
    let (tw, th) = (w * across, h * down);
    let mut bytes = Vec::with_capacity((tw * th * 4) as usize);
    for y in 0..th {
        for x in 0..tw {
            let [r, g, b, a] = picture.get_pixel(x % w, y % h).0;
            let a = (u16::from(a) * u16::from(opacity) / 255) as u8;
            bytes.extend_from_slice(&[b, g, r, a]);
        }
    }
    let buffer = image::RgbaImage::from_raw(tw, th, bytes)?;
    Some((RenderImage::new(vec![image::Frame::new(buffer)]), (tw, th)))
}

/// `color` as four bytes, for telling tiles apart.
fn pack(color: Rgba) -> u32 {
    u32::from_be_bytes([
        channel(color.r),
        channel(color.g),
        channel(color.b),
        channel(color.a),
    ])
}

fn channel(v: f32) -> u8 {
    (v.clamp(0., 1.) * 255.).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn area(boxes: &[Bounds<Pixels>]) -> f32 {
        boxes
            .iter()
            .map(|b| f32::from(b.size.width) * f32::from(b.size.height))
            .sum()
    }

    /// The window less one paper, then two (a split), adds up to what is left, and no box
    /// overlaps a paper.
    #[test]
    fn the_pattern_leaves_the_papers_out() {
        let window = rect(0., 0., 1000., 600.);
        let paper = rect(250., 40., 740., 550.);
        let left = uncovered(window, &[paper]);
        assert!((area(&left) - (1000. * 600. - 740. * 550.)).abs() < 0.5);
        let split = [rect(250., 40., 360., 550.), rect(620., 40., 370., 550.)];
        let left = uncovered(window, &split);
        assert!((area(&left) - (1000. * 600. - 730. * 550.)).abs() < 0.5);
        for b in &left {
            for p in &split {
                let both = b.intersect(p);
                assert!(
                    f32::from(both.size.width) <= 0. || f32::from(both.size.height) <= 0.,
                    "{b:?} over {p:?}"
                );
            }
        }
        assert!((area(&uncovered(window, &[])) - 600_000.).abs() < 0.5);
    }

    /// A tile is whole cells, so its edges meet without a seam.
    #[test]
    fn tiles_are_whole_cells() {
        for scale in [1., 1.25, 1.5, 2.] {
            for kind in [
                FramePattern::Dots,
                FramePattern::Grid,
                FramePattern::Diagonal,
                FramePattern::Crosshatch,
                FramePattern::Checker,
            ] {
                let cell = cell_for(kind, scale);
                assert_eq!(tile_side(cell) % cell, 0);
                assert!(tile_side(cell) >= TILE);
            }
        }
    }

    /// The grain lightens and darkens about as many specks, at most at the chosen strength.
    #[test]
    fn the_grain_is_light_and_dark_specks() {
        let tile = grain_tile(0.2, 1).expect("a tile");
        let bytes = tile.as_bytes(0).expect("one frame");
        let (mut light, mut dark) = (0_usize, 0_usize);
        for texel in bytes.as_chunks::<4>().0 {
            assert!(texel[3] <= channel(0.2));
            if texel[0] == 255 {
                light += 1;
            } else {
                dark += 1;
            }
        }
        let share = light as f64 / (light + dark) as f64;
        assert!((0.45..0.55).contains(&share), "light share {share}");
    }

    /// The pattern is in the ink's color at the chosen strength, and clear elsewhere.
    #[test]
    fn a_drawn_tile_is_ink_at_the_strength() {
        let ink = Rgba {
            r: 0.1,
            g: 0.2,
            b: 0.3,
            a: 1.,
        };
        let tile = drawn_tile(FramePattern::Grid, ink, 0.2, 16, 1.).expect("a tile");
        let bytes = tile.as_bytes(0).expect("one frame");
        let first = &bytes[..4];
        assert_eq!(
            first,
            [channel(0.3), channel(0.2), channel(0.1), channel(0.2)]
        );
        let alphas: std::collections::BTreeSet<u8> =
            bytes.as_chunks::<4>().0.iter().map(|t| t[3]).collect();
        assert_eq!(alphas, [0, channel(0.2)].into());
    }
}
