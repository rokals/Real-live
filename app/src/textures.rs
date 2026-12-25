use eframe::egui::{self, Color32, Pos2, Rect, pos2};
use eframe::{egui_wgpu::RenderState, wgpu};
use std::collections::HashMap;

/// Textures du moteur connues de l'interface ; suivies pour ne rien laisser fuir.
pub struct Textures {
    known: HashMap<wgpu::TextureView, (egui::TextureId, bool)>,
    render_state: RenderState,
}

impl Textures {
    pub fn new(render_state: RenderState) -> Self {
        Self { known: HashMap::new(), render_state }
    }

    fn get(&mut self, view: &wgpu::TextureView) -> egui::TextureId {
        let rs = &self.render_state;
        let entry = self.known.entry(view.clone()).or_insert_with(|| {
            let filter = wgpu::FilterMode::Linear;
            (rs.renderer.write().register_native_texture(&rs.device, view, filter), true)
        });
        entry.1 = true;
        entry.0
    }

    pub fn paint(&mut self, painter: &egui::Painter, rect: Rect, view: &wgpu::TextureView) {
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        painter.image(self.get(view), rect, uv, Color32::WHITE);
    }

    /// Couleur moyenne autour d'un point (0..1) d'un rendu du moteur.
    pub fn sample(&self, target: &rl_gpu::Target, at: egui::Vec2) -> [u8; 3] {
        let rs = &self.render_state;
        let (w, h) = (target.texture.width() as usize, target.texture.height() as usize);
        let px = rl_gpu::read_rgba(&rs.device, &rs.queue, target);
        average(&px, w, h, (at.x * w as f32) as usize, (at.y * h as f32) as usize)
    }

    /// Libère ce qui n'a pas servi depuis l'appel précédent.
    pub fn collect(&mut self) {
        let renderer = &self.render_state.renderer;
        self.known.retain(|_, (id, used)| {
            if !*used {
                renderer.write().free_texture(id);
            }
            std::mem::take(used)
        });
    }
}

/// Moyenne sur 9 × 9 pixels : le bruit d'une caméra ne doit pas décider du fond.
fn average(px: &[u8], w: usize, h: usize, x: usize, y: usize) -> [u8; 3] {
    let mut sum = [0u32; 3];
    let mut count = 0;
    for y in y.saturating_sub(4)..(y + 5).min(h) {
        for x in x.saturating_sub(4)..(x + 5).min(w) {
            let i = (y * w + x) * 4;
            for (s, v) in sum.iter_mut().zip(&px[i..i + 3]) {
                *s += *v as u32;
            }
            count += 1;
        }
    }
    sum.map(|s| (s / count.max(1)) as u8)
}

#[cfg(test)]
mod tests {
    use super::average;

    #[test]
    fn average_stays_inside_the_picture() {
        let px: Vec<u8> = (0..20 * 20)
            .flat_map(|i| if i % 2 == 0 { [0, 100, 50, 255] } else { [20, 120, 50, 255] })
            .collect();
        for (x, y) in [(0, 0), (10, 10), (19, 19), (20, 20)] {
            let [r, g, b] = average(&px, 20, 20, x, y);
            assert!((8..=12).contains(&r) && (108..=112).contains(&g) && b == 50, "{r} {g} {b}");
        }
    }
}
