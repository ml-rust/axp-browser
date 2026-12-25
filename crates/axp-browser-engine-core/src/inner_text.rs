//! HTML `innerText` / visible-text extraction over [`SlabDom`].

use crate::css::{Display, StyleMap, Visibility, WhiteSpace};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

const MAX_VISITED_NODES: usize = 65_536;

/// Extract rendered visible text (`innerText` semantics) for `slot_index`.
///
/// When `styles` is provided, elements with computed `display: none` or
/// `visibility: hidden` are excluded and CSS `display` / `white-space` values
/// govern block boundaries and whitespace collapsing.
#[must_use]
pub fn extract_inner_text(dom: &SlabDom, slot_index: u32, styles: Option<&StyleMap>) -> String {
    let mut state = WalkState {
        writer: InnerTextWriter::new(),
        stack: vec![Frame::Enter {
            idx: slot_index,
            in_flex_or_grid: (false, false),
        }],
        pre_depth: 0,
    };
    let mut visited = 0usize;

    while let Some(frame) = state.stack.pop() {
        match frame {
            Frame::Enter {
                idx,
                in_flex_or_grid,
            } => {
                if visited >= MAX_VISITED_NODES {
                    break;
                }
                let Some(slot) = dom.get(idx) else {
                    continue;
                };
                visited = visited.saturating_add(1);
                if is_skipped_node(slot, idx, styles) {
                    continue;
                }
                let node_hidden = styles
                    .and_then(|map| map.get(&idx))
                    .is_some_and(|s| s.visibility == Visibility::Hidden);
                match &slot.kind {
                    NodeKind::Text(text) => {
                        let parent_hidden = in_flex_or_grid.1;
                        if parent_hidden {
                            continue;
                        }
                        if in_flex_or_grid.0 {
                            state.writer.inline_item_boundary();
                        }
                        state.writer.write_text(text, state.pre_depth > 0);
                        if in_flex_or_grid.0 {
                            state.writer.inline_item_boundary();
                        }
                    }
                    NodeKind::Comment(_) => {}
                    NodeKind::Document | NodeKind::ShadowRoot(_) => {
                        for &child in slot.children.iter().rev() {
                            state.stack.push(Frame::Enter {
                                idx: child,
                                in_flex_or_grid: (false, in_flex_or_grid.1),
                            });
                        }
                    }
                    NodeKind::Element { tag } => {
                        state.enter_element(idx, slot, tag, styles, node_hidden, in_flex_or_grid.0);
                    }
                }
            }
            Frame::Exit {
                is_block,
                is_table_cell,
                in_flex_or_grid,
                decrement_pre,
            } => {
                if decrement_pre {
                    state.pre_depth = state.pre_depth.saturating_sub(1);
                }
                if is_table_cell {
                    state.writer.table_cell_boundary();
                } else if is_block {
                    state.writer.block_boundary();
                } else if in_flex_or_grid {
                    state.writer.inline_item_boundary();
                }
            }
        }
    }

    state.writer.finish()
}

struct WalkState {
    writer: InnerTextWriter,
    stack: Vec<Frame>,
    pre_depth: usize,
}

impl WalkState {
    fn enter_element(
        &mut self,
        idx: u32,
        slot: &NodeSlot,
        tag: &str,
        styles: Option<&StyleMap>,
        node_hidden: bool,
        parent_in_flex_or_grid: bool,
    ) {
        if tag.eq_ignore_ascii_case("br") {
            if !node_hidden {
                self.writer.break_line();
            }
            return;
        }
        let style = styles.and_then(|map| map.get(&idx));
        let (is_block, is_table_cell, is_flex_or_grid) =
            classify_element_display(tag, style.map(|s| s.display));
        let is_pre = is_pre_element(tag, style.map(|s| s.white_space));

        if is_block {
            self.writer.block_boundary();
        } else if parent_in_flex_or_grid {
            self.writer.inline_item_boundary();
        }

        if is_pre {
            self.pre_depth = self.pre_depth.saturating_add(1);
        }

        self.stack.push(Frame::Exit {
            is_block,
            is_table_cell,
            in_flex_or_grid: parent_in_flex_or_grid,
            decrement_pre: is_pre,
        });
        for &child in slot.children.iter().rev() {
            self.stack.push(Frame::Enter {
                idx: child,
                in_flex_or_grid: (is_flex_or_grid, node_hidden),
            });
        }
    }
}

impl SlabDom {
    /// Extract rendered visible text (`innerText` semantics) without computed styles.
    #[must_use]
    pub fn inner_text(&self, slot_index: u32) -> String {
        extract_inner_text(self, slot_index, None)
    }

    /// Extract rendered visible text (`innerText` semantics) using computed `styles`.
    #[must_use]
    pub fn inner_text_with_styles(&self, slot_index: u32, styles: &StyleMap) -> String {
        extract_inner_text(self, slot_index, Some(styles))
    }
}

enum Frame {
    Enter {
        idx: u32,
        in_flex_or_grid: (bool, bool),
    },
    Exit {
        is_block: bool,
        is_table_cell: bool,
        in_flex_or_grid: bool,
        decrement_pre: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingSep {
    None,
    Space,
    Tab,
    Newline,
}

struct InnerTextWriter {
    out: String,
    pending_sep: PendingSep,
}

impl InnerTextWriter {
    fn new() -> Self {
        Self {
            out: String::new(),
            pending_sep: PendingSep::None,
        }
    }

    fn flush_sep(&mut self) {
        if self.out.is_empty() {
            self.pending_sep = PendingSep::None;
            return;
        }
        match self.pending_sep {
            PendingSep::None => {}
            PendingSep::Space => self.out.push(' '),
            PendingSep::Tab => self.out.push('\t'),
            PendingSep::Newline => self.out.push('\n'),
        }
        self.pending_sep = PendingSep::None;
    }

    fn write_text(&mut self, text: &str, preserve_ws: bool) {
        if preserve_ws {
            if !text.is_empty() {
                self.flush_sep();
                self.out.push_str(text);
            }
            return;
        }
        for ch in text.chars() {
            if is_html_ascii_whitespace(ch) {
                if !self.out.is_empty() && self.pending_sep == PendingSep::None {
                    self.pending_sep = PendingSep::Space;
                }
            } else {
                self.flush_sep();
                self.out.push(ch);
            }
        }
    }

    fn break_line(&mut self) {
        if self.out.is_empty() {
            return;
        }
        if self.pending_sep == PendingSep::Newline {
            self.out.push('\n');
        } else {
            self.pending_sep = PendingSep::Newline;
        }
    }

    fn block_boundary(&mut self) {
        if !self.out.is_empty() {
            self.pending_sep = PendingSep::Newline;
        }
    }

    fn table_cell_boundary(&mut self) {
        if !self.out.is_empty() && self.pending_sep != PendingSep::Newline {
            self.pending_sep = PendingSep::Tab;
        }
    }

    fn inline_item_boundary(&mut self) {
        if !self.out.is_empty() && self.pending_sep == PendingSep::None {
            self.pending_sep = PendingSep::Space;
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

fn is_html_ascii_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{000c}')
}

fn is_skipped_node(slot: &NodeSlot, idx: u32, styles: Option<&StyleMap>) -> bool {
    if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
        return true;
    }
    if let NodeKind::Element { tag } = &slot.kind {
        if is_non_rendered_tag(tag) || slot.attr("hidden").is_some() {
            return true;
        }
        if let Some(style) = styles.and_then(|map| map.get(&idx))
            && style.display == Display::None
        {
            return true;
        }
    }
    false
}

fn is_non_rendered_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("template")
        || tag.eq_ignore_ascii_case("head")
        || tag.eq_ignore_ascii_case("title")
        || tag.eq_ignore_ascii_case("meta")
        || tag.eq_ignore_ascii_case("link")
}

fn is_pre_element(tag: &str, white_space: Option<WhiteSpace>) -> bool {
    if let Some(ws) = white_space {
        return matches!(ws, WhiteSpace::Pre | WhiteSpace::PreWrap);
    }
    tag.eq_ignore_ascii_case("pre")
}

fn classify_element_display(tag: &str, computed: Option<Display>) -> (bool, bool, bool) {
    if let Some(display) = computed {
        return match display {
            Display::Flex | Display::Grid => (true, false, true),
            Display::Block | Display::Table | Display::TableRow => (true, false, false),
            Display::TableCell => (false, true, false),
            Display::Inline | Display::None => (false, false, false),
        };
    }
    if tag.eq_ignore_ascii_case("td") || tag.eq_ignore_ascii_case("th") {
        (false, true, false)
    } else if is_block_tag(tag) {
        (true, false, false)
    } else {
        (false, false, false)
    }
}

fn is_block_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "div"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "ul"
            | "ol"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "aside"
            | "blockquote"
            | "pre"
            | "table"
            | "tr"
            | "thead"
            | "tbody"
            | "tfoot"
            | "caption"
            | "dl"
            | "dt"
            | "dd"
            | "figure"
            | "figcaption"
            | "form"
            | "fieldset"
            | "hr"
            | "details"
            | "summary"
            | "address"
            | "dialog"
            | "center"
            | "hgroup"
            | "menu"
            | "body"
            | "html"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;

    fn parse_body(html: &str) -> (SlabDom, u32) {
        let dom = crate::dom::parse_html_chunked(html);
        let body = dom
            .iter_slots()
            .find(|s| s.tag() == Some("body"))
            .map_or_else(|| dom.document_slot(), |s| s.slot_index);
        (dom, body)
    }

    #[test]
    fn separates_words_across_br_and_block_elements() {
        let html = r#"<!doctype html><html><body>
            <div>Swag Labs</div>
            <h4>Accepted usernames are:</h4>
            <div>standard_user<br>locked_out_user<br>problem_user</div>
            <ul><li>animals</li><li>fossils</li><li>landscapes</li></ul>
            <h2>English</h2><span>edit</span>
            <table><tr><td>col1</td><td>col2</td></tr><tr><td>col3</td><td>col4</td></tr></table>
        </body></html>"#;
        let (dom, body) = parse_body(html);
        let text = dom.inner_text(body);
        assert_eq!(
            text,
            "Swag Labs\nAccepted usernames are:\nstandard_user\nlocked_out_user\nproblem_user\nanimals\nfossils\nlandscapes\nEnglish\nedit\ncol1\tcol2\ncol3\tcol4"
        );
    }

    #[test]
    fn excludes_non_rendered_tags_and_hidden_attr() {
        let html = r#"<!doctype html><html>
            <head><title>Hidden Title</title><style>.a{color:red}</style></head>
            <body>
                <script>(function(){ var secret = 1; })();</script>
                <style>body { color: blue; }</style>
                <noscript>You need to enable JavaScript to run this app.</noscript>
                <template><p>Template content</p></template>
                <div hidden>Hidden div text</div>
                <p>Visible <span hidden>nope</span> text</p>
            </body>
        </html>"#;
        let (dom, body) = parse_body(html);
        let text = dom.inner_text(body);
        assert_eq!(text, "Visible text");
        assert!(!text.contains("secret"));
        assert!(!text.contains("blue"));
        assert!(!text.contains("enable JavaScript"));
        assert!(!text.contains("Template content"));
        assert!(!text.contains("Hidden div"));
        assert!(!text.contains("nope"));
    }

    #[test]
    fn respects_computed_display_none_visibility_hidden_and_flex() {
        let html = r##"<!doctype html><html><head><style>
            .gone { display: none; }
            .invis { visibility: hidden; }
            .row { display: flex; }
        </style></head><body>
            <div class="gone">Removed</div>
            <div class="invis">Invisible</div>
            <nav class="row"><a href="#">Home</a><a href="#">Docs</a><a href="#">Examples</a></nav>
        </body></html>"##;
        let (dom, body) = parse_body(html);
        let styles = compute_styles(&dom);
        let text = dom.inner_text_with_styles(body, &styles);
        assert_eq!(text, "Home Docs Examples");
        assert!(!text.contains("Removed"));
        assert!(!text.contains("Invisible"));
    }

    #[test]
    fn preserves_whitespace_inside_pre_and_collapses_inline_spaces() {
        let html = r#"<!doctype html><html><body>
            <div>  hello    world  </div>
            <pre>a  b
c</pre>
        </body></html>"#;
        let (dom, body) = parse_body(html);
        let text = dom.inner_text(body);
        assert_eq!(text, "hello world\na  b\nc");
    }

    #[test]
    fn text_content_remains_unchanged_and_includes_script() {
        let html = r#"<!doctype html><html><body><div>a<script>x</script>b</div></body></html>"#;
        let (dom, body) = parse_body(html);
        assert_eq!(dom.text_content(body), "axb");
        assert_eq!(dom.inner_text(body), "ab");
    }
}
