//! GPU-free SVG 2 display list presentation surface and bounded JSON transport helper.

use axp_browser_proto::SvgDisplayList;
use serde::{Deserialize, Serialize};

use crate::error::PresentError;

/// Maximum number of draw commands permitted inside a transported [`SvgDisplayListSurface`].
pub const MAX_SVG_SURFACE_COMMANDS: usize = 65_536;

/// Maximum serialized byte size permitted for a transported [`SvgDisplayListSurface`].
pub const MAX_SVG_SURFACE_BYTES: usize = 8 * 1024 * 1024;

/// GPU-free presentation surface carrying an [`SvgDisplayList`] across frame boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgDisplayListSurface {
    /// Monotonic frame identifier assigned by the producer.
    pub frame_id: u64,
    /// Target surface width in physical pixels.
    pub width: u32,
    /// Target surface height in physical pixels.
    pub height: u32,
    /// Vector display list payload emitted by the renderer core.
    pub display_list: SvgDisplayList,
}

impl SvgDisplayListSurface {
    /// Construct a validated [`SvgDisplayListSurface`] enforcing command-count limits.
    pub fn new(
        frame_id: u64,
        width: u32,
        height: u32,
        display_list: SvgDisplayList,
    ) -> Result<Self, PresentError> {
        if width == 0 || height == 0 {
            return Err(PresentError::CanvasBudgetExceeded {
                width,
                height,
                bytes: 0,
                reason: "SVG surface dimensions must be non-zero",
            });
        }
        if display_list.commands.len() > MAX_SVG_SURFACE_COMMANDS {
            return Err(PresentError::Ipc(format!(
                "SVG command count {} exceeds MAX_SVG_SURFACE_COMMANDS ({MAX_SVG_SURFACE_COMMANDS})",
                display_list.commands.len()
            )));
        }
        Ok(Self {
            frame_id,
            width,
            height,
            display_list,
        })
    }

    /// Return the number of commands in the carried display list.
    #[must_use]
    pub fn command_count(&self) -> usize {
        self.display_list.commands.len()
    }

    /// Return `true` when the display list contains zero draw commands.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.display_list.commands.is_empty()
    }

    /// Serialize this surface to bounded JSON bytes for cross-process or frame transport.
    pub fn encode_json(&self) -> Result<Vec<u8>, PresentError> {
        let bytes = serde_json::to_vec(self)
            .map_err(|e| PresentError::Ipc(format!("SVG surface encode failed: {e}")))?;
        if bytes.len() > MAX_SVG_SURFACE_BYTES {
            return Err(PresentError::Ipc(format!(
                "SVG surface byte size {} exceeds MAX_SVG_SURFACE_BYTES ({MAX_SVG_SURFACE_BYTES})",
                bytes.len()
            )));
        }
        Ok(bytes)
    }

    /// Deserialize and validate an [`SvgDisplayListSurface`] from bounded JSON bytes.
    pub fn decode_json(bytes: &[u8]) -> Result<Self, PresentError> {
        if bytes.len() > MAX_SVG_SURFACE_BYTES {
            return Err(PresentError::Ipc(format!(
                "SVG surface byte size {} exceeds MAX_SVG_SURFACE_BYTES ({MAX_SVG_SURFACE_BYTES})",
                bytes.len()
            )));
        }
        let surface: Self = serde_json::from_slice(bytes)
            .map_err(|e| PresentError::Ipc(format!("SVG surface decode failed: {e}")))?;
        Self::new(
            surface.frame_id,
            surface.width,
            surface.height,
            surface.display_list,
        )
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_proto::{SvgDrawCmd, SvgPaint, SvgStyle, SvgTransform};

    use super::*;

    #[test]
    fn round_trips_svg_display_list_surface() {
        let list = SvgDisplayList {
            width: 100.0,
            height: 50.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![SvgDrawCmd::Rect {
                x: 10.0,
                y: 5.0,
                width: 40.0,
                height: 20.0,
                rx: 2.0,
                ry: 2.0,
                style: SvgStyle {
                    fill: SvgPaint::Solid([12, 34, 56, 255]),
                    ..Default::default()
                },
            }],
        };
        let surface = SvgDisplayListSurface::new(7, 100, 50, list).expect("valid surface");
        assert_eq!(surface.command_count(), 1);
        assert!(!surface.is_empty());

        let encoded = surface.encode_json().expect("encode");
        let decoded = SvgDisplayListSurface::decode_json(&encoded).expect("decode");
        assert_eq!(decoded, surface);
    }

    #[test]
    fn rejects_zero_dimensions() {
        assert!(SvgDisplayListSurface::new(1, 0, 10, SvgDisplayList::default()).is_err());
        assert!(SvgDisplayListSurface::new(1, 10, 0, SvgDisplayList::default()).is_err());
    }
}
