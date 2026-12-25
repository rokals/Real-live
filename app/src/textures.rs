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
