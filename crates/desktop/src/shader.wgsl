// Single-pass UI shader.
//
// Every primitive is one instanced quad (triangle strip, 4 vertices).
// `params.w` selects what the quad is:
//   0 = rounded rectangle, optionally bordered (border colour in `color2`)
//       or blurred into a soft shadow (`params.z` > 0)
//   1 = glyph, alpha sampled from the R8 atlas
//   2 = image, RGBA sampled from the image atlas, clipped to a rounded
//       rectangle (radius `params.x`) and faded by `color.a`
//   3 = rounded rectangle filled with an eased vertical gradient from
//       `color` (top) to `color2` (bottom)
//   4 = weather behind a story, in `color`: `params.y` says which (see
//       `look::Weather::code`), `params.z` is its clock in seconds; it
//       thins out over the column of text `color2` gives (its middle and
//       half its width, from the quad's centre, and what is left of it)
//
// Geometry arrives in logical pixels and is scaled to physical pixels here.
// Colours are straight-alpha sRGB; output is premultiplied.

struct Globals {
    viewport: vec2<f32>,   // physical pixels
    scale: f32,            // physical pixels per logical pixel
    linear_output: f32,    // 1.0 when the surface format is sRGB-encoded
    atlas_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;
@group(0) @binding(3) var images: texture_2d<f32>;

struct Instance {
    @location(0) rect: vec4<f32>,    // x, y, w, h
    @location(1) clip: vec4<f32>,    // x0, y0, x1, y1
    @location(2) color: vec4<f32>,
    @location(3) color2: vec4<f32>,
    @location(4) uv: vec4<f32>,      // atlas texels: x, y, w, h
    @location(5) params: vec4<f32>,  // radius, border width, blur, kind
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) half_size: vec2<f32>,
    @location(3) @interpolate(flat) color: vec4<f32>,
    @location(4) @interpolate(flat) color2: vec4<f32>,
    @location(5) @interpolate(flat) params: vec4<f32>,
    @location(6) @interpolate(flat) clip: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, inst: Instance) -> VertexOut {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    let s = globals.scale;
    let kind = inst.params.w;

    var origin = inst.rect.xy * s;
    var size = inst.rect.zw * s;
    var pad = 0.0;
    // A circle is left where it falls: it has no straight edge to keep
    // crisp, and snapping a ring and the disc inside it apart, at a
    // fractional scale, sets one a pixel off the other's centre (and the
    // initial drawn on it). Anti-aliasing draws it true between pixels.
    let circle = inst.rect.z == inst.rect.w && 2.0 * inst.params.x >= inst.rect.z - 0.01;
    if kind != 1.0 && kind != 4.0 {
        pad = inst.params.z * s + 1.0;
    }
    if kind != 1.0 && !circle {
        // Snap shapes to the pixel grid so 1px borders stay crisp. Both
        // edges are snapped, not the origin and the size, so a shape ends on
        // the pixel the clip (snapped alike) ends on: at a fractional scale a
        // fade over a list's edge otherwise stops a row short of the cut,
        // and that row shows through. A shape at least a pixel tall keeps a
        // pixel, and a square stays square.
        let end = round(origin + size);
        let least = min(round(size), vec2<f32>(1.0));
        let square = size.x == size.y;
        origin = round(origin);
        size = select(max(end - origin, least), round(size), square);
    }
    let p = origin - pad + corner * (size + 2.0 * pad);

    var out: VertexOut;
    out.position = vec4<f32>(p / globals.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.local = p - (origin + size * 0.5);
    // Relative to the unpadded quad, so padding samples just outside it.
    let rel = (p - origin) / max(size, vec2<f32>(1e-3));
    out.uv = (inst.uv.xy + rel * inst.uv.zw) / globals.atlas_size;
    out.half_size = size * 0.5;
    out.color = inst.color;
    out.color2 = inst.color2;
    out.params = vec4<f32>(inst.params.xyz * s, kind);
    if kind == 4.0 {
        // Which weather and its clock are no lengths.
        out.params = vec4<f32>(inst.params.x * s, inst.params.yz, kind);
    }
    // On the pixel grid, as shapes are: a pixel is inside or out for both.
    out.clip = round(inst.clip * s);
    return out;
}

// Signed distance from `p` to a rounded box centred on the origin.
fn rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = min(radius, min(half_size.x, half_size.y));
    let q = abs(p) - half_size + r;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// A value from 0 to 1 that looks random, the same for the same cell.
fn hash(cell: vec2<f32>) -> f32 {
    var p = fract(cell * vec2<f32>(0.1031, 0.1030));
    p += dot(p, p.yx + 33.33);
    return fract((p.x + p.y) * p.x * 1.7 + p.y);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let top = mix(hash(i), hash(i + vec2<f32>(1.0, 0.0)), u.x);
    let low = mix(hash(i + vec2<f32>(0.0, 1.0)), hash(i + vec2<f32>(1.0, 1.0)), u.x);
    return mix(top, low, u.y);
}

// Streaks of rain in three depths, at `p` (logical pixels), `t` seconds in.
fn rain(p: vec2<f32>, t: f32) -> f32 {
    var sum = 0.0;
    for (var i = 0; i < 3; i++) {
        let near = 1.0 - f32(i) * 0.28;
        let lane = 21.0 * near;
        let x = (p.x + p.y * 0.11) / lane + f32(i) * 37.0;
        let column = floor(x);
        let r = hash(vec2<f32>(column, 7.0 + f32(i)));
        let period = 520.0 * near;
        let y = p.y / period - t * (1.25 + 0.5 * r) + r * 19.0;
        let drop = hash(vec2<f32>(column, floor(y) + 3.0));
        let along = fract(y);
        let len = (0.05 + 0.07 * drop);
        // Bright at its foot, thinning up its tail.
        let tail = smoothstep(1.0 - len, 1.0, along) * step(along, 0.999);
        let across = abs(fract(x) - 0.5) * lane;
        sum += step(0.42, drop) * tail * (1.0 - smoothstep(0.35, 1.0, across)) * near * near;
    }
    return sum;
}

// Particles in a grid of `cell` pixels, one in `share` of its cells, each
// of `size` pixels with a `soft` edge: how much of one covers `p`.
fn flecks(p: vec2<f32>, cell: f32, share: f32, size: f32, soft: f32, seed: f32) -> vec2<f32> {
    let at = p / cell;
    let id = floor(at);
    let r = hash(id + seed);
    if r > share {
        return vec2<f32>(0.0);
    }
    let pick = r / share;
    let other = hash(id.yx + seed * 1.7 + 11.0);
    let d = length((fract(at) - 0.25 - 0.5 * vec2<f32>(pick, other)) * cell);
    let radius = size * (0.55 + 0.45 * other);
    return vec2<f32>(1.0 - smoothstep(radius - soft, radius + soft, d), pick);
}

// How much of the weather's colour lies at `p`, `size` logical pixels
// being the whole page and (0, 0) its top left.
fn weather(which: f32, p: vec2<f32>, size: vec2<f32>, t: f32) -> f32 {
    let down = p.y / size.y;
    if which < 2.5 {
        var a = rain(p, t) * (0.75 + 0.25 * down);
        if which > 1.5 {
            // Far lightning: one soft swell of light every so often.
            let beat = t / 11.0;
            let r = hash(vec2<f32>(floor(beat), 5.0));
            let since = (fract(beat) - 0.2 - 0.6 * r) * 11.0;
            let swell = smoothstep(0.0, 0.25, since) * exp(-max(since, 0.0) * 2.2);
            a += swell * 0.42 * (1.0 - down) * step(0.3, r);
        }
        return a;
    }
    if which < 3.5 {
        var a = 0.0;
        for (var i = 0; i < 4; i++) {
            let k = f32(i);
            let near = 1.0 - k * 0.2;
            let sway = sin(t * (0.5 + 0.13 * k) + p.y * 0.011 + k * 2.1) * 13.0;
            let q = vec2<f32>(p.x + sway + k * 31.0 - t * 7.0 * near, p.y - t * (34.0 * near + 9.0));
            a += flecks(q, 74.0 * near, 0.62, 2.7 * near, 0.5 + 1.5 * k * 0.4, 3.0 + k).x * (0.95 * near);
        }
        return a;
    }
    if which < 4.5 {
        let q = p / 420.0;
        let low = value_noise(vec2<f32>(q.x * 0.8 - t * 0.035, q.y * 2.0 + t * 0.008));
        let high = value_noise(vec2<f32>(q.x * 2.1 + t * 0.028, q.y * 4.6 - t * 0.01) + 9.0);
        return smoothstep(0.3, 0.95, low * 0.62 + high * 0.38) * (0.35 + 0.65 * down);
    }
    if which < 5.5 {
        var a = 0.0;
        for (var i = 0; i < 3; i++) {
            let k = f32(i);
            let near = 1.0 - k * 0.22;
            let sway = sin(t * 0.9 + p.y * 0.017 + k * 1.9) * (9.0 + 6.0 * k);
            let q = vec2<f32>(p.x + sway + k * 53.0, p.y + t * (46.0 * near + 10.0));
            let f = flecks(q, 88.0 * near, 0.5, 1.9 * near, 0.9, 13.0 + k);
            let flicker = 0.6 + 0.4 * sin(t * (4.0 + 5.0 * f.y) + f.y * 40.0);
            a += f.x * flicker * near;
        }
        // Sparks die as they climb, over the glow of what they rose from.
        return a * smoothstep(0.05, 0.95, down) + 0.16 * pow(down, 5.0);
    }
    if which < 6.5 {
        var a = 0.0;
        for (var i = 0; i < 3; i++) {
            let k = f32(i);
            let near = 1.0 - k * 0.2;
            let sway = sin(t * 0.7 + p.y * 0.009 + k * 2.3) * 26.0;
            let q = vec2<f32>(p.x + sway - t * 21.0 * near + k * 47.0, p.y - t * (25.0 * near + 6.0));
            // Turning as they fall: each narrows and widens.
            let turn = 0.55 + 0.45 * abs(sin(t * 1.3 + floor(q.x / (128.0 * near)) * 2.0 + k));
            let f = flecks(vec2<f32>(q.x + q.y * 0.35, q.y / turn), 128.0 * near, 0.4, 4.3 * near, 0.8, 23.0 + k);
            a += f.x * near * 0.9;
        }
        return a;
    }
    if which < 7.5 {
        var a = 0.0;
        for (var i = 0; i < 3; i++) {
            let k = f32(i);
            let q = p + vec2<f32>(t * 0.7 * (1.0 - 0.25 * k), 0.0);
            let f = flecks(q, 58.0 - 15.0 * k, 0.45, 1.25 - 0.27 * k, 0.6, 33.0 + k);
            a += f.x * (0.6 + 0.4 * sin(t * (0.6 + 1.7 * f.y) + f.y * 50.0));
        }
        return a * (1.0 - 0.75 * down);
    }
    var a = 0.0;
    for (var i = 0; i < 3; i++) {
        let k = f32(i);
        let drift = vec2<f32>(sin(t * 0.21 + k * 2.0) * 34.0 + t * 3.2, cos(t * 0.17 + k) * 26.0 + t * (2.6 - k));
        let f = flecks(p + drift, 150.0 - 28.0 * k, 0.42, 1.7 + 0.7 * k, 1.1 + 0.7 * k, 43.0 + k);
        let pulse = 0.5 + 0.5 * sin(t * (0.5 + 0.7 * f.y) + f.y * 60.0);
        a += f.x * (0.2 + 0.8 * pulse * pulse) * (0.9 - 0.2 * k);
    }
    return a;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let pos = in.position.xy;
    if pos.x < in.clip.x || pos.y < in.clip.y || pos.x > in.clip.z || pos.y > in.clip.w {
        discard;
    }

    let kind = in.params.w;
    var color: vec4<f32>;
    if kind == 1.0 {
        let coverage = textureSampleLevel(atlas, atlas_sampler, in.uv, 0.0).r;
        color = vec4<f32>(in.color.rgb, in.color.a * coverage);
    } else if kind == 2.0 {
        let texel = textureSampleLevel(images, atlas_sampler, in.uv, 0.0);
        let d = rounded_box(in.local, in.half_size, in.params.x);
        color = vec4<f32>(texel.rgb, texel.a * in.color.a * clamp(0.5 - d, 0.0, 1.0));
    } else if kind == 3.0 {
        let d = rounded_box(in.local, in.half_size, in.params.x);
        // Eased, so it settles into the colours at both ends without a seam.
        let t = smoothstep(0.0, 1.0, (in.local.y + in.half_size.y) / max(2.0 * in.half_size.y, 1e-3));
        let fill = mix(in.color, in.color2, t);
        color = vec4<f32>(fill.rgb, fill.a * clamp(0.5 - d, 0.0, 1.0));
    } else if kind == 4.0 {
        let s = globals.scale;
        let amount = weather(in.params.y, (in.local + in.half_size) / s, 2.0 * in.half_size / s, in.params.z);
        // Quieter where the story is read.
        let outside = smoothstep(-70.0, 50.0, abs(in.local.x / s - in.color2.x) - in.color2.y);
        let d = rounded_box(in.local, in.half_size, in.params.x);
        let seen = clamp(amount, 0.0, 1.0) * mix(in.color2.z, 1.0, outside);
        color = vec4<f32>(in.color.rgb, in.color.a * seen * clamp(0.5 - d, 0.0, 1.0));
    } else {
        let d = rounded_box(in.local, in.half_size, in.params.x);
        let blur = in.params.z;
        if blur > 0.0 {
            color = vec4<f32>(in.color.rgb, in.color.a * (1.0 - smoothstep(-blur, blur, d)));
        } else {
            var fill = in.color;
            if in.params.y > 0.0 {
                let inside = clamp(0.5 - (d + in.params.y), 0.0, 1.0);
                // Premultiplied, so a border around a clear fill keeps its
                // colour across the anti-aliased inner edge.
                let border = vec4<f32>(in.color2.rgb * in.color2.a, in.color2.a);
                let m = mix(border, vec4<f32>(fill.rgb * fill.a, fill.a), inside);
                fill = vec4<f32>(m.rgb / max(m.a, 1e-5), m.a);
            }
            color = vec4<f32>(fill.rgb, fill.a * clamp(0.5 - d, 0.0, 1.0));
        }
    }

    if globals.linear_output > 0.5 {
        color = vec4<f32>(srgb_to_linear(color.rgb), color.a);
    }
    return vec4<f32>(color.rgb * color.a, color.a);
}
