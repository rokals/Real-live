struct Params {
    rect: vec4f,    // position dans la sortie, 0..1
    crop: vec4f,    // zone lue dans la source, 0..1
    rot: vec4f,     // matrice 2x2 de rotation des coordonnées
    color: vec4f,
    to_r: vec4f,    // lignes de la matrice YUV -> RVB, .w = décalage
    to_g: vec4f,
    to_b: vec4f,
    misc: vec4f,    // mode, opacité, temps (s), libre
}

@group(0) @binding(0) var<uniform> p: Params;
@group(1) @binding(0) var t0: texture_2d<f32>;
@group(1) @binding(1) var t1: texture_2d<f32>;
@group(1) @binding(2) var t2: texture_2d<f32>;
@group(1) @binding(3) var smp: sampler;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) quad: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let q = vec2f(f32(i & 1u), f32(i >> 1u));
    let o = p.rect.xy + q * p.rect.zw;
    let c = q - 0.5;
    let r = vec2f(dot(p.rot.xy, c), dot(p.rot.zw, c)) + 0.5;
    var out: VsOut;
    out.pos = vec4f(o.x * 2.0 - 1.0, 1.0 - o.y * 2.0, 0.0, 1.0);
    out.uv = p.crop.xy + r * p.crop.zw;
    out.quad = q;
    return out;
}

fn yuv(y: f32, u: f32, v: f32) -> vec4f {
    let c = vec4f(y, u, v, 1.0);
    return vec4f(clamp(vec3f(dot(p.to_r, c), dot(p.to_g, c), dot(p.to_b, c)), vec3f(0.0), vec3f(1.0)), 1.0);
}

// Mire 75 % avec un repère qui balaie l'image : toute saccade se voit.
fn bars(q: vec2f) -> vec4f {
    let i = 7u - min(u32(q.x * 8.0), 7u);
    var c = vec3f(f32((i >> 1u) & 1u), f32((i >> 2u) & 1u), f32(i & 1u)) * 0.75;
    if (q.y > 0.8) {
        c = vec3f(q.x);
    }
    let x = fract(p.misc.z * 0.5);
    if (q.y > 0.76 && q.y < 0.8) {
        c = select(vec3f(0.06), vec3f(1.0), abs(q.x - x) < 0.01);
    }
    return vec4f(c, 1.0);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    // Échantillonnage hors des branches : exigé par WGSL (dérivées uniformes).
    let a = textureSampleLevel(t0, smp, in.uv, 0.0);
    let b = textureSampleLevel(t1, smp, in.uv, 0.0);
    let c = textureSampleLevel(t2, smp, in.uv, 0.0);
    var px: vec4f;
    switch u32(p.misc.x) {
        case 0u: { px = yuv(a.r, b.r, c.r); }
        case 1u: { px = yuv(a.r, b.r, b.g); }
        case 2u: { px = a; }
        case 3u: { px = bars(in.quad); }
        default: { px = p.color; }
    }
    // Sortie en alpha prémultiplié.
    let alpha = px.a * p.misc.y;
    return vec4f(px.rgb * alpha, alpha);
}
