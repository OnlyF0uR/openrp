//! Immediate-mode drawing API on top of [`Instance`]s.

use crate::gpu::Instance;
use crate::image::{ImageAtlas, ImageKey, Lookup};
use crate::look::Weather;
use crate::text::{Align, Fonts, GlyphAtlas, Style, TextLayout};
use crate::theme::Palette;

/// Straight-alpha sRGB colour.
pub type Color = [f32; 4];

/// Opaque colour from `0xRRGGBB`.
#[must_use]
pub const fn hex(rgb: u32) -> Color {
    hexa(rgb, 1.0)
}

/// Colour from `0xRRGGBB` with alpha.
#[must_use]
pub const fn hexa(rgb: u32, alpha: f32) -> Color {
    [((rgb >> 16) & 0xff) as f32 / 255.0, ((rgb >> 8) & 0xff) as f32 / 255.0, (rgb & 0xff) as f32 / 255.0, alpha]
}

/// `color` with its alpha multiplied by `factor`.
#[must_use]
pub fn fade(color: Color, factor: f32) -> Color {
    [color[0], color[1], color[2], color[3] * factor]
}

/// Linear interpolation between two colours.
#[must_use]
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Axis-aligned rectangle in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Creates a rectangle.
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge.
    #[must_use]
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    /// Bottom edge.
    #[must_use]
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// Whether the point lies inside.
    #[must_use]
    pub fn contains(self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Overlapping area of two rectangles (empty if disjoint).
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self::new(
            x,
            y,
            (self.right().min(other.right()) - x).max(0.0),
            (self.bottom().min(other.bottom()) - y).max(0.0),
        )
    }
}

/// Primitive kinds understood by the shader.
const KIND_SHAPE: f32 = 0.0;
const KIND_GLYPH: f32 = 1.0;
const KIND_IMAGE: f32 = 2.0;
const KIND_GRADIENT: f32 = 3.0;
const KIND_WEATHER: f32 = 4.0;

/// Sets the clock of the weather among `instances` that moves; returns
/// whether there is any. A frame in which only the weather moved is the
/// last one's instances with this one number changed: nothing is laid out
/// again.
pub fn set_weather_clock(instances: &mut [Instance], clock: f32) -> bool {
    let mut any = false;
    for instance in instances.iter_mut().filter(|i| i.params[3] == KIND_WEATHER && i.uv[0] > 0.0) {
        instance.params[2] = clock;
        any = true;
    }
    any
}

/// Records draw calls for one frame.
pub struct Painter<'a> {
    /// Fonts used for layout.
    pub fonts: &'a Fonts,
    atlas: &'a mut GlyphAtlas,
    images: &'a mut ImageAtlas,
    out: &'a mut Vec<Instance>,
    /// Physical pixels per logical pixel.
    pub scale: f32,
    clip: Rect,
    /// Colours of the active scheme.
    pub theme: Palette,
    /// Seconds the weather has been moving for ([`Painter::weather`]).
    pub clock: f32,
    /// Set when the glyph atlas ran out of space mid-frame.
    pub atlas_full: bool,
}

impl<'a> Painter<'a> {
    /// Starts a frame covering `viewport`.
    pub fn new(
        fonts: &'a Fonts,
        (atlas, images): (&'a mut GlyphAtlas, &'a mut ImageAtlas),
        out: &'a mut Vec<Instance>,
        scale: f32,
        viewport: Rect,
        theme: &Palette,
    ) -> Self {
        out.clear();
        atlas.next_frame();
        images.next_frame();
        Self { fonts, atlas, images, out, scale, clip: viewport, theme: *theme, clock: 0.0, atlas_full: false }
    }

    /// Draws the image file at `path` scaled to cover `rect` (cropping the
    /// overflow) with rounded corners. Until its thumbnail is decoded, or if
    /// it cannot be, nothing is drawn and the result says why.
    pub fn image(&mut self, path: &str, rect: Rect, radius: f32) -> Lookup {
        // Don't decode what is scrolled out of view.
        let seen = self.clip.intersect(rect);
        if seen.w <= 0.0 || seen.h <= 0.0 {
            return Lookup::Loading;
        }
        let s = self.scale;
        let (left, top) = ((rect.x * s).round(), (rect.y * s).round());
        // The size alone decides the key: scrolling must not re-decode.
        let (width, height) = ((rect.w * s).round(), (rect.h * s).round());
        let (w, h) = crate::image::thumb_size(width, height);
        if crate::scenery::is_painted(path) {
            return self.painted(path, Rect::new(left / s, top / s, width / s, height / s), radius, (w, h));
        }
        let key = ImageKey { path: path.to_owned(), w, h };
        let lookup = self.images.lookup(&key);
        if let Lookup::Ready(uv) = lookup {
            // Exactly the thumbnail's pixels, so texels map one to one. A
            // picture larger than a thumbnail gets is stretched: half a
            // texel in, so filtering never reaches its neighbours.
            let stretched = (w as f32) < width || (h as f32) < height;
            let uv = if stretched { [uv[0] + 0.5, uv[1] + 0.5, uv[2] - 1.0, uv[3] - 1.0] } else { uv };
            self.push(
                Rect::new(left / s, top / s, width / s, height / s),
                [1.0; 4],
                [1.0; 4],
                [radius, 0.0, 0.0, KIND_IMAGE],
                uv,
            );
        }
        lookup
    }

    /// Draws a picture the app paints, wanted at `(w, h)` pixels, over
    /// `rect`. Painting is slow, and a tile that follows the window's width
    /// asks for a new size each frame it is dragged: sizes come in steps,
    /// and the middle of the next one up is drawn a little smaller.
    fn painted(&mut self, path: &str, rect: Rect, radius: f32, (w, h): (u32, u32)) -> Lookup {
        let (tw, th) = (crate::image::step_up(w), crate::image::step_up(h));
        let key = ImageKey { path: path.to_owned(), w: tw, h: th };
        let lookup = self.images.lookup(&key);
        if let Lookup::Ready(uv) = lookup {
            // The largest part of it with the proportions asked for.
            let (tw, th) = (tw as f32, th as f32);
            let part = (tw / w.max(1) as f32).min(th / h.max(1) as f32);
            let (cw, ch) = (w as f32 * part, h as f32 * part);
            let uv = [uv[0] + (tw - cw) * 0.5 + 0.5, uv[1] + (th - ch) * 0.5 + 0.5, cw - 1.0, ch - 1.0];
            self.push(rect, [1.0; 4], [1.0; 4], [radius, 0.0, 0.0, KIND_IMAGE], uv);
        }
        lookup
    }

    /// Draws the image at `path` over `rect` from a thumbnail of exactly
    /// `(w, h)` pixels, whatever size `rect` is: a large picture behind a
    /// page keeps one thumbnail while the window is resized. `rect` should
    /// have the thumbnail's proportions.
    pub fn stretched(&mut self, path: &str, rect: Rect, radius: f32, alpha: f32, (w, h): (u32, u32)) {
        let key = ImageKey { path: path.to_owned(), w, h };
        if let Lookup::Ready(uv) = self.images.lookup(&key) {
            // Inset half a texel, so filtering never reaches the atlas's
            // neighbouring images.
            let uv = [uv[0] + 0.5, uv[1] + 0.5, uv[2] - 1.0, uv[3] - 1.0];
            self.push(rect, [1.0, 1.0, 1.0, alpha], [1.0; 4], [radius, 0.0, 0.0, KIND_IMAGE], uv);
        }
    }

    /// Draws `weather` over the page `rect` in `color`, thinned to `within`
    /// over the column of text from `column.0`, `column.1` wide. It moves
    /// with [`Painter::clock`] when `living`, else it holds still.
    pub fn weather(
        &mut self,
        rect: Rect,
        radius: f32,
        (weather, living): (Weather, bool),
        color: Color,
        (column, within): ((f32, f32), f32),
    ) {
        let middle = column.0 + column.1 * 0.5 - (rect.x + rect.w * 0.5);
        // Held still some way in, once everything has spread out.
        let clock = if living { self.clock } else { 40.0 };
        self.push(
            rect,
            color,
            [middle, column.1 * 0.5, within, 0.0],
            [radius, weather.code(), clock, KIND_WEATHER],
            [f32::from(u8::from(living)), 0.0, 0.0, 0.0],
        );
    }

    /// Restricts subsequent drawing to `rect` (intersected with the current
    /// clip) and returns the previous clip for [`Painter::set_clip`].
    pub fn push_clip(&mut self, rect: Rect) -> Rect {
        let clip = self.clip.intersect(rect);
        std::mem::replace(&mut self.clip, clip)
    }

    /// The current clip rectangle.
    #[must_use]
    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Restores a clip returned by [`Painter::push_clip`].
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = clip;
    }

    fn push(&mut self, rect: Rect, color: Color, color2: Color, params: [f32; 4], uv: [f32; 4]) {
        let c = self.clip;
        // Cheap CPU cull; the shader clips exactly. Pad for blur falloff.
        let pad = params[2] + 1.0;
        if rect.right() + pad < c.x
            || rect.x - pad > c.right()
            || rect.bottom() + pad < c.y
            || rect.y - pad > c.bottom()
        {
            return;
        }
        self.out.push(Instance {
            rect: [rect.x, rect.y, rect.w, rect.h],
            clip: [c.x, c.y, c.right(), c.bottom()],
            color,
            color2,
            uv,
            params,
        });
    }

    /// Filled rounded rectangle.
    pub fn rect(&mut self, rect: Rect, color: Color, radius: f32) {
        self.push(rect, color, color, [radius, 0.0, 0.0, KIND_SHAPE], [0.0; 4]);
    }

    /// Rounded rectangle with an inner border.
    pub fn bordered(&mut self, rect: Rect, fill: Color, radius: f32, border: f32, border_color: Color) {
        self.push(rect, fill, border_color, [radius, border, 0.0, KIND_SHAPE], [0.0; 4]);
    }

    /// Rounded rectangle shading from `top` to `bottom`, e.g. content
    /// fading out at a scroll edge.
    pub fn gradient(&mut self, rect: Rect, top: Color, bottom: Color, radius: f32) {
        self.push(rect, top, bottom, [radius, 0.0, 0.0, KIND_GRADIENT], [0.0; 4]);
    }

    /// Soft shadow or glow: `rect` blurred by `blur` logical pixels.
    pub fn shadow(&mut self, rect: Rect, color: Color, radius: f32, blur: f32) {
        self.push(rect, color, color, [radius, 0.0, blur.max(0.01), KIND_SHAPE], [0.0; 4]);
    }

    /// Lays out text with this frame's scale.
    #[must_use]
    pub fn layout(&self, text: &str, style: Style, max_width: Option<f32>) -> TextLayout {
        TextLayout::new(self.fonts, text, style, max_width, self.scale)
    }

    /// Draws a laid-out block with its top-left at `(x, y)`.
    pub fn text(&mut self, layout: &TextLayout, x: f32, y: f32, color: Color) {
        self.glyphs(layout, (x, y), (Align::Left, 0.0), &[color]);
    }

    /// Draws a laid-out block, each line centred inside `width`.
    pub fn text_centered(&mut self, layout: &TextLayout, x: f32, y: f32, width: f32, color: Color) {
        self.glyphs(layout, (x, y), (Align::Center, width), &[color]);
    }

    /// Draws a rich layout: run decorations first (code backgrounds,
    /// underlines, strike-throughs), then glyphs. A run's `ink` indexes
    /// `inks`; out-of-range slots use `inks[0]`. `code_bg` fills
    /// [`BACKGROUND`](crate::text::BACKGROUND) runs.
    pub fn rich(&mut self, layout: &TextLayout, x: f32, y: f32, inks: &[Color], code_bg: Color) {
        use crate::text::{BACKGROUND, STRIKE, UNDERLINE};
        for d in layout.decorations() {
            let ink = inks.get(usize::from(d.run.ink)).or(inks.first()).copied().unwrap_or([1.0; 4]);
            if d.run.decoration & BACKGROUND != 0 {
                let pad = (d.h * 0.12).round();
                self.rect(Rect::new(x + d.x - 3.0, y + d.y + pad, d.w + 6.0, d.h - 2.0 * pad), code_bg, 4.0);
            }
            if d.run.decoration & UNDERLINE != 0 {
                self.rect(Rect::new(x + d.x, y + d.y + d.baseline + 2.0, d.w, 1.0), fade(ink, 0.5), 0.0);
            }
            if d.run.decoration & STRIKE != 0 {
                self.rect(Rect::new(x + d.x, y + d.y + d.baseline * 0.68, d.w, 1.0), ink, 0.0);
            }
        }
        self.glyphs(layout, (x, y), (Align::Left, 0.0), inks);
    }

    fn glyphs(&mut self, layout: &TextLayout, origin: (f32, f32), align: (Align, f32), inks: &[Color]) {
        let clip = self.clip;
        let out = &mut *self.out;
        let fallback = inks.first().copied().unwrap_or([1.0; 4]);
        let ok =
            layout.place(self.fonts, self.atlas, origin, align, [clip.x, clip.y, clip.right(), clip.bottom()], |g| {
                let ink = inks.get(usize::from(g.ink)).copied().unwrap_or(fallback);
                // Emoji layers keep their own colours but follow the text's fade.
                let color = g.color.map_or(ink, |c| [c[0], c[1], c[2], c[3] * ink[3]]);
                out.push(Instance {
                    rect: g.rect,
                    clip: [clip.x, clip.y, clip.right(), clip.bottom()],
                    color,
                    color2: color,
                    uv: g.uv,
                    params: [0.0, 0.0, 0.0, KIND_GLYPH],
                });
            });
        self.atlas_full |= !ok;
    }

    /// Draws the app's mark ([`crate::logo`]), `size` logical pixels square,
    /// centred on `center`, in `color`: rasterised from its outline at
    /// exactly this size and kept in the glyph atlas, like a letter.
    pub fn logo(&mut self, center: (f32, f32), size: f32, color: Color) {
        let s = self.scale;
        let px = (size * s).round().max(1.0);
        let Some(entry) = self.atlas.mark(px, || crate::logo::rasterize(px)) else {
            self.atlas_full = true;
            return;
        };
        if entry.w == 0 {
            return;
        }
        let (w, h) = (f32::from(entry.w), f32::from(entry.h));
        // The bitmap sits where its ink is within the square, measured from the square's bottom-left.
        let left = (center.0 * s - px * 0.5).round() + f32::from(entry.xmin);
        let top = (center.1 * s - px * 0.5).round() + px - f32::from(entry.ymin) - h;
        let clip = self.clip;
        self.out.push(Instance {
            rect: [left / s, top / s, w / s, h / s],
            clip: [clip.x, clip.y, clip.right(), clip.bottom()],
            color,
            color2: color,
            uv: [f32::from(entry.x), f32::from(entry.y), w, h],
            params: [0.0, 0.0, 0.0, KIND_GLYPH],
        });
    }

    /// Lays out and draws a single line; returns its width.
    pub fn label(&mut self, text: &str, style: Style, x: f32, y: f32, color: Color) -> f32 {
        let layout = self.layout(text, style, None);
        self.text(&layout, x, y, color);
        layout.width()
    }

    /// Draws a single line centred in `rect`.
    pub fn label_centered(&mut self, text: &str, style: Style, rect: Rect, color: Color) {
        let layout = self.layout(text, style, None);
        let x = rect.x + (rect.w - layout.width()) * 0.5;
        let y = rect.y + (rect.h - layout.height()) * 0.5;
        self.text(&layout, x, y, color);
    }

    /// Draws a mark of a glyph or two (an initial, ✓, ×, ★) with its ink
    /// centred in `rect`. [`Painter::label_centered`] centres the line box,
    /// which puts a glyph's side bearings and a symbol's place on the line
    /// into the sum, so a lone letter in a circle sits visibly off.
    pub fn mark_centered(&mut self, text: &str, style: Style, rect: Rect, color: Color) {
        let layout = self.layout(text, style, None);
        let everywhere = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
        let mut ink: Option<[f32; 4]> = None;
        let placed = layout.place(self.fonts, self.atlas, (0.0, 0.0), (Align::Left, 0.0), everywhere, |g| {
            let [x, y, w, h] = g.rect;
            ink =
                Some(ink.map_or([x, y, x + w, y + h], |[x0, y0, x1, y1]| {
                    [x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)]
                }));
        });
        match ink.filter(|_| placed) {
            Some(ink) => {
                let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                let (x, y) = ink_origin(ink, (cx, cy), self.scale);
                self.text(&layout, x, y, color);
            }
            // No ink (a space) or a full atlas: the line box will do.
            None => self.label_centered(text, style, rect, color),
        }
    }
}

/// Where to draw a layout whose ink spans `[x0, y0, x1, y1]` (relative to
/// its origin) so the ink's centre lands on `centre`, on the pixel grid the
/// layout snaps its origin to at `scale`.
fn ink_origin([x0, y0, x1, y1]: [f32; 4], (cx, cy): (f32, f32), scale: f32) -> (f32, f32) {
    let snap = |v: f32| (v * scale).round() / scale;
    (snap(cx - f32::midpoint(x0, x1)), snap(cy - f32::midpoint(y0, y1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_centred_on_its_ink() {
        // Ink 3..13 wide and 4..20 tall, centred on (50, 30) at scale 1:
        // its middle (8, 12) lands there.
        assert_eq!(ink_origin([3.0, 4.0, 13.0, 20.0], (50.0, 30.0), 1.0), (42.0, 18.0));
        // At 1.5 the origin lands on a physical pixel, within half of one.
        let (x, y) = ink_origin([0.0, 0.0, 10.0, 10.0], (20.3, 20.3), 1.5);
        assert!(((x * 1.5).fract()).abs() < 1e-4 && ((y * 1.5).fract()).abs() < 1e-4);
        assert!((x + 5.0 - 20.3).abs() <= 0.5 / 1.5 && (y + 5.0 - 20.3).abs() <= 0.5 / 1.5);
    }
}
