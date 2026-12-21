//! Pictures painted by the app itself: a landscape for every world without
//! a picture of its own, and the portraits of the starter characters.
//!
//! A landscape is asked for like any image, by a path ([`path`]) that names
//! what to paint instead of a file; the image workers paint it at the size
//! it is drawn at ([`crate::image::thumbnail`]). The same world always gets
//! the same picture: its words choose the kind of place ([`Place::of`]) and
//! its name the light, the weather-worn ridges and where the sun stands.
//!
//! Everything is measured in picture heights from the middle of the
//! horizon's axis, so a wide banner, a card and a small square face are
//! crops of one painting.

use crate::theme::parse_hex;

/// Starts the path of a painted picture; no file's absolute path does.
const PREFIX: &str = "scenery:";
/// Pictures are painted at least this tall and scaled down, so ridges and
/// stars stay smooth in a small face.
const FINEST: u32 = 260;

/// An RGB colour, 0 to 1 each.
type Rgb = [f32; 3];

/// The kinds of place a landscape shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Peaks,
    Forest,
    City,
    Sea,
    Dunes,
    Space,
}

/// Words that say what a world looks like. The first kind with the most
/// words found wins, so "a harbour city by the sea" is a sea.
const WORDS: [(Place, &str, &[&str]); 6] = [
    (
        Place::Space,
        "space",
        &[
            "galax",
            "starship",
            "spaceship",
            "planet",
            "orbit",
            "space station",
            "nebula",
            "interstellar",
            "alien",
            "outer space",
        ],
    ),
    (
        Place::Sea,
        "sea",
        &[
            "sea", "ocean", "island", "harbour", "harbor", "ship", "pirate", "coast", "tide", "port", "sail", "beach",
            "canal",
        ],
    ),
    (
        Place::City,
        "city",
        &[
            "city",
            "neon",
            "street",
            "cyberpunk",
            "metropolis",
            "skyscraper",
            "tokyo",
            "london",
            "new york",
            "school",
            "academy",
            "market",
            "tower",
            "district",
            "modern",
            "office",
            "town",
        ],
    ),
    (
        Place::Dunes,
        "dunes",
        &["desert", "dune", "sand", "wasteland", "steppe", "oasis", "arid", "savanna", "badland", "caravan"],
    ),
    (
        Place::Forest,
        "forest",
        &[
            "forest", "wood", "grove", "jungle", "fae", "elf", "elves", "witch", "druid", "swamp", "village", "meadow",
            "garden",
        ],
    ),
    (
        Place::Peaks,
        "peaks",
        &[
            "mountain", "peak", "kingdom", "dragon", "castle", "north", "empire", "realm", "valley", "winter", "snow",
            "medieval",
        ],
    ),
];

impl Place {
    /// The place `text` (a world's name, tags and description) describes;
    /// `seed` picks one when it does not say.
    fn of(text: &str, seed: u32) -> Self {
        let text = text.to_lowercase();
        let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let found = |list: &[&str]| {
            list.iter()
                .filter(|key| {
                    if key.contains(' ') { text.contains(**key) } else { words.iter().any(|w| w.starts_with(**key)) }
                })
                .count()
        };
        let mut best = (0, None);
        for (place, _, list) in WORDS {
            let count = found(list);
            if count > best.0 {
                best = (count, Some(place));
            }
        }
        best.1.unwrap_or([Self::Peaks, Self::Forest, Self::Sea, Self::Dunes][(seed >> 7) as usize % 4])
    }

    fn key(self) -> &'static str {
        WORDS.iter().find(|(place, ..)| *place == self).map_or("peaks", |(_, key, _)| key)
    }
}

/// The path that has the image atlas paint the world called `name`, whose
/// `about` (tags and description) says what it looks like.
#[must_use]
pub fn path(name: &str, about: &str) -> String {
    // The start of a long description sets the place; the rest is detail.
    let about: String = about.chars().take(1_200).collect();
    let place = Place::of(&format!("{name} {about}"), seed_of(name));
    format!("{PREFIX}{}:{name}", place.key())
}

/// The path of a landscape lit in `color` (`#rrggbb`; anything else is
/// ignored), for whoever is called `name`: what lies behind a chat.
#[must_use]
pub fn tinted(name: &str, about: &str, color: [f32; 3]) -> String {
    let path = path(name, about);
    let (place, name) = path[PREFIX.len()..].split_once(':').unwrap_or(("peaks", ""));
    format!("{PREFIX}{place}{}:{name}", crate::theme::to_hex(color))
}

/// The path of a portrait of someone called `name` in silhouette, lit in
/// their `color` (`#rrggbb`), before the kind of place `about` speaks of.
/// `head` says how they wear their hair ([`Head::from_key`]).
#[must_use]
pub fn person(name: &str, about: &str, color: &str, head: &str) -> String {
    let place = Place::of(about, seed_of(name)).key();
    format!("{PREFIX}{place}{color}/{head}:{name}")
}

/// Whether `path` names a painted picture rather than a file.
#[must_use]
pub fn is_painted(path: &str) -> bool {
    path.starts_with(PREFIX)
}

/// Paints the picture `path` names, `w` by `h` pixels, as straight-alpha
/// RGBA; `None` when it is a file's path. Slow: run it on a worker thread.
#[must_use]
pub fn paint(path: &str, w: u32, h: u32) -> Option<Vec<u8>> {
    let (key, name) = path.strip_prefix(PREFIX)?.split_once(':')?;
    // Someone standing before it may come last, and a colour to light it
    // in follow the place.
    let (key, head) = key.split_once('/').map_or((key, None), |(key, head)| (key, Some(head)));
    let (key, light) = key.split_once('#').unwrap_or((key, ""));
    let place = WORDS.iter().find(|(_, k, _)| *k == key).map(|(place, ..)| *place)?;
    if let Some(head) = head {
        return Some(figure(name, place, light, Head::from_key(head), (w, h)));
    }
    let finer = FINEST.div_ceil(h.max(1)).clamp(1, 6);
    let mut scene = Scene::new(place, seed_of(name));
    if let Some(light) = parse_hex(light).filter(|_| !light.is_empty()) {
        scene.tint(light);
    }
    let (pw, ph) = (w * finer, h * finer);
    let pixels = to_bytes(&scene.render(pw, ph));
    Some(if finer == 1 { pixels } else { crate::image::cover(&pixels, pw, ph, w, h) })
}

/// How a painted figure wears their hair (or what they wear over it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Head {
    /// Cropped.
    Short,
    /// Loose, past the shoulders.
    Long,
    /// Tied up in a knot.
    Knot,
    /// Under a hood.
    Hood,
    /// Under a brimmed hat.
    Hat,
}

impl Head {
    /// Reads the name a starter gives it; anything else is [`Head::Short`].
    #[must_use]
    fn from_key(key: &str) -> Self {
        match key {
            "long" => Self::Long,
            "knot" => Self::Knot,
            "hood" => Self::Hood,
            "hat" => Self::Hat,
            _ => Self::Short,
        }
    }
}

/// Paints someone called `name` in silhouette, lit from behind in their
/// `color` (`rrggbb`), before `place`: RGBA, `w` by `h`.
/// Slow: run it on a worker thread.
#[must_use]
#[allow(clippy::many_single_char_names, reason = "coordinates and sizes, named as everywhere in the drawing code")]
fn figure(name: &str, place: Place, color: &str, head: Head, (w, h): (u32, u32)) -> Vec<u8> {
    let seed = seed_of(name);
    let ink = parse_hex(color).unwrap_or([0.7, 0.62, 0.9]);
    let mut scene = Scene::new(place, seed);
    // The sun is the one painted behind them, and its light on water with it.
    let side = if seed & 1 == 0 { 1.0 } else { -1.0 };
    scene.sun = (side * 0.045, -9.0, 0.04);
    // Their colour is the light they stand in.
    scene.tint(ink);
    let mut pixels = scene.render(w, h);
    let deep = mix3(scene.sky.dark, scale3(ink, 0.10), 0.55);
    let light = mix3(scene.sky.glow, ink, 0.3);
    let px = 1.0 / h as f32;
    for y in 0..h {
        for x in 0..w {
            let at = ((x as f32 + 0.5) - w as f32 * 0.5) * px;
            let p = (at, (y as f32 + 0.5) * px);
            let pixel = &mut pixels[(y * w + x) as usize];
            // The sun stands behind their head.
            let away = (p.0 - side * 0.045).hypot(p.1 - 0.40);
            let disc = smooth(0.25 + px, 0.25 - px, away) * (0.72 - 0.5 * smooth(0.2, 0.66, p.1));
            let glow = (-(away - 0.25).max(0.0) * 6.0).exp() * 0.3;
            *pixel = mix3(*pixel, light, disc.max(glow));
            let d = silhouette(p, head, side);
            let cover = smooth(px, -px, d);
            if cover <= 0.0 {
                continue;
            }
            // A thin edge of its light, on the side it stands.
            let e = 0.004;
            let slope = (
                silhouette((p.0 + e, p.1), head, side) - silhouette((p.0 - e, p.1), head, side),
                silhouette((p.0, p.1 + e), head, side) - silhouette((p.0, p.1 - e), head, side),
            );
            let len = slope.0.hypot(slope.1).max(1e-6);
            let facing = ((slope.0 * side * 0.85 - slope.1 * 0.53) / len).max(0.0);
            let rim = facing * smooth(-0.013, 0.0, d);
            let body = mix3(deep, scale3(ink, 0.36), smooth(0.5, 1.1, p.1) * 0.6);
            *pixel = mix3(*pixel, mix3(body, light, rim * 0.85), cover);
        }
    }
    to_bytes(&pixels)
}

/// Signed distance (in picture heights, negative inside) from `(x, y)` to a
/// figure seen from the chest up, turned a little to `side`.
fn silhouette((x, y): (f32, f32), head: Head, side: f32) -> f32 {
    // Everything below is drawn facing right.
    let x = x * side;
    let ellipse = |cx: f32, cy: f32, rx: f32, ry: f32| {
        let (dx, dy) = ((x - cx) / rx, (y - cy) / ry);
        (dx.hypot(dy) - 1.0) * rx.min(ry)
    };
    // A rounded line from one point to another, thick at the start and end.
    let limb = |a: (f32, f32), b: (f32, f32), from: f32, to: f32| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - a.0 - dx * t).hypot(y - a.1 - dy * t) - (from + (to - from) * t)
    };
    let merge = |a: f32, b: f32, k: f32| {
        let t = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
        b + (a - b) * t - k * t * (1.0 - t)
    };
    let skull = ellipse(0.0, 0.372, 0.09, 0.098);
    let jaw = limb((0.01, 0.41), (0.022, 0.462), 0.072, 0.042);
    let face = merge(skull, jaw, 0.03);
    let neck = limb((-0.012, 0.46), (-0.014, 0.6), 0.046, 0.056);
    let slope = limb((-0.014, 0.605), (-0.2, 0.715), 0.05, 0.066).min(limb((-0.014, 0.605), (0.19, 0.72), 0.05, 0.064));
    let chest = limb((0.0, 0.80), (0.0, 1.2), 0.21, 0.23);
    let arms = limb((-0.215, 0.745), (-0.265, 1.15), 0.06, 0.07).min(limb((0.205, 0.745), (0.255, 1.15), 0.06, 0.07));
    let trunk = merge(merge(slope, chest, 0.05), arms, 0.03);
    let body = merge(face.min(neck), trunk, 0.035);
    match head {
        Head::Short => {
            let locks = (x * 70.0 + y * 40.0).sin() * 0.005;
            merge(body, ellipse(-0.014, 0.345, 0.101, 0.09) + locks, 0.012)
        }
        Head::Long => {
            let wave = (y * 34.0).sin() * 0.006;
            let crown = ellipse(-0.01, 0.355, 0.105, 0.103);
            let back = limb((-0.045, 0.38), (-0.085, 0.70), 0.075 + wave, 0.05 + wave);
            let front = limb((0.055, 0.40), (0.095, 0.68), 0.045 - wave, 0.03 - wave);
            body.min(merge(merge(crown, back, 0.05), front, 0.02))
        }
        Head::Knot => {
            let cap = ellipse(-0.008, 0.352, 0.097, 0.094);
            merge(body.min(cap), ellipse(-0.062, 0.235, 0.046, 0.043), 0.018)
        }
        Head::Hood => {
            let cowl =
                merge(ellipse(-0.012, 0.385, 0.128, 0.142), limb((-0.02, 0.5), (-0.02, 0.63), 0.115, 0.15), 0.06);
            let tip = limb((-0.05, 0.29), (-0.125, 0.30), 0.05, 0.012);
            merge(merge(body, cowl, 0.04), tip, 0.05)
        }
        Head::Hat => {
            // Tipped forward over the eyes, its brim curling up at the ends.
            let tilt = y - x * 0.1 + x * x * 0.3;
            let (dx, dy) = (x / 0.19, (tilt - 0.335) / 0.02);
            let brim = (dx.hypot(dy) - 1.0) * 0.02;
            let crown = limb((-0.034, 0.288), (0.034, 0.28), 0.062, 0.058).max(tilt - 0.35);
            merge(body, brim.min(crown), 0.008)
        }
    }
}

/// The light of a picture, from the top of the sky down.
#[derive(Clone, Copy)]
struct Sky {
    top: Rgb,
    middle: Rgb,
    horizon: Rgb,
    glow: Rgb,
    /// What stands nearest, against the light.
    dark: Rgb,
}

const fn rgb(hex: u32) -> Rgb {
    [((hex >> 16) & 255) as f32 / 255.0, ((hex >> 8) & 255) as f32 / 255.0, (hex & 255) as f32 / 255.0]
}

const fn sky(top: u32, middle: u32, horizon: u32, glow: u32, dark: u32) -> Sky {
    Sky { top: rgb(top), middle: rgb(middle), horizon: rgb(horizon), glow: rgb(glow), dark: rgb(dark) }
}

const DUSK: Sky = sky(0x1B1638, 0x623C7C, 0xEF9560, 0xFFDDAA, 0x120D24);
const NIGHT: Sky = sky(0x060C1D, 0x13304E, 0x43829A, 0xE2F3FF, 0x050B17);
const ROSE: Sky = sky(0x2A2452, 0xA65C82, 0xF6C4A0, 0xFFF1DA, 0x1D1432);
const EMBER: Sky = sky(0x1A0B14, 0x702230, 0xE66E42, 0xFFD18C, 0x15080D);
const AURORA: Sky = sky(0x050B1E, 0x0F3E4C, 0x45AC8E, 0xCFFFE8, 0x04101B);
const VIOLET: Sky = sky(0x0C0922, 0x372765, 0x9074C8, 0xF3E9FF, 0x0A0719);
const STORM: Sky = sky(0x10161F, 0x33424F, 0x8EA1AC, 0xEDF3F6, 0x0B1016);
const GOLD: Sky = sky(0x33283A, 0xA5694E, 0xF4C97C, 0xFFF3CE, 0x23161B);

/// How many ridges (or rows of buildings) stand one behind the other.
const LAYERS: usize = 5;

/// Where the sea meets the sky, from the top.
const WATER: f32 = 0.59;

/// A picture to paint: what, in what light, and where things stand.
struct Scene {
    place: Place,
    seed: u32,
    sky: Sky,
    /// The sun or moon: where, and how large.
    sun: (f32, f32, f32),
    /// The colour a figure's picture is lit in, and how strongly.
    tint: Option<Rgb>,
}

impl Scene {
    fn new(place: Place, seed: u32) -> Self {
        let skies: &[Sky] = match place {
            Place::Peaks => &[DUSK, NIGHT, ROSE, AURORA, STORM, VIOLET],
            Place::Forest => &[NIGHT, AURORA, GOLD, ROSE, STORM],
            Place::City => &[DUSK, VIOLET, NIGHT, EMBER],
            Place::Sea => &[DUSK, NIGHT, ROSE, VIOLET, GOLD],
            Place::Dunes => &[GOLD, EMBER, DUSK, ROSE],
            Place::Space => &[VIOLET, NIGHT, EMBER, AURORA],
        };
        let pick = |salt: u32| hash(seed, salt);
        Self {
            place,
            seed,
            sky: skies[(seed >> 3) as usize % skies.len()],
            sun: ((pick(1) - 0.5) * 0.9, 0.24 + pick(2) * 0.2, 0.036 + pick(3) * 0.05),
            tint: None,
        }
    }

    /// Lights the picture in `ink`: for a portrait, whose colour it is.
    fn tint(&mut self, ink: Rgb) {
        for (color, share) in [
            (&mut self.sky.top, 0.16),
            (&mut self.sky.middle, 0.34),
            (&mut self.sky.horizon, 0.42),
            (&mut self.sky.glow, 0.2),
        ] {
            let luma = dot3(*color).max(0.02) / dot3(ink).max(0.05);
            *color = mix3(*color, scale3(ink, luma.min(1.4)), share);
        }
        self.tint = Some(ink);
    }

    /// The picture's pixels, row by row.
    fn render(&self, w: u32, h: u32) -> Vec<Rgb> {
        let unit = 1.0 / h as f32;
        // Every ridge's height, once per column.
        let crests: Vec<[f32; LAYERS]> = (0..w)
            .map(|x| {
                let at = ((x as f32 + 0.5) - w as f32 * 0.5) * unit;
                std::array::from_fn(|layer| self.crest(at, layer))
            })
            .collect();
        let mut out = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            for x in 0..w {
                let p = (((x as f32 + 0.5) - w as f32 * 0.5) * unit, (y as f32 + 0.5) * unit);
                let mut color = self.pixel(p, &crests[x as usize], unit);
                // Darker corners, and a grain that hides the bands of a long gradient.
                let edge = (x as f32 / w as f32 - 0.5).hypot(p.1 - 0.5);
                color = scale3(color, 1.0 - 0.26 * smooth(0.35, 0.8, edge));
                let grain = (hash(x ^ (y << 12), self.seed) - 0.5) * 0.014;
                out.push(color.map(|c| (c + grain).clamp(0.0, 1.0)));
            }
        }
        out
    }

    /// Where layer `layer` (0 the farthest) begins at `x`, from the top.
    fn crest(&self, x: f32, layer: usize) -> f32 {
        let far = layer as f32 / (LAYERS - 1) as f32;
        let salt = self.seed.wrapping_add(layer as u32 * 977);
        let hills = |freq: f32| fbm1(x * freq + 40.0 + layer as f32 * 13.7, salt);
        match self.place {
            Place::Peaks => {
                let ridge = 1.0 - (hills(2.6 - far) * 2.0 - 1.0).abs();
                0.60 + 0.10 * layer as f32 - (0.30 - 0.18 * far) * ridge * ridge - 0.03 * hills(14.0)
            }
            Place::Forest => {
                let ground = 0.60 + 0.095 * layer as f32 - (0.14 - 0.05 * far) * hills(2.2);
                ground - trees(x, 26.0 - 15.0 * far, 0.035 + 0.12 * far * far, salt)
            }
            Place::City => {
                let ground = 0.80 + 0.045 * layer as f32;
                let center = 1.0 - (x * 0.9).abs().min(1.0) * 0.45;
                ground - buildings(x, 17.0 - 8.0 * far, salt) * (0.46 - 0.2 * far) * center
            }
            Place::Sea => match layer {
                0 => 0.6 - 0.10 * (hills(1.9) - 0.40).max(0.0) * 2.6,
                1 => 0.6 - 0.13 * (fbm1(x * 1.3 + 71.0, salt) - 0.52).max(0.0) * 3.6 - 0.012 * hills(17.0),
                // The nearest shore, off to one side.
                4 => {
                    let side = if self.seed & 2 == 0 { x } else { -x };
                    1.06 - 0.30 * smooth(0.2, 1.1, side) - 0.09 * hills(4.0)
                }
                _ => 2.0,
            },
            Place::Dunes => {
                let roll = (x * (2.0 + 1.1 * (LAYERS - layer) as f32 * 0.6) + hash(salt, 5) * 6.0).sin() * 0.5 + 0.5;
                0.62 + 0.09 * layer as f32 - (0.05 + 0.05 * far) * roll - 0.05 * hills(1.4)
            }
            Place::Space => {
                if layer == LAYERS - 1 {
                    0.93 - 0.12 * hills(2.4) - 0.02 * hills(16.0)
                } else {
                    2.0
                }
            }
        }
    }

    fn pixel(&self, (x, y): (f32, f32), crests: &[f32; LAYERS], unit: f32) -> Rgb {
        // Islands end where the water begins.
        let afloat = |layer: usize| self.place == Place::Sea && layer < 2 && y > WATER;
        let nearest = (0..LAYERS).rev().find(|&layer| y >= crests[layer] - unit && !afloat(layer));
        let mut color = match (self.place, nearest) {
            // Nothing behind a ridge shows, but where its edge is soft.
            (_, Some(layer)) if y > crests[layer] + unit => [0.0; 3],
            _ => self.backdrop((x, y), unit),
        };
        for (layer, &crest) in crests.iter().enumerate() {
            let cover = smooth(crest - unit, crest + unit, y);
            if cover > 0.0 && !afloat(layer) && nearest.is_none_or(|n| layer + 1 >= n) {
                color = mix3(color, self.ground((x, y), layer, crest), cover);
            }
        }
        color
    }

    /// The sky (and the water under it).
    fn backdrop(&self, (x, y): (f32, f32), unit: f32) -> Rgb {
        if self.place == Place::Sea && y > WATER {
            // The sky, upside down, broken into ripples that lengthen towards us.
            let depth = (y - WATER) / (1.0 - WATER);
            let row = depth.powf(0.55) * 46.0;
            let ripple = noise2(x * (16.0 - 9.0 * depth), row, self.seed ^ 9) - 0.5;
            let up = WATER - depth * 0.52 + ripple * 0.05 * (0.4 + depth);
            let sky = self.air((x + ripple * 0.03, up), unit, false);
            let mut color = mix3(scale3(sky, 0.72), self.sky.dark, 0.2 + 0.42 * depth);
            let lane = (x - self.sun.0).abs() / (0.035 + depth * 0.14);
            let glint = smooth(0.56, 0.74, noise2(x * 34.0, row * 1.7, self.seed ^ 0x4d)) * (-lane * lane).exp();
            color = mix3(color, self.sky.glow, glint * 0.85);
            return color;
        }
        self.air((x, y), unit, true)
    }

    #[allow(clippy::many_single_char_names, reason = "coordinates and sizes, named as everywhere in the drawing code")]
    fn air(&self, (x, y): (f32, f32), unit: f32, detail: bool) -> Rgb {
        let sky = &self.sky;
        let low = if self.place == Place::Space { 1.35 } else { 0.66 };
        let t = (y / low).clamp(0.0, 1.0);
        let mut color = if t < 0.55 {
            mix3(sky.top, sky.middle, smooth(0.0, 1.0, t / 0.55))
        } else {
            mix3(sky.middle, sky.horizon, smooth(0.0, 1.0, (t - 0.55) / 0.45))
        };
        let dim = 1.0 - smooth(0.12, 0.42, dot3(color));
        let (sx, sy, r) = self.sun;
        let away = (x - sx).hypot(y - sy);
        // Stars where the sky is dark enough to see them.
        let many = if self.place == Place::Space { 1.0 } else { 0.55 };
        if detail && dim > 0.0 {
            for (cell, bright) in [(0.021, 0.55), (0.05, 1.0)] {
                let (cx, cy) = ((x / cell).floor(), (y / cell).floor());
                let id = (cx as i32 as u32).wrapping_mul(7919) ^ (cy as i32 as u32).wrapping_mul(104_729);
                if hash(id, self.seed ^ 0x15) < 0.34 * many {
                    let (ox, oy) = (0.2 + 0.6 * hash(id, 31), 0.2 + 0.6 * hash(id, 32));
                    let d = (x - (cx + ox) * cell).hypot(y - (cy + oy) * cell);
                    let size = 0.0007 + 0.0013 * hash(id, 33) * bright;
                    let star = smooth(size + unit * 0.7, 0.0, d) * dim * bright * (0.35 + 0.65 * hash(id, 34));
                    color = mix3(color, [1.0, 0.98, 0.94], star);
                }
            }
        }
        // Long thin clouds, lit from the horizon; in space, a nebula.
        let (stretch, share) = if self.place == Place::Space { (1.6, 0.75) } else { (5.0, 0.34) };
        let cloud = fbm2(x * 1.7 + 9.0, y * stretch + 3.0, self.seed ^ 5);
        let cloud = smooth(0.48, 0.86, cloud) * share * smooth(1.4, 0.1, y);
        color = mix3(color, mix3(sky.horizon, sky.glow, 0.25), cloud * (0.35 + 0.65 * t));
        if self.place == Place::Space {
            return self.planet((x, y), color, unit);
        }
        // The sun or moon, and the air it lights.
        let near = (-away * 5.2).exp() * 0.5 + (-away * 17.0).exp() * 0.4;
        color = mix3(color, sky.glow, near.min(0.9));
        mix3(color, mix3(sky.glow, [1.0; 3], 0.35), smooth(r + unit, r - unit, away) * 0.96)
    }

    /// A ringed planet hanging over everything, lit from one side.
    fn planet(&self, (x, y): (f32, f32), behind: Rgb, unit: f32) -> Rgb {
        let (cx, cy, r) = (self.sun.0 * 0.6, self.sun.1 + 0.12, 0.2 + self.sun.2);
        let (dx, dy) = ((x - cx) / r, (y - cy) / r);
        let d = dx.hypot(dy);
        let mut color = mix3(behind, self.sky.horizon, (-(d - 1.0).max(0.0) * 3.4).exp() * 0.35);
        if d < 1.0 + unit / r {
            let depth = (1.0 - d * d).max(0.0).sqrt();
            let light = (dx * -0.62 + dy * -0.42 + depth * 0.66).max(0.0);
            let bands = fbm2(dx * 0.7, dy * 5.0 + dx * 0.8, self.seed ^ 0x3d);
            let face = mix3(self.sky.horizon, self.sky.glow, bands * 0.9);
            let lit = mix3(scale3(self.sky.dark, 0.8), face, (light * 1.25).min(1.0));
            color = mix3(color, lit, smooth(1.0 + unit / r, 1.0 - unit / r, d));
        }
        // The ring passes behind the planet's upper half.
        let (rx, ry) = (dx * 0.96 + dy * 0.28, (dy * 0.96 - dx * 0.28) / 0.24);
        let ring = rx.hypot(ry);
        let band = smooth(1.35, 1.42, ring) * smooth(2.05, 1.95, ring);
        if band > 0.0 && (d > 1.0 || ry > 0.0) {
            let grooves = 0.35 + 0.65 * noise1(ring * 26.0, self.seed ^ 3);
            color = mix3(color, self.sky.glow, band * grooves * 0.5);
        }
        color
    }

    /// The colour of layer `layer`, which begins at `crest`, at `(x, y)`.
    fn ground(&self, (x, y): (f32, f32), layer: usize, crest: f32) -> Rgb {
        let sky = &self.sky;
        let far = layer as f32 / (LAYERS - 1) as f32;
        let haze = mix3(sky.horizon, sky.middle, 0.35);
        // Farther ridges fade into the air, and mist lies at their feet.
        let mut color = mix3(haze, sky.dark, 0.22 + 0.78 * far.powf(0.7));
        let below = y - crest;
        let mist = smooth(0.0, 0.26, below) * (1.0 - far) * 0.5;
        color = mix3(color, mix3(haze, sky.glow, 0.15), mist);
        // The edge that faces the light catches it.
        let toward = (-((x - self.sun.0) * 2.0).powi(2)).exp();
        let lit = if self.place == Place::Forest { 0.1 } else { 0.34 };
        color = mix3(color, sky.glow, (-below.max(0.0) * 90.0).exp() * toward * lit * (1.0 - 0.6 * far));
        match self.place {
            Place::Peaks => {
                // Light and shade down the slopes, and snow on the high ones.
                let slope = noise2(x * 22.0 + below * 30.0, y * 11.0, self.seed ^ layer as u32) - 0.5;
                color = mix3(color, if slope > 0.0 { sky.glow } else { sky.dark }, slope.abs() * 0.3 * (1.0 - far));
                let snow = smooth(0.075, 0.0, below + slope * 0.06) * smooth(0.62, 0.45, crest);
                mix3(color, mix3(sky.glow, sky.horizon, 0.3), snow * 0.55)
            }
            Place::City => {
                let glass = window((x, below), 17.0 - 8.0 * far, self.seed.wrapping_add(layer as u32 * 977));
                let warm = mix3(sky.glow, [1.0, 0.78, 0.42], 0.6);
                mix3(color, warm, glass * (0.3 + 0.55 * far) * smooth(0.0, 0.012, below))
            }
            Place::Dunes => {
                // One side of a dune lit, the other in shade, combed by the wind.
                let comb = (below * 210.0 + noise1(x * 7.0, self.seed) * 7.0).sin() * 0.5 + 0.5;
                let lit = smooth(0.16, 0.0, below);
                color = mix3(color, mix3(sky.horizon, sky.glow, 0.3), lit * (0.4 - 0.22 * far));
                mix3(color, sky.dark, comb * 0.09 * smooth(0.0, 0.05, below))
            }
            _ => color,
        }
    }
}

/// How far a row of trees reaches over the ground at `x`.
fn trees(x: f32, density: f32, tall: f32, seed: u32) -> f32 {
    let mut top: f32 = 0.0;
    let cell = (x * density).floor();
    // Neighbours overlap.
    for k in -1..=1 {
        let c = cell + k as f32;
        let id = (c as i32 as u32).wrapping_mul(31).wrapping_add(seed);
        let center = (c + 0.2 + 0.6 * hash(id, 1)) / density;
        let height = tall * (0.45 + 0.55 * hash(id, 2));
        let half = (0.2 + 0.09 * hash(id, 3)) * height + 0.35 / density;
        let along = (x - center).abs() / half;
        if along < 1.0 {
            // A fir: tiers of branches, each wider than the one above it.
            let rise = 1.0 - along;
            top = top.max(height * (rise + 0.055 * (rise * 30.0).sin()));
        }
    }
    top
}

/// The building at `x` as its cell's identity, where in it `x` falls (0 to
/// 1) and its height (0 to 1).
fn building(x: f32, density: f32, seed: u32) -> (u32, f32, f32) {
    let at = x * density + hash(seed, 9) * 8.0;
    let id = (at.floor() as i32 as u32).wrapping_mul(131).wrapping_add(seed);
    let height = 0.3 + 0.7 * hash(id, 4).powf(1.6);
    (id, at - at.floor(), height)
}

fn buildings(x: f32, density: f32, seed: u32) -> f32 {
    let (id, within, height) = building(x, density, seed);
    let gap = 0.05 + 0.1 * hash(id, 6);
    if within < gap {
        return 0.16;
    }
    // Some step in towards the top; a few carry a mast.
    let middle = (within - 0.5).abs();
    let step = if hash(id, 7) > 0.55 && middle < 0.24 { 0.12 } else { 0.0 };
    let mast = if hash(id, 8) > 0.7 && middle < 0.022 { 0.3 } else { 0.0 };
    height + step + mast
}

/// How brightly a window is lit at `x`, `below` the roof of its building.
fn window((x, below): (f32, f32), density: f32, seed: u32) -> f32 {
    let (id, within, _) = building(x, density, seed);
    let (across, down) = (within * 7.0, below * density * 7.5);
    let pane = (across.floor() as u32).wrapping_mul(53) ^ (down.floor() as i32 as u32).wrapping_mul(97) ^ id;
    let lit = hash(pane, 12) > 0.66;
    let (fx, fy) = (across.fract(), down.fract());
    let inside = (0.24..0.76).contains(&fx) && (0.22..0.7).contains(&fy);
    if lit && inside && (0.12..0.95).contains(&within) { 0.4 + 0.6 * hash(pane, 13) } else { 0.0 }
}

fn to_bytes(pixels: &[Rgb]) -> Vec<u8> {
    pixels.iter().flat_map(|c| [byte(c[0]), byte(c[1]), byte(c[2]), 255]).collect()
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn mix3(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn scale3(a: Rgb, by: f32) -> Rgb {
    a.map(|c| c * by)
}

/// How light a colour is.
fn dot3(a: Rgb) -> f32 {
    0.3 * a[0] + 0.59 * a[1] + 0.11 * a[2]
}

/// Eases from 0 at `from` to 1 at `to`, which may be the smaller.
fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A number from a name: FNV-1a over its letters, case ignored.
fn seed_of(name: &str) -> u32 {
    let hash = name.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric());
    let mixed = hash.fold(0x811C_9DC5_u32, |h, c| (h ^ c as u32).wrapping_mul(0x0100_0193));
    mixed ^ (mixed >> 15)
}

/// A value from 0 to 1 that looks random, the same for the same input.
fn hash(a: u32, b: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 16_777_216.0
}

fn noise1(x: f32, seed: u32) -> f32 {
    let i = x.floor();
    let t = smooth(0.0, 1.0, x - i);
    let at = |k: f32| hash(k as i32 as u32, seed);
    at(i) + (at(i + 1.0) - at(i)) * t
}

fn noise2(x: f32, y: f32, seed: u32) -> f32 {
    let j = y.floor();
    let row = |j: f32| noise1(x, seed ^ (j as i32 as u32).wrapping_mul(0x01F1_23BB));
    let t = smooth(0.0, 1.0, y - j);
    row(j) + (row(j + 1.0) - row(j)) * t
}

/// Octaves of [`noise1`], each finer and fainter.
fn fbm1(x: f32, seed: u32) -> f32 {
    (0..4).fold((0.0, 0.533, x), |(sum, amp, x), k| (sum + noise1(x, seed ^ k) * amp, amp * 0.5, x * 2.03)).0
}

fn fbm2(x: f32, y: f32, seed: u32) -> f32 {
    (0..4)
        .fold((0.0, 0.533, x, y), |(sum, amp, x, y), k| {
            (sum + noise2(x, y, seed ^ k) * amp, amp * 0.5, x * 2.03, y * 2.03)
        })
        .0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worlds_words_choose_its_place() {
        assert_eq!(Place::of("Lanternfall: a harbour city of canals and tides", 0), Place::Sea);
        assert_eq!(Place::of("The Glass Steppe, a desert of fused sand", 0), Place::Dunes);
        assert_eq!(Place::of("Neon streets under the towers", 0), Place::City);
        assert_eq!(Place::of("A STARSHIP in orbit", 0), Place::Space);
        // Words are matched from their start: no sea in "disease".
        assert_ne!(Place::of("disease", 0), Place::Sea);
    }

    #[test]
    fn a_painting_is_the_size_asked_and_always_the_same() {
        let path = path("Lanternfall", "a harbour city");
        assert!(is_painted(&path) && !is_painted("/home/x/world.png"));
        let first = paint(&path, 48, 30).unwrap();
        assert_eq!(first.len(), 48 * 30 * 4);
        assert_eq!(paint(&path, 48, 30).unwrap(), first);
        assert!(first.chunks(4).any(|p| p != &first[..4]), "not one flat colour");
        // Odd sizes and names, and a path of ours that names no place.
        assert_eq!(paint(&super::path("", ""), 1, 1).unwrap().len(), 4);
        assert_eq!(paint(&super::path("a:b:c", "🙂"), 3, 200).unwrap().len(), 3 * 200 * 4);
        let lit = tinted("Mira", "a harbour city", [1.0, 0.5, 0.2]);
        assert!(
            is_painted(&lit)
                && paint(&lit, 8, 8).unwrap() != paint(&super::path("Mira", "a harbour city"), 8, 8).unwrap()
        );
        assert!(paint("scenery:nowhere:x", 4, 4).is_none() && paint("/a.png", 4, 4).is_none());
        assert_eq!(figure("Mira", Place::Sea, "nonsense", Head::Hood, (12, 16)).len(), 12 * 16 * 4);
    }

    /// Paints one of everything, to look at:
    /// `OPENRP_SCENERY=<folder> cargo test -p openrp gallery -- --ignored`
    #[test]
    #[ignore = "writes pictures; run by hand to look at them"]
    fn gallery() {
        let Some(dir) = std::env::var_os("OPENRP_SCENERY").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, w: u32, h: u32, pixels: &[u8]| {
            let file = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.write_header().unwrap().write_image_data(pixels).unwrap();
        };
        // Four of each place on one sheet.
        let (w, h) = (320, 180);
        let mut sheet = vec![0_u8; (4 * w * 6 * h * 4) as usize];
        for (row, (place, ..)) in WORDS.iter().enumerate() {
            for col in 0..4_usize {
                let scene = Scene::new(*place, seed_of(&format!("sample {col} {row}")));
                let tile = to_bytes(&scene.render(w, h));
                for y in 0..h as usize {
                    let to = ((row * h as usize + y) * 4 * w as usize + col * w as usize) * 4;
                    let from = y * w as usize * 4;
                    sheet[to..to + w as usize * 4].copy_from_slice(&tile[from..from + w as usize * 4]);
                }
            }
        }
        save("places", 4 * w, 6 * h, &sheet);
        let (w, h) = (240, 320);
        let heads = [Head::Short, Head::Long, Head::Knot, Head::Hood, Head::Hat];
        let colors = ["#5bb8a8", "#e08a5a", "#c77bd1", "#7d8ff0", "#d9b45a"];
        let mut sheet = vec![0_u8; (5 * w * h * 4) as usize];
        for (col, (head, color)) in heads.into_iter().zip(colors).enumerate() {
            let tile = figure(&format!("Someone {col}"), Place::Sea, color, head, (w, h));
            for y in 0..h as usize {
                let to = (y * 5 * w as usize + col * w as usize) * 4;
                let from = y * w as usize * 4;
                sheet[to..to + w as usize * 4].copy_from_slice(&tile[from..from + w as usize * 4]);
            }
        }
        save("figures", 5 * w, h, &sheet);
    }
}
