// Image RVB → NV12 en BT.709, plage réduite : ce qu'attendent les encodeurs.
// Chaque appel écrit un mot de quatre octets.
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> bytes: array<u32>;

const LUMA = vec3f(0.2126, 0.7152, 0.0722);

fn at(x: i32, y: i32) -> vec3f {
    let last = vec2i(textureDimensions(image)) - 1;
    return textureLoad(image, clamp(vec2i(x, y), vec2i(0), last), 0).rgb;
}

fn luma(x: i32, y: i32) -> f32 {
    return (16.0 + 219.0 * dot(at(x, y), LUMA)) / 255.0;
}

// La couleur vaut pour deux lignes et se place sur la colonne de gauche,
// d'où les poids 1-2-1.
fn chroma(x: i32, y: i32) -> vec2f {
    var c = vec3f(0.0);
    for (var row = y; row < y + 2; row++) {
        c += 0.25 * at(x - 1, row) + 0.5 * at(x, row) + 0.25 * at(x + 1, row);
    }
    c *= 0.5;
    let l = dot(c, LUMA);
    return (128.0 + 224.0 * vec2f((c.b - l) / 1.8556, (c.r - l) / 1.5748)) / 255.0;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(image);
    let words = size.x / 4u;
    let lines = size.y / 2u * 2u;
    if id.x >= words || id.y >= lines + lines / 2u {
        return;
    }
    let x = i32(id.x * 4u);
    var four: vec4f;
    if id.y < lines {
        let y = i32(id.y);
        four = vec4f(luma(x, y), luma(x + 1, y), luma(x + 2, y), luma(x + 3, y));
    } else {
        let y = i32((id.y - lines) * 2u);
        four = vec4f(chroma(x, y), chroma(x + 2, y));
    }
    bytes[id.y * words + id.x] = pack4x8unorm(four);
}
