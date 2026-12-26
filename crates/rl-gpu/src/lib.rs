//! Compositeur GPU : conversion YUV → RVB, mise à l'échelle et empilement des
//! calques, le tout sur la carte graphique.

mod compositor;
mod headless;
mod readback;
mod source;

pub use compositor::{Adjust, Compositor, Draw, Fill, Frame, Key, Rect, Target, fit};
pub use headless::{headless_device, read_rgba};
pub use readback::{Picture, Readback, nv12_size};
pub use source::{Matrix, PixelLayout, Plane, SourceTexture, VideoImage};
