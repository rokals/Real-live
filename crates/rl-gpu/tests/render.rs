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

const WHITE: Fill = Fill::Color([1.0; 4]);

fn color(r: f32, g: f32, b: f32) -> Fill<'static> {
    Fill::Color([r, g, b, 1.0])
}

#[test]
fn frame_and_round_corners() {
    let Some(mut g) = gpu() else { return };
    let mut d = Draw::new(WHITE, Rect { x: 0.25, y: 0.25, w: 0.5, h: 0.5 });
    d.frame = Frame { width: 0.05, color: [255, 0, 0], radius: 0.1 };
    let at = g.draw(200, 200, vec![d]);
    near(at(100, 100), [255, 255, 255]);
    near(at(100, 53), [255, 0, 0]);
    near(at(147, 100), [255, 0, 0]);
    // Coin arrondi : le fond se voit.
    near(at(51, 51), [0, 0, 0]);
    near(at(100, 40), [0, 0, 0]);
}

#[test]
fn chroma_key_removes_green_only() {
    let Some(mut g) = gpu() else { return };
    let key = Key::Chroma { color: [0, 177, 64], tolerance: 0.12, softness: 0.08, spill: 1.0 };
    let mut keyed = |r: f32, gr: f32, b: f32| {
        let mut top = Draw::new(color(r, gr, b), Rect::FULL);
        top.key = key;
        g.draw(8, 8, vec![Draw::new(color(0.0, 0.0, 1.0), Rect::FULL), top])(4, 4)
    };
    near(keyed(0.0, 177.0 / 255.0, 64.0 / 255.0), [0, 0, 255]);
    // Fond vert mal éclairé.
    let shade = keyed(0.0, 0.52, 0.19);
    assert!(shade[1] < 20 && shade[2] > 235, "{shade:?}");
    // Peau, blanc, noir et rouge restent opaques et inchangés.
    for c in [[224, 172, 140], [255, 255, 255], [10, 10, 10], [200, 16, 46]] {
        let [r, gr, b] = c.map(|v: u8| v as f32 / 255.0);
        near(keyed(r, gr, b), c);
    }
}

#[test]
fn luma_key_removes_black() {
    let Some(mut g) = gpu() else { return };
    let key = Key::Luma { tolerance: 0.1, softness: 0.1 };
    for (v, expected) in [(0.0, [0, 0, 255]), (1.0, [255, 255, 255])] {
        let mut top = Draw::new(color(v, v, v), Rect::FULL);
        top.key = key;
        let at = g.draw(8, 8, vec![Draw::new(color(0.0, 0.0, 1.0), Rect::FULL), top]);
        near(at(4, 4), expected);
    }
}

#[test]
fn color_adjustments() {
    let Some(mut g) = gpu() else { return };
    let mut with = |c: Fill<'static>, adjust: Adjust| {
        let mut d = Draw::new(c, Rect::FULL);
        d.adjust = adjust;
        g.draw(8, 8, vec![d])(4, 4)
    };
    let n = Adjust::default();
    near(with(color(1.0, 0.0, 0.0), Adjust { saturation: 0.0, ..n }), [54, 54, 54]);
    near(with(color(0.5, 0.5, 0.5), Adjust { brightness: 0.2, ..n }), [179, 179, 179]);
    near(with(color(0.75, 0.75, 0.75), Adjust { contrast: 2.0, ..n }), [255, 255, 255]);
    near(with(color(0.25, 0.25, 0.25), Adjust { gamma: 2.0, ..n }), [128, 128, 128]);
    // Un tour complet de teinte ne change rien.
    near(with(color(0.8, 0.3, 0.2), Adjust { hue: 360.0, ..n }), [204, 77, 51]);
}

#[test]
fn crop_follows_what_is_seen_after_rotation() {
    let Some(mut g) = gpu() else { return };
    // Haut rouge, bas vert ; tournée d'un quart de tour, le rouge passe à droite.
    let px: Vec<u8> =
        [[255, 0, 0, 255]; 64].concat().into_iter().chain([[0, 255, 0, 255]; 64].concat()).collect();
    let mut s = None;
    let planes = [Some(Plane { data: &px, stride: 32 }), None, None];
    SourceTexture::upload(&mut s, &g.comp, &image(8, 16, PixelLayout::Rgba, planes));
    let s = s.unwrap();
    let mut d = Draw::new(Fill::Video { texture: &s, quarter_turns: 1 }, Rect::FULL);
    d.crop = Rect { x: 0.6, y: 0.0, w: 0.4, h: 1.0 };
    let at = g.draw(32, 32, vec![d]);
    near(at(1, 16), [255, 0, 0]);
    near(at(31, 16), [255, 0, 0]);
}

#[test]
fn a_target_can_feed_another_pass() {
    let Some(mut g) = gpu() else { return };
    let (a, b) = (g.comp.create_target(16, 16), g.comp.create_target(16, 16));
    g.comp.render(&[
        (&a, vec![Draw::new(color(0.0, 1.0, 0.0), Rect::FULL)]),
        (&b, vec![Draw::new(Fill::Target(&a), Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 })]),
    ]);
    let px = read_rgba(&g.device, &g.queue, &b);
    assert_eq!((&px[..4], &px[60..64]), (&[0, 255, 0, 255][..], &[0, 0, 0, 255][..]));
}

/// Les valeurs officielles du BT.709 en plage réduite, et la bonne disposition.
#[test]
fn encoders_get_exact_nv12() {
    let Some(mut g) = gpu() else { return };
    let target = g.comp.create_target(64, 32);
    // Rouge à gauche, bleu à droite.
    let half = |fill, x| Draw::new(fill, Rect { x, y: 0.0, w: 0.5, h: 1.0 });
    let draws = vec![half(color(1.0, 0.0, 0.0), 0.0), half(color(0.0, 0.0, 1.0), 0.5)];
    g.comp.render(&[(&target, draws)]);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut readback = rl_gpu::Readback::new(2);
    assert!(readback.copy_nv12(&g.comp, &target, move |p| tx.send(p).unwrap()));
    g.comp.device().poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let p = rx.recv().unwrap();
    assert_eq!((p.width, p.height, p.stride), (64, 32, 64));
    p.read(|d| {
        assert_eq!(d.len(), 64 * 48);
        for y in [0, 31] {
            near([d[y * 64], d[y * 64 + 30], d[y * 64 + 63]], [63, 63, 32]);
        }
        for y in [32, 47] {
            near([d[y * 64], d[y * 64 + 1], 0], [102, 240, 0]);
            near([d[y * 64 + 62], d[y * 64 + 63], 0], [240, 118, 0]);
        }
    })
    .unwrap();
}
