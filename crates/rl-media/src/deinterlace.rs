use ffmpeg_next::format::Pixel;
use ffmpeg_next::{Error, Rational, ffi, filter, frame};

/// Transforme chaque image entrelacée en deux images complètes : du 1080i50
/// devient du vrai 50 images par seconde, sans peigne ni perte de fluidité.
pub(crate) struct Deinterlacer {
    graph: filter::Graph,
    key: Key,
    /// Unité des horodatages en sortie, en secondes.
    unit: f64,
}

/// Format, largeur, hauteur, espace couleur, plage.
type Key = (Pixel, u32, u32, i32, i32);

fn key(f: &frame::Video) -> Key {
    // SAFETY: lecture de champs d'une image valide.
    let (space, range) = unsafe { ((*f.as_ptr()).colorspace as i32, (*f.as_ptr()).color_range as i32) };
    (f.format(), f.width(), f.height(), space, range)
}

#[allow(clippy::unnecessary_cast)] // Le type de la constante change selon le système.
pub(crate) fn is_interlaced(f: &frame::Video) -> bool {
    // SAFETY: lecture d'un champ d'une image valide.
    unsafe { (*f.as_ptr()).flags & ffi::AV_FRAME_FLAG_INTERLACED as std::ffi::c_int != 0 }
}

impl Deinterlacer {
    pub fn new(sample: &frame::Video, time_base: Rational) -> Result<Self, Error> {
        let key = key(sample);
        let mut graph = filter::Graph::new();
        let mut args = format!(
            "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect=1/1",
            key.1,
            key.2,
            ffi::AVPixelFormat::from(key.0) as i32,
            time_base.numerator(),
            time_base.denominator()
        );
        // Depuis FFmpeg 7, une couleur non annoncée est « corrigée » en route :
        // les teintes seraient faussées.
        if filter::version() >> 16 >= 10 {
            args += &format!(":colorspace={}:range={}", key.3, key.4);
        }
        let find = |name| filter::find(name).ok_or(Error::FilterNotFound);
        graph.add(&find("buffer")?, "in", &args)?;
        graph.add(&find("buffersink")?, "out", "")?;
        // `deint=interlaced` : une image progressive au milieu passe intacte.
        graph.output("in", 0)?.input("out", 0)?.parse("bwdif=mode=send_field:deint=interlaced")?;
        graph.validate()?;
        let unit = f64::from(graph.get("out").ok_or(Error::Bug)?.sink().time_base());
        Ok(Self { graph, key, unit })
    }

    pub fn fits(&self, f: &frame::Video) -> bool {
        self.key == key(f)
    }

    /// Images prêtes, chacune avec son instant en secondes. Le filtre a besoin
    /// de l'image suivante : il a toujours une image de retard.
    pub fn feed(&mut self, frame: &frame::Video) -> Result<Vec<(frame::Video, f64)>, Error> {
        self.graph.get("in").ok_or(Error::Bug)?.source().add(frame)?;
        Ok(self.drain())
    }

    pub fn finish(&mut self) -> Vec<(frame::Video, f64)> {
        if let Some(mut c) = self.graph.get("in") {
            let _ = c.source().flush();
        }
        self.drain()
    }

    fn drain(&mut self) -> Vec<(frame::Video, f64)> {
        let mut out = Vec::new();
        let Some(mut sink) = self.graph.get("out") else { return out };
        loop {
            let mut f = frame::Video::empty();
            if sink.sink().frame(&mut f).is_err() {
                return out;
            }
            let time = f.pts().unwrap_or(0) as f64 * self.unit;
            out.push((f, time));
        }
    }
}
