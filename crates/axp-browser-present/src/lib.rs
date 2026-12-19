//! On-demand presentation state, damage merging, and bounded latest-frame
//! backpressure queue shared by local viewers and remote compositors.

mod error;
mod surface;

pub use error::PresentError;
pub use surface::{
    DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, LatestFrameQueue,
    MAX_IN_FLIGHT_FRAMES, PendingFrame, PresentationMode,
};
