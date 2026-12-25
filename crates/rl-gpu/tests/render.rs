//! Vérifie les pixels réellement produits par le GPU.
use rl_gpu::*;

struct Gpu {
    comp: Compositor,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn gpu() -> Option<Gpu> {
    let Some((device, queue)) = headless_device() else {
        eprintln!("pas de GPU : test ignoré");
        return None;
    };
    Some(Gpu { comp: Compositor::new(device.clone(), queue.clone()), device, queue })
}

impl Gpu {
    fn draw(&mut self, w: u32, h: u32, draws: Vec<Draw>) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let t = self.comp.create_target(w, h);
        self.comp.render(&[(&t, draws)]);
        let px = read_rgba(&self.device, &self.queue, &t);
        move |x, y| {
            let i = ((y * w + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2]]
        }
    }
}

fn near(a: [u8; 3], b: [u8; 3]) {
    assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2), "{a:?} attendu {b:?}");
}

fn image<'a>(w: u32, h: u32, layout: PixelLayout, planes: [Option<Plane<'a>>; 3]) -> VideoImage<'a> {
    VideoImage { width: w, height: h, layout, planes, matrix: Matrix::Bt709, full_range: false }
}

#[test]
fn yuv_planar_and_nv12_give_same_red() {
    let Some(mut g) = gpu() else { return };
    // Pas de ligne plus large que l'image : le remplissage ne doit pas apparaître.
    let y = [63u8; 80 * 32];
    let (u, v) = ([102u8; 40 * 16], [240u8; 40 * 16]);
    let uv: Vec<u8> = [102, 240].repeat(40 * 16);
    let p = |data, stride| Some(Plane { data, stride });
    let mut a = None;
    let layout = PixelLayout::Planar { sx: 1, sy: 1 };
    SourceTexture::upload(&mut a, &g.comp, &image(64, 32, layout, [p(&y, 80), p(&u, 40), p(&v, 40)]));
    let mut b = None;
    SourceTexture::upload(&mut b, &g.comp, &image(64, 32, PixelLayout::Nv12, [p(&y, 80), p(&uv, 80), None]));
    for s in [a, b] {
        let s = s.unwrap();
        let px = g.draw(64, 32, vec![Draw::new(Fill::Video { texture: &s, quarter_turns: 0 }, Rect::FULL)]);
        near(px(0, 0), [255, 0, 0]);
        near(px(63, 31), [255, 0, 0]);
    }
}

#[test]
fn rotation_is_clockwise() {
    let Some(mut g) = gpu() else { return };
    // 2x2 : rouge vert / bleu blanc.
    let px = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
    let mut s = None;
    let planes = [Some(Plane { data: &px, stride: 8 }), None, None];
    SourceTexture::upload(&mut s, &g.comp, &image(2, 2, PixelLayout::Rgba, planes));
    let s = s.unwrap();
    let at = g.draw(64, 64, vec![Draw::new(Fill::Video { texture: &s, quarter_turns: 1 }, Rect::FULL)]);
    // Un quart de tour horaire : le coin haut gauche passe en haut à droite.
    near(at(63, 0), [255, 0, 0]);
    near(at(63, 63), [0, 255, 0]);
    near(at(0, 0), [0, 0, 255]);
}

#[test]
fn layers_blend_and_letterbox() {
    let Some(mut g) = gpu() else { return };
    let rect = fit(4.0 / 3.0, 16.0 / 9.0);
    let mut top = Draw::new(Fill::Color([1.0, 1.0, 1.0, 1.0]), rect);
    top.opacity = 0.5;
    let at = g.draw(160, 90, vec![Draw::new(Fill::Color([1.0, 0.0, 0.0, 1.0]), rect), top]);
    near(at(2, 45), [0, 0, 0]);
    near(at(157, 45), [0, 0, 0]);
    near(at(80, 45), [255, 128, 128]);
}

#[test]
fn bars_order() {
    let Some(mut g) = gpu() else { return };
    let at = g.draw(160, 90, vec![Draw::new(Fill::Bars { seconds: 0.0 }, Rect::FULL)]);
    let c = 191;
    let expected = [[c, c, c], [c, c, 0], [0, c, c], [0, c, 0], [c, 0, c], [c, 0, 0], [0, 0, c], [0, 0, 0]];
    for (i, e) in expected.into_iter().enumerate() {
        near(at(i as u32 * 20 + 10, 10), e);
    }
}
