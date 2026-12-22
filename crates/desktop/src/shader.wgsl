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
//   4 = the picture behind a page of `color`, faded by `color.a`: its
//       light and dark kept within `color2.x` of the page's, its colours
//       within `color2.y`, sinking into the page towards its foot. Over the
//       column of text (its middle `color2.z` from the quad's centre, half
//       its width `color2.w`) `params.y` of it is left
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
    if kind != 1.0 {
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
        // What is left over the text is no length; the column is.
        out.params.y = inst.params.y;
        out.color2 = vec4<f32>(inst.color2.xy, inst.color2.zw * s);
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

// What lies behind the text at `p` (from the quad's centre, `half_size` of
// it to an edge) of a page of `page.rgb`, where the picture shows `texel`.
fn backdrop(texel: vec3<f32>, page: vec4<f32>, look: vec4<f32>, quiet: f32, p: vec2<f32>, half_size: vec2<f32>) -> vec4<f32> {
    let light = dot(texel, vec3<f32>(0.299, 0.587, 0.114));
    // A dark page is only lit up by it, a light one only shaded.
    let from_page = light - step(0.5, dot(page.rgb, vec3<f32>(0.333)));
    let seen = page.rgb + from_page * look.x + (texel - light) * look.y;
    let down = (p.y + half_size.y) / max(2.0 * half_size.y, 1e-3);
    let s = globals.scale;
    // Quieter behind the header and the column of messages.
    let under = smoothstep(48.0 * s, 130.0 * s, p.y + half_size.y);
    let beside = under * smoothstep(0.0, 110.0 * s, abs(p.x - look.z) - look.w);
    let amount = page.a * (1.0 - smoothstep(0.0, 1.0, down)) * mix(quiet, 1.0, beside);
    return vec4<f32>(clamp(seen, vec3<f32>(0.0), vec3<f32>(1.0)), amount);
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
        let texel = textureSampleLevel(images, atlas_sampler, in.uv, 0.0).rgb;
        let d = rounded_box(in.local, in.half_size, in.params.x);
        color = backdrop(texel, in.color, in.color2, in.params.y, in.local, in.half_size);
        color.a *= clamp(0.5 - d, 0.0, 1.0);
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
