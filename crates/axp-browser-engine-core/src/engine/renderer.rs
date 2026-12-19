//! `CoreRenderer` frame management, script evaluation, observation, and capture.

use std::collections::HashMap;

use axp_browser_ipc::{RendererToHost, WireObservation};

use crate::css::{StyleMap, compute_styles};
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::images::DecodedImageCache;
use crate::js::{JsLimits, JsRunOutcome, eval_script_on_dom_with_partial};
use crate::layout::{LayoutTree, compute_layout};
use crate::project::{find_wire_refs_with_layout, project_snapshot_with_layout};
use crate::raster::{PaintContext, render_rgba_with_resources};
use crate::subresource::{CompletedSubresource, SubresourceBuffer};

use super::frame_state::{FrameState, ImeTraceEvent, build_document_state, record_ime_cancel};

/// Core HTML5/DOM renderer serving host commands over `FramedTransport`.
pub struct CoreRenderer {
    pub(super) frames: HashMap<u64, FrameState>,
    next_frame_id: u64,
    next_origin_id: u64,
    pub(super) live_control_generation: u64,
    pub(super) subresources: SubresourceBuffer,
    font_bytes: Option<Vec<u8>>,
    #[cfg(target_os = "linux")]
    font_slab: Option<axp_browser_ipc::SharedFontSlab>,
    pub(super) image_cache: DecodedImageCache,
}

impl Default for CoreRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreRenderer {
    /// Create a new socket-free `CoreRenderer`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            frames: HashMap::new(),
            next_frame_id: 0,
            next_origin_id: 0,
            live_control_generation: 0,
            subresources: SubresourceBuffer::default(),
            font_bytes: None,
            #[cfg(target_os = "linux")]
            font_slab: None,
            image_cache: DecodedImageCache::default(),
        }
    }

    /// Attach raw TrueType/OpenType font bytes used by software rasterization during capture.
    pub fn set_font_bytes(&mut self, bytes: Vec<u8>) {
        self.font_bytes = Some(bytes);
    }

    /// Attach a sealed Linux [`axp_browser_ipc::SharedFontSlab`] used during capture.
    #[cfg(target_os = "linux")]
    pub fn set_font_slab(&mut self, slab: axp_browser_ipc::SharedFontSlab) {
        self.font_slab = Some(slab);
    }

    /// Resolve active font bytes for an optional CSS font family, weight, and italic style.
    ///
    /// On Linux, queries the attached `SharedFontSlab` for `(family, weight, italic)` when
    /// `family` is provided, falling back to slot `0` of the slab or raw `font_bytes`.
    #[must_use]
    pub fn active_font_for_style(
        &self,
        family: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Option<&[u8]> {
        #[cfg(target_os = "linux")]
        if let Some(slab) = self.font_slab.as_ref() {
            if let Some(name) = family
                && let Some(bytes) = slab.find_font(name, weight, italic)
            {
                return Some(bytes);
            }
            if let Some(bytes) = slab.font_bytes(0) {
                return Some(bytes);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (family, weight, italic);
        self.font_bytes.as_deref()
    }

    /// Resolve active font bytes for an optional CSS font family.
    ///
    /// Delegates to [`Self::active_font_for_style`] with normal weight (`400`) and
    /// non-italic style (`false`).
    #[must_use]
    pub fn active_font_for_family(&self, family: Option<&str>) -> Option<&[u8]> {
        self.active_font_for_style(family, 400, false)
    }

    /// Return a reference to the renderer's decoded image cache.
    #[must_use]
    pub fn image_cache(&self) -> &DecodedImageCache {
        &self.image_cache
    }

    /// Return the current live control generation enforced by the renderer.
    #[must_use]
    pub fn live_control_generation(&self) -> u64 {
        self.live_control_generation
    }

    /// Return the number of currently active frames retained by the renderer.
    #[must_use]
    pub fn active_frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Return a reference to the active `SlabDom` for `frame_id`.
    #[must_use]
    pub fn dom(&self, frame_id: u64) -> Option<&SlabDom> {
        self.frames.get(&frame_id).map(|f| &f.dom)
    }

    /// Return a reference to the computed `StyleMap` for `frame_id`.
    #[must_use]
    pub fn styles(&self, frame_id: u64) -> Option<&StyleMap> {
        self.frames.get(&frame_id).map(|f| &f.styles)
    }

    /// Return a reference to the computed `LayoutTree` for `frame_id`.
    #[must_use]
    pub fn layout(&self, frame_id: u64) -> Option<&LayoutTree> {
        self.frames.get(&frame_id).map(|f| &f.layout)
    }

    /// Return recorded IME trace events for `frame_id`.
    #[must_use]
    pub fn ime_events(&self, frame_id: u64) -> Option<&[ImeTraceEvent]> {
        self.frames.get(&frame_id).map(|f| f.ime_events.as_slice())
    }

    /// Return whether the most recent IME composition on `frame_id` was cancelled.
    #[must_use]
    pub fn ime_cancelled(&self, frame_id: u64) -> Option<bool> {
        self.frames.get(&frame_id).map(|f| f.ime_cancelled)
    }

    /// Record a cancelled IME composition on `frame_id`.
    pub fn cancel_ime(&mut self, frame_id: u64) -> Result<(), CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        record_ime_cancel(frame);
        Ok(())
    }

    /// Return the most recent inline script error recorded during navigation for `frame_id`.
    #[must_use]
    pub fn last_script_error(&self, frame_id: u64) -> Option<&str> {
        self.frames
            .get(&frame_id)
            .and_then(|f| f.last_script_error.as_deref())
    }

    /// Evaluate a JavaScript snippet against `frame_id` and refresh styles and layout on mutation.
    pub fn eval_script(
        &mut self,
        frame_id: u64,
        source: &str,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let (outcome, err) = eval_script_on_dom_with_partial(
            &mut frame.dom,
            source,
            Some(frame.url.as_str()),
            JsLimits::default(),
        );
        if let Some((x, y)) = outcome.scroll_to {
            frame.viewport.scroll_x = x.max(0.0);
            frame.viewport.scroll_y = y.max(0.0);
        }
        if outcome.dom_mutated || outcome.scroll_to.is_some() {
            frame.styles = compute_styles(&frame.dom);
            frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
            frame.cursor = frame.cursor.saturating_add(1);
        }
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
            return Err(error);
        }
        Ok(outcome)
    }

    pub(super) fn open_url(
        &mut self,
        tab_id: u64,
        url: &str,
        html: Option<&str>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        self.subresources.clear();
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(url, html);
        self.next_frame_id = self.next_frame_id.saturating_add(1);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let frame_id = self.next_frame_id;
        let origin_id = self.next_origin_id;
        let frame = FrameState {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_owned(),
            mutation_seq: 1,
            cursor: 1,
            dom,
            styles,
            layout,
            viewport,
            ime_events: Vec::new(),
            ime_seq: 0,
            ime_cancelled: false,
            last_script_error,
        };
        self.frames.insert(frame_id, frame);
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_owned(),
        })
    }

    pub(super) fn navigate(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
        html: Option<&str>,
    ) -> Result<RendererToHost, CoreEngineError> {
        if !self.frames.contains_key(&frame_id) {
            return Err(CoreEngineError::UnknownFrame(frame_id));
        }
        let html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        self.subresources.clear();
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(url, html);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let origin_id = self.next_origin_id;
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.tab_id = tab_id;
        frame.origin_id = origin_id;
        frame.document_epoch = frame.document_epoch.saturating_add(1);
        frame.url = url.to_owned();
        frame.mutation_seq = 1;
        frame.cursor = frame.cursor.saturating_add(1);
        frame.dom = dom;
        frame.styles = styles;
        frame.layout = layout;
        frame.viewport = viewport;
        frame.ime_events.clear();
        frame.ime_seq = 0;
        frame.ime_cancelled = false;
        frame.last_script_error = last_script_error;
        Ok(RendererToHost::Navigated {
            tab_id: frame.tab_id,
            frame_id: frame.frame_id,
            origin_id: frame.origin_id,
            document_epoch: frame.document_epoch,
            url: frame.url.clone(),
        })
    }

    pub(super) fn watermark(&self, frame_id: u64) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        Ok(RendererToHost::Watermark {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
        })
    }

    pub(super) fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if since_cursor == Some(frame.cursor) {
            return Ok(RendererToHost::Observation(WireObservation::Unchanged {
                frame_id: frame.frame_id,
                cursor: frame.cursor,
                mutation_seq: frame.mutation_seq,
            }));
        }
        let patch = project_snapshot_with_layout(
            &frame.dom,
            &frame.layout,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            frame.cursor,
            frame.mutation_seq,
            max_nodes,
        );
        Ok(RendererToHost::Observation(WireObservation::Patch(patch)))
    }

    pub(super) fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let matches = find_wire_refs_with_layout(
            &frame.dom,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            query,
            limit,
        );
        Ok(RendererToHost::FindResult { frame_id, matches })
    }

    pub(super) fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let primary_family = primary_document_font_family(&frame.dom);
        let paint_ctx = PaintContext {
            font_bytes: self.active_font_for_family(primary_family.as_deref()),
            images: Some(&self.image_cache),
        };
        let raster = render_rgba_with_resources(
            &frame.dom,
            &frame.layout,
            &frame.styles,
            &paint_ctx,
            max_width,
            max_height,
        )?;
        Ok(RendererToHost::CaptureFrame {
            width: raster.width,
            height: raster.height,
            rgba: raster.rgba,
        })
    }

    pub(super) fn handle_subresource_chunk(
        &mut self,
        stream_id: u64,
        seq: u32,
        bytes: Vec<u8>,
        eof: bool,
    ) -> RendererToHost {
        let reply = self.subresources.append_chunk(stream_id, seq, bytes, eof);
        if eof && let Some(completed) = self.subresources.take_completed(stream_id) {
            self.ingest_completed_subresource(completed);
        }
        reply
    }

    fn ingest_completed_subresource(&mut self, completed: CompletedSubresource) {
        if !(200..300).contains(&completed.status) {
            return;
        }
        let is_image = completed.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                && value.trim().to_ascii_lowercase().starts_with("image/")
        });
        if !is_image {
            return;
        }
        let key = completed
            .headers
            .iter()
            .find_map(|(name, value)| {
                let is_url_hdr = name.eq_ignore_ascii_case("x-axp-url")
                    || name.eq_ignore_ascii_case("content-location")
                    || name.eq_ignore_ascii_case("location");
                let trimmed = value.trim();
                (is_url_hdr && !trimmed.is_empty()).then(|| trimmed.to_owned())
            })
            .unwrap_or_else(|| format!("stream:{}", completed.stream_id));
        let _ = self.image_cache.insert_or_decode(key, &completed.body);
    }
}

fn primary_document_font_family(dom: &SlabDom) -> Option<String> {
    element_inline_font_family(dom, "body")
        .or_else(|| stylesheet_font_family(dom, "body"))
        .or_else(|| element_inline_font_family(dom, "html"))
        .or_else(|| stylesheet_font_family(dom, "html"))
        .or_else(|| stylesheet_font_family(dom, ":root"))
}

fn element_inline_font_family(dom: &SlabDom, tag: &str) -> Option<String> {
    dom.iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .and_then(|slot| slot.attr("style"))
        .and_then(extract_font_family_decl)
}

fn stylesheet_font_family(dom: &SlabDom, target_selector: &str) -> Option<String> {
    let mut found = None;
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            continue;
        }
        let css = dom.text_content(slot.slot_index);
        if let Some(fam) = extract_rule_font_family(&css, target_selector) {
            found = Some(fam);
        }
    }
    found
}

fn extract_rule_font_family(css: &str, target_selector: &str) -> Option<String> {
    let mut found = None;
    let mut rest = css;
    while let Some((prelude, after_open)) = rest.split_once('{') {
        let Some((body, after_close)) = after_open.split_once('}') else {
            break;
        };
        rest = after_close;
        let matches_target = prelude
            .split(',')
            .any(|sel| sel.trim().eq_ignore_ascii_case(target_selector));
        if matches_target && let Some(fam) = extract_font_family_decl(body) {
            found = Some(fam);
        }
    }
    found
}

fn extract_font_family_decl(decls: &str) -> Option<String> {
    let mut found = None;
    for decl in decls.split(';') {
        let Some((prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        if !prop.trim().eq_ignore_ascii_case("font-family") {
            continue;
        }
        if let Some(family) = parse_primary_font_family(raw_val) {
            found = Some(family);
        }
    }
    found
}

fn parse_primary_font_family(raw_val: &str) -> Option<String> {
    let without_important = strip_css_important(raw_val.trim());
    let first = without_important.split(',').next()?.trim();
    let unquoted = first
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| first.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(first)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn strip_css_important(value: &str) -> &str {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
    {
        return before.trim_end();
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_font_for_family_falls_back_to_font_bytes() {
        let mut renderer = CoreRenderer::new();
        assert_eq!(renderer.active_font_for_family(None), None);
        assert_eq!(renderer.active_font_for_family(Some("DejaVu Sans")), None);
        assert_eq!(
            renderer.active_font_for_style(Some("DejaVu Sans"), 700, true),
            None
        );

        renderer.set_font_bytes(b"RAW-FONT".to_vec());
        assert_eq!(
            renderer.active_font_for_family(None),
            Some(b"RAW-FONT".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_family(Some("DejaVu Sans")),
            Some(b"RAW-FONT".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_style(Some("DejaVu Sans"), 700, true),
            Some(b"RAW-FONT".as_slice())
        );
    }

    #[test]
    fn primary_document_font_family_extracts_from_inline_and_stylesheet() {
        use crate::dom::parse_html_chunked;

        let inline_dom = parse_html_chunked(
            r#"<!doctype html><html><body style="color: black; font-family: 'Liberation Sans', sans-serif !important;">hi</body></html>"#,
        );
        assert_eq!(
            primary_document_font_family(&inline_dom).as_deref(),
            Some("Liberation Sans")
        );

        let style_dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>body { font-family: "DejaVu Sans", sans-serif; }</style></head><body>hi</body></html>"#,
        );
        assert_eq!(
            primary_document_font_family(&style_dom).as_deref(),
            Some("DejaVu Sans")
        );

        let html_dom = parse_html_chunked(
            r#"<!doctype html><html style="font-family: Noto Sans;"><body>hi</body></html>"#,
        );
        assert_eq!(
            primary_document_font_family(&html_dom).as_deref(),
            Some("Noto Sans")
        );

        let plain_dom = parse_html_chunked("<!doctype html><html><body>hi</body></html>");
        assert_eq!(primary_document_font_family(&plain_dom), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn active_font_for_family_matches_slab_family_and_falls_back_to_slot_zero() {
        use axp_browser_ipc::{SharedFontSlab, SharedFontSlabBuilder};

        let mut builder = SharedFontSlabBuilder::new();
        builder
            .add_font("DejaVu Sans", 400, false, b"DEJAVU-BYTES")
            .expect("add DejaVu Sans");
        builder
            .add_font("DejaVu Sans", 700, false, b"DEJAVU-BOLD-BYTES")
            .expect("add DejaVu Sans bold");
        builder
            .add_font("DejaVu Sans", 400, true, b"DEJAVU-ITALIC-BYTES")
            .expect("add DejaVu Sans italic");
        builder
            .add_font("Liberation Sans", 400, false, b"LIBERATION-BYTES")
            .expect("add Liberation Sans");
        let fd = builder.seal_to_memfd().expect("seal font slab");
        let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

        let mut renderer = CoreRenderer::new();
        renderer.set_font_slab(slab);

        assert_eq!(
            renderer.active_font_for_family(Some("Liberation Sans")),
            Some(b"LIBERATION-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_family(Some("liberation sans")),
            Some(b"LIBERATION-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_style(Some("DejaVu Sans"), 700, false),
            Some(b"DEJAVU-BOLD-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_style(Some("DejaVu Sans"), 400, true),
            Some(b"DEJAVU-ITALIC-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_style(Some("DejaVu Sans"), 900, true),
            Some(b"DEJAVU-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_family(Some("Missing Family")),
            Some(b"DEJAVU-BYTES".as_slice())
        );
        assert_eq!(
            renderer.active_font_for_family(None),
            Some(b"DEJAVU-BYTES".as_slice())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_resolves_requested_font_family_from_shared_font_slab() {
        use axp_browser_ipc::{SharedFontSlab, SharedFontSlabBuilder};

        let system_font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").ok();
        let mut builder = SharedFontSlabBuilder::new();
        builder
            .add_font("Fallback Invalid", 400, false, b"NOT-A-VALID-TTF")
            .expect("add invalid slot 0");
        builder
            .add_font(
                "DejaVu Sans",
                400,
                false,
                system_font.as_deref().unwrap_or(b"PLACEHOLDER-TTF"),
            )
            .expect("add DejaVu Sans slot 1");
        let fd = builder.seal_to_memfd().expect("seal font slab");
        let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

        let mut renderer = CoreRenderer::new();
        renderer.set_font_slab(slab);

        let matched_html = r#"<!doctype html><html><head><style>
            #heading { position: absolute; left: 20px; top: 20px; width: 200px; height: 60px; font-size: 32px; color: rgb(0, 0, 0); }
        </style></head><body style="font-family: 'DejaVu Sans', sans-serif;">
            <div id="heading">HELLO</div>
        </body></html>"#;
        let RendererToHost::Navigated {
            frame_id: matched_id,
            ..
        } = renderer
            .open_url(1, "https://example.test/matched", Some(matched_html))
            .expect("open matched doc")
        else {
            panic!("expected Navigated");
        };

        let RendererToHost::CaptureFrame {
            width,
            height,
            rgba: matched_rgba,
        } = renderer
            .capture(matched_id, 640, 360)
            .expect("capture matched doc")
        else {
            panic!("expected CaptureFrame");
        };
        assert_eq!((width, height), (640, 360));
        assert_eq!(matched_rgba.len(), (640 * 360 * 4) as usize);

        let fallback_html = r#"<!doctype html><html><head><style>
            #heading { position: absolute; left: 20px; top: 20px; width: 200px; height: 60px; font-size: 32px; color: rgb(0, 0, 0); }
        </style></head><body style="font-family: 'Unknown Family';">
            <div id="heading">HELLO</div>
        </body></html>"#;
        let RendererToHost::Navigated {
            frame_id: fallback_id,
            ..
        } = renderer
            .open_url(2, "https://example.test/fallback", Some(fallback_html))
            .expect("open fallback doc")
        else {
            panic!("expected Navigated");
        };

        let RendererToHost::CaptureFrame {
            rgba: fallback_rgba,
            ..
        } = renderer
            .capture(fallback_id, 640, 360)
            .expect("capture fallback doc")
        else {
            panic!("expected CaptureFrame");
        };

        if system_font.is_some() {
            let count_dark = |rgba: &[u8]| -> usize {
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
                    .count()
            };
            assert!(
                count_dark(&matched_rgba) > 0,
                "expected glyph pixels when capture resolves requested DejaVu Sans from slot 1"
            );
            assert_eq!(
                count_dark(&fallback_rgba),
                0,
                "expected no glyph pixels when capture falls back to invalid slot 0"
            );
        }
    }
}
