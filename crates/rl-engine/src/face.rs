//! L'image d'un minuteur : texte, fond et ombre, en RVBA.
use crate::timer::{Backdrop, Drawing, Face};
use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont, point};
use std::sync::LazyLock;

struct Fonts {
    modern: FontRef<'static>,
    condensed: FontRef<'static>,
    digital: FontRef<'static>,
}

static FONTS: LazyLock<Fonts> = LazyLock::new(|| {
    let read = |data| FontRef::try_from_slice(data).expect("police livrée avec le logiciel");
    Fonts {
        modern: read(include_bytes!("../fonts/Inter-Bold.ttf")),
        condensed: read(include_bytes!("../fonts/BarlowCondensed-SemiBold.ttf")),
        digital: read(include_bytes!("../fonts/DSEG7Classic-Bold.ttf")),
    }
});

/// Largeur que le texte ne dépasse jamais, en part de l'image.
const WIDEST: f32 = 0.94;

type Text = (&'static FontRef<'static>, Glyph);

/// Place une ligne à partir de 0, chiffres de même largeur : rien ne bouge quand ils
/// changent. Rend les lettres, la largeur, et la hauteur des chiffres.
fn line(text: &str, face: Face, height: f32) -> (Vec<Text>, f32) {
    let main = match face {
        Face::Modern => &FONTS.modern,
        Face::Condensed => &FONTS.condensed,
        Face::Digital => &FONTS.digital,
    };
    // Un afficheur à segments n'a que des chiffres : le reste emprunte une autre police.
    let has = |c: char| match face {
        Face::Digital => c.is_ascii_digit() || ":.- ".contains(c),
        _ => main.glyph_id(c).0 != 0,
    };
    let mut glyphs = Vec::new();
    let mut x = 0.0;
    for c in text.chars() {
        let font = if has(c) { main } else { &FONTS.modern };
        let scaled = font.as_scaled(scale(font, height));
        let id = font.glyph_id(c);
        let mut advance = scaled.h_advance(id);
        let mut shift = 0.0;
        if c.is_ascii_digit() {
            let widest = ('0'..='9').map(|d| scaled.h_advance(font.glyph_id(d))).fold(0.0, f32::max);
            shift = (widest - advance) / 2.0;
            advance = widest;
        }
        if c == ' ' {
            advance = height * 0.3;
        }
        // Deux-points à mi-hauteur des chiffres, pas posés sur la ligne.
        let raise = if c == ':' && !std::ptr::eq(font, &FONTS.digital) { height * 0.1 } else { 0.0 };
        glyphs.push((font, id.with_scale_and_position(scaled.scale(), point(x + shift, -raise))));
        x += advance;
    }
    (glyphs, x)
}

/// Échelle pour laquelle un « 0 » fait `height` pixels de haut.
fn scale(font: &FontRef, height: f32) -> PxScale {
    let one = PxScale::from(1000.0);
    let zero = font.glyph_id('0').with_scale(one);
    let bounds = font.outline_glyph(zero).map_or(700.0, |o| o.px_bounds().height());
    PxScale::from(1000.0 * height / bounds)
}

/// Couverture de l'encre, un octet par pixel.
struct Mask {
    width: usize,
    height: usize,
    data: Vec<f32>,
}

impl Mask {
    fn add(&mut self, glyphs: Vec<Text>, (dx, dy): (f32, f32)) {
        for (font, mut g) in glyphs {
            g.position.x += dx;
            g.position.y += dy;
            let Some(o) = font.outline_glyph(g) else { continue };
            let min = o.px_bounds().min;
            o.draw(|x, y, c| {
                let (x, y) = (min.x as i64 + x as i64, min.y as i64 + y as i64);
                if (0..self.width as i64).contains(&x) && (0..self.height as i64).contains(&y) {
                    let at = &mut self.data[y as usize * self.width + x as usize];
                    *at = (*at + c).min(1.0);
                }
            });
        }
    }

    /// Flou moyen, deux passages : assez doux pour une ombre.
    fn blurred(&self, radius: usize) -> Vec<f32> {
        let mut a = self.data.clone();
        let mut b = vec![0.0; a.len()];
        for _ in 0..2 {
            for y in 0..self.height {
                blur(&a[y * self.width..], &mut b[y * self.width..], self.width, 1, radius);
            }
            for x in 0..self.width {
                blur(&b[x..], &mut a[x..], self.height, self.width, radius);
            }
        }
        a
    }
}

fn blur(from: &[f32], to: &mut [f32], count: usize, step: usize, radius: usize) {
    let mut sum: f32 = (0..radius.min(count)).map(|i| from[i * step]).sum();
    for i in 0..count {
        if i + radius < count {
            sum += from[(i + radius) * step];
        }
        if i > radius {
            sum -= from[(i - radius - 1) * step];
        }
        to[i * step] = sum / (2 * radius + 1) as f32;
    }
}

/// Part d'un pixel couverte par un rectangle aux coins arrondis.
fn inside(x: f32, y: f32, [left, top, right, bottom]: [f32; 4], radius: f32) -> f32 {
    let (cx, cy) = ((left + right) / 2.0, (top + bottom) / 2.0);
    let dx = (x + 0.5 - cx).abs() - (right - left) / 2.0 + radius;
    let dy = (y + 0.5 - cy).abs() - (bottom - top) / 2.0 + radius;
    let outside = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    (0.5 - outside).clamp(0.0, 1.0)
}

pub(crate) fn draw(d: &Drawing) -> Vec<u8> {
    let look = &d.look;
    let (width, height) = (d.size.0 as usize, d.size.1 as usize);
    let (w, h) = (width as f32, height as f32);
    let mut size = look.size.clamp(0.03, 0.95) * h;
    // Même fond que le texte clignote ou non : tout se mesure avant.
    let padding = |size: f32| if look.backdrop == Backdrop::Label { size * 0.35 } else { 0.0 };
    let (mut digits, mut wide) = line(&d.text, look.face, size);
    let room = w * WIDEST - 2.0 * padding(size);
    if wide > room {
        size *= room.max(1.0) / wide;
        (digits, wide) = line(&d.text, look.face, size);
    }
    let title_face = if look.face == Face::Digital { Face::Modern } else { look.face };
    let mut small = size * 0.32;
    let (mut title, mut title_wide) = line(&look.title, title_face, small);
    if title_wide > room {
        small *= room / title_wide;
        (title, title_wide) = line(&look.title, title_face, small);
    }
    let gap = if title.is_empty() { 0.0 } else { size * 0.32 };
    let small = if title.is_empty() { 0.0 } else { small };
    let block = (wide.max(title_wide), size + gap + small);

    let pad = padding(size);
    // Une marge au bord de l'image, pour ne rien coller au cadre.
    let edge = h * 0.04;
    let start = |total: f32, inner: f32, at: f32| {
        let free = total - inner - 2.0 * (pad + edge);
        if free < 0.0 { (total - inner) / 2.0 } else { edge + pad + free * at.clamp(0.0, 1.0) }
    };
    let left = start(w, block.0, look.place[0]);
    let top = start(h, block.1, look.place[1]);
    // Le texte suit le bord dont il est proche.
    let align = |wide: f32| left + (block.0 - wide) * look.place[0].clamp(0.0, 1.0);

    let (radius, drop) = match look.shadow {
        true => ((size * 0.05).round().max(1.0), (size * 0.03).round()),
        false => (0.0, 0.0),
    };
    // Tout ce qui n'est pas uni tient dans ce cadre : on ne calcule que lui.
    let around = pad.max(2.0 * radius + drop).max(size * 0.35) + 2.0;
    let from = |v: f32| (v - around).floor().max(0.0);
    let (x0, y0) = (from(left).min(w), from(top).min(h));
    let to = |v: f32, most: f32, least: f32| (v + around).ceil().clamp(least, most);
    let (x1, y1) = (to(left + block.0, w, x0), to(top + block.1, h, y0));
    let (inner_w, inner_h) = ((x1 - x0) as usize, (y1 - y0) as usize);

    let mut mask = Mask { width: inner_w, height: inner_h, data: vec![0.0; inner_w * inner_h] };
    if !d.empty {
        mask.add(title, (align(title_wide) - x0, top + small - y0));
        mask.add(digits, (align(wide) - x0, top + small + gap + size - y0));
    }
    let soft = (look.shadow && !d.empty).then(|| mask.blurred(radius as usize));
    let drop = drop as usize;

    let label = [left - pad, top - pad, left + block.0 + pad, top + block.1 + pad];
    let corner = size * 0.18;
    let opacity = look.opacity.clamp(0.0, 1.0);
    let ink = d.ink.map(|v| v as f32);
    let back = d.background.map(|v| v as f32);
    // Transparent, un pixel garde la couleur du fond : pas de liseré sombre quand
    // l'image est réduite.
    let far = if look.backdrop == Backdrop::Whole { opacity } else { 0.0 };
    let [r, g, b] = d.background;
    let mut out = [r, g, b, (far * 255.0).round() as u8].repeat(width * height);
    for y in 0..inner_h {
        let row = ((y + y0 as usize) * width + x0 as usize) * 4;
        for (x, px) in out[row..row + inner_w * 4].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let at = y * inner_w + x;
            let mut alpha = match look.backdrop {
                Backdrop::Whole => opacity,
                Backdrop::Label => opacity * inside(x as f32 + x0, y as f32 + y0, label, corner),
            };
            let mut color = back;
            let mut over = |rgb: [f32; 3], cover: f32| {
                if cover > 0.0 {
                    let total = cover + alpha * (1.0 - cover);
                    let part = cover / total;
                    color = std::array::from_fn(|i| color[i] + (rgb[i] - color[i]) * part);
                    alpha = total;
                }
            };
            if let Some(soft) = &soft
                && x >= drop
                && y >= drop
            {
                over([0.0; 3], (soft[at - drop * inner_w - drop] * 1.3).min(0.85));
            }
            over(ink, mask.data[at]);
            let [r, g, b] = color.map(|v| v.round() as u8);
            *px = [r, g, b, (alpha * 255.0).round() as u8];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::Timer;
    use std::sync::Arc;

    const SIZE: (u32, u32) = (640, 360);

    fn image(text: &str, look: Timer) -> Vec<u8> {
        draw(&Drawing {
            size: SIZE,
            text: text.into(),
            ink: [0, 255, 0],
            background: look.background,
            empty: false,
            look: Arc::new(look),
        })
    }

    fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 4] {
        image[(y * SIZE.0 as usize + x) * 4..][..4].try_into().unwrap()
    }

    /// Bords de l'encre verte : gauche, haut, droite, bas.
    fn ink(image: &[u8]) -> [usize; 4] {
        let mut b = [usize::MAX, usize::MAX, 0, 0];
        for (n, p) in image.as_chunks::<4>().0.iter().enumerate() {
            if p[1] > 128 && p[3] > 128 {
                let (x, y) = (n % SIZE.0 as usize, n / SIZE.0 as usize);
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
        }
        b
    }

    #[test]
    fn digits_have_the_wanted_size_and_never_overflow() {
        for face in [Face::Modern, Face::Condensed, Face::Digital] {
            let [left, top, right, bottom] = ink(&image("8:88", Timer { face, ..Default::default() }));
            assert!((bottom - top).abs_diff(108) < 8, "{face:?} : {top}..{bottom}");
            assert!((left + right).abs_diff(640) < 24 && (top + bottom).abs_diff(360) < 12, "{face:?}");
            let huge = Timer {
                face,
                size: 0.95,
                title: "Un titre bien trop long pour tenir".into(),
                ..Default::default()
            };
            let b = ink(&image("-88:88:88.8", huge));
            assert!(b[0] > 8 && b[2] < 632, "{face:?} : {b:?}");
        }
    }

    #[test]
    fn digits_do_not_wobble() {
        let right = |text| ink(&image(text, Timer { place: [0.0, 0.5], ..Default::default() }))[2];
        assert!(right("1:18").abs_diff(right("7:78")) <= 1);
    }

    #[test]
    fn the_background_can_be_seen_through() {
        let whole = |opacity| Timer { opacity, background: [200, 0, 0], ..Default::default() };
        assert_eq!(pixel(&image("0:00", whole(1.0)), 5, 5), [200, 0, 0, 255]);
        assert_eq!(pixel(&image("0:00", whole(0.5)), 5, 5), [200, 0, 0, 128]);
        // Le texte, lui, reste opaque.
        let clear = image("0:00", whole(0.0));
        assert_eq!(pixel(&clear, 5, 5)[3], 0);
        assert!(clear.as_chunks::<4>().0.contains(&[0, 255, 0, 255]));
        let label = Timer { backdrop: Backdrop::Label, place: [1.0, 1.0], size: 0.1, ..whole(1.0) };
        let label = image("0:00", label);
        assert_eq!(pixel(&label, 5, 5)[3], 0);
        assert_eq!(pixel(&label, 615, 340), [200, 0, 0, 255]);
    }

    #[test]
    fn a_shadow_stays_behind_the_text() {
        let look = Timer { shadow: true, opacity: 0.0, ..Default::default() };
        let b = image("8", look);
        let dark = b.as_chunks::<4>().0.iter().filter(|p| p[1] < 60 && p[3] > 60).count();
        assert!(dark > 500, "{dark}");
        assert!(b.as_chunks::<4>().0.contains(&[0, 255, 0, 255]));
    }
}
