struct Params {
    rect: vec4f,    // position dans la sortie, 0..1
    crop: vec4f,    // zone lue dans la source, 0..1
    rot: vec4f,     // matrice 2x2 de rotation des coordonnées
    color: vec4f,
    to_r: vec4f,    // lignes de la matrice YUV -> RVB, .w = décalage
    to_g: vec4f,
    to_b: vec4f,
    misc: vec4f,    // mode, opacité, temps (s), libre
    shape: vec4f,   // largeur, hauteur, rayon des coins, cadre, en pixels
    border: vec4f,
    adjust: vec4f,  // luminosité, contraste, saturation, 1/gamma
    key: vec4f,     // mode (0 non, 1 couleur, 2 luminance), seuil, douceur, débordement
    chroma: vec4f,  // Cb et Cr de la couleur à retirer, cos et sin de la teinte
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
    @location(2) seen: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let q = vec2f(f32(i & 1u), f32(i >> 1u));
    let o = p.rect.xy + q * p.rect.zw;
    // Le recadrage se fait sur l'image telle qu'on la voit, avant sa rotation.
    let seen = p.crop.xy + q * p.crop.zw;
    let c = seen - 0.5;
    let r = vec2f(dot(p.rot.xy, c), dot(p.rot.zw, c)) + 0.5;
    var out: VsOut;
    out.pos = vec4f(o.x * 2.0 - 1.0, 1.0 - o.y * 2.0, 0.0, 1.0);
    out.uv = r;
    out.seen = seen;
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

fn to_ycc(c: vec3f) -> vec3f {
    let y = dot(c, vec3f(0.2126, 0.7152, 0.0722));
    return vec3f(y, (c.b - y) / 1.8556, (c.r - y) / 1.5748);
}

fn from_ycc(c: vec3f) -> vec3f {
    let r = c.x + 1.5748 * c.z;
    let b = c.x + 1.8556 * c.y;
    return vec3f(r, (c.x - 0.2126 * r - 0.0722 * b) / 0.7152, b);
}

fn apply_key(px: vec4f) -> vec4f {
    let ycc = to_ycc(px.rgb);
    let lo = p.key.y;
    let hi = p.key.y + max(p.key.z, 0.001);
    if (p.key.x > 1.5) {
        return vec4f(px.rgb, px.a * smoothstep(lo, hi, ycc.x));
    }
    let k = p.chroma.xy;
    let a = smoothstep(lo, hi, distance(ycc.yz, k));
    // Débordement : on retire la part de la teinte du fond qui reste sur le sujet.
    let axis = k / max(length(k), 0.0001);
    let spill = max(dot(ycc.yz, axis), 0.0) * p.key.w;
    let clean = from_ycc(vec3f(ycc.x, ycc.yz - axis * spill));
    return vec4f(clamp(clean, vec3f(0.0), vec3f(1.0)), px.a * a);
}

fn apply_adjust(c: vec3f) -> vec3f {
    var ycc = to_ycc(pow(max(c, vec3f(0.0)), vec3f(p.adjust.w)));
    ycc.x = (ycc.x - 0.5) * p.adjust.y + 0.5 + p.adjust.x;
    let uv = ycc.yz * p.adjust.z * p.adjust.y;
    let turn = p.chroma.zw;
    ycc = vec3f(ycc.x, uv.x * turn.x - uv.y * turn.y, uv.x * turn.y + uv.y * turn.x);
    return clamp(from_ycc(ycc), vec3f(0.0), vec3f(1.0));
}

// Distance signée au bord d'un rectangle aux coins arrondis, en pixels.
fn edge(q: vec2f) -> f32 {
    let half = p.shape.xy * 0.5;
    let d = abs((q - 0.5) * p.shape.xy) - half + p.shape.z;
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0) - p.shape.z;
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
        case 3u: { px = bars(in.seen); }
        default: { px = p.color; }
    }
    if (p.key.x > 0.5) {
        px = apply_key(px);
    }
    if (any(p.adjust != vec4f(0.0, 1.0, 1.0, 1.0)) || p.chroma.w != 0.0) {
        px = vec4f(apply_adjust(px.rgb), px.a);
    }
    if (p.shape.z > 0.0 || p.shape.w > 0.0) {
        let d = edge(in.quad);
        if (p.shape.w > 0.0) {
            px = mix(px, vec4f(p.border.rgb, 1.0), clamp(d + p.shape.w + 0.5, 0.0, 1.0));
        }
        if (p.shape.z > 0.0) {
            px.a *= clamp(0.5 - d, 0.0, 1.0);
        }
    }
    // Sortie en alpha prémultiplié.
    let alpha = px.a * p.misc.y;
    return vec4f(px.rgb * alpha, alpha);
}
