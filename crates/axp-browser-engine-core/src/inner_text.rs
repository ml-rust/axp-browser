//! HTML `innerText` / visible-text extraction over [`SlabDom`].

use crate::css::{Display, StyleMap, Visibility, WhiteSpace};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

const MAX_VISITED_NODES: usize = 65_536;

/// Extract rendered visible text (`innerText` semantics) for `slot_index`.
///
/// Follows the WHATWG HTML `innerText` collection steps:
/// - Adjacent inline elements join with no inserted separator.
/// - Collapsible ASCII whitespace between inline elements collapses to one space
///   unless `white-space: pre` / `pre-wrap` applies.
/// - Block, flex, and grid boundaries emit collapsible required line break counts
///   (`1` for most blocks and flex/grid items, `2` for `<p>`).
/// - `<br>` emits `\n`.
/// - `<td>` / `<th>` emit `\t` between cells in a row.
/// - `display: none`, `visibility: hidden` (unless overridden by a descendant
///   with `visibility: visible`), `hidden`, and non-rendered elements are skipped.
#[must_use]
pub fn extract_inner_text(dom: &SlabDom, slot_index: u32, styles: Option<&StyleMap>) -> String {
    let mut state = WalkState {
        writer: InnerTextWriter::new(),
        stack: vec![Frame::Enter {
            idx: slot_index,
            in_flex_or_grid: false,
            parent_hidden: false,
        }],
        pre_depth: 0,
    };
    let mut visited = 0usize;

    while let Some(frame) = state.stack.pop() {
        match frame {
            Frame::Enter {
                idx,
                in_flex_or_grid,
                parent_hidden,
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
                let node_hidden = match styles.and_then(|map| map.get(&idx)) {
                    Some(s) => s.visibility == Visibility::Hidden,
                    None => parent_hidden,
                };
                match &slot.kind {
                    NodeKind::Text(text) | NodeKind::CDataSection(text) => {
                        if parent_hidden {
                            continue;
                        }
                        if in_flex_or_grid && has_non_whitespace(text) {
                            state.writer.block_boundary(1);
                        }
                        state.writer.write_text(text, state.pre_depth > 0);
                        if in_flex_or_grid && has_non_whitespace(text) {
                            state.writer.block_boundary(1);
                        }
                    }
                    NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => {}
                    NodeKind::Document | NodeKind::ShadowRoot(_) => {
                        for &child in slot.children.iter().rev() {
                            state.stack.push(Frame::Enter {
                                idx: child,
                                in_flex_or_grid: false,
                                parent_hidden,
                            });
                        }
                    }
                    NodeKind::Element { tag } => {
                        state.enter_element(idx, slot, tag, styles, node_hidden, in_flex_or_grid);
                    }
                }
            }
            Frame::Exit {
                break_count,
                is_table_cell,
                in_flex_or_grid,
                decrement_pre,
                after_ends_with_space,
            } => {
                if decrement_pre {
                    state.pre_depth = state.pre_depth.saturating_sub(1);
                }
                if is_table_cell {
                    state.writer.table_cell_boundary();
                } else if break_count > 0 {
                    state.writer.block_boundary(break_count);
                } else if in_flex_or_grid {
                    state.writer.block_boundary(1);
                } else if after_ends_with_space && state.pre_depth == 0 {
                    state.writer.suppress_next_ws();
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
        let (break_count, is_table_cell, is_flex_or_grid) =
            classify_element_display(tag, style.map(|s| s.display));
        let is_pre = is_pre_element(tag, style.map(|s| s.white_space));

        if break_count > 0 {
            self.writer.block_boundary(break_count);
        } else if parent_in_flex_or_grid {
            self.writer.block_boundary(1);
        }

        if is_pre {
            self.pre_depth = self.pre_depth.saturating_add(1);
        }

        let after_ends_with_space = style.is_some_and(|s| s.after_ends_with_space) && !is_pre;
        self.stack.push(Frame::Exit {
            break_count,
            is_table_cell,
            in_flex_or_grid: parent_in_flex_or_grid,
            decrement_pre: is_pre,
            after_ends_with_space,
        });
        for &child in slot.children.iter().rev() {
            self.stack.push(Frame::Enter {
                idx: child,
                in_flex_or_grid: is_flex_or_grid,
                parent_hidden: node_hidden,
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
        in_flex_or_grid: bool,
        parent_hidden: bool,
    },
    Exit {
        break_count: u8,
        is_table_cell: bool,
        in_flex_or_grid: bool,
        decrement_pre: bool,
        after_ends_with_space: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingSep {
    None,
    Space,
    Tab,
    RequiredNewlines(u8),
}

struct InnerTextWriter {
    out: String,
    pending_sep: PendingSep,
    suppress_next_ws: bool,
}

impl InnerTextWriter {
    fn new() -> Self {
        Self {
            out: String::new(),
            pending_sep: PendingSep::None,
            suppress_next_ws: false,
        }
    }

    fn suppress_next_ws(&mut self) {
        self.suppress_next_ws = true;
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
            PendingSep::RequiredNewlines(count) => {
                for _ in 0..count {
                    self.out.push('\n');
                }
            }
        }
        self.pending_sep = PendingSep::None;
    }

    fn write_text(&mut self, text: &str, preserve_ws: bool) {
        if preserve_ws {
            if !text.is_empty() {
                self.suppress_next_ws = false;
                self.flush_sep();
                self.out.push_str(text);
            }
            return;
        }
        for ch in text.chars() {
            if is_html_ascii_whitespace(ch) {
                if !self.suppress_next_ws
                    && !self.out.is_empty()
                    && self.pending_sep == PendingSep::None
                {
                    self.pending_sep = PendingSep::Space;
                }
            } else {
                self.suppress_next_ws = false;
                self.flush_sep();
                self.out.push(ch);
            }
        }
    }

    fn break_line(&mut self) {
        self.suppress_next_ws = false;
        if self.out.is_empty() {
            return;
        }
        match self.pending_sep {
            PendingSep::RequiredNewlines(count) => {
                for _ in 0..count {
                    self.out.push('\n');
                }
            }
            PendingSep::None | PendingSep::Space | PendingSep::Tab => {}
        }
        self.pending_sep = PendingSep::None;
        self.out.push('\n');
    }

    fn block_boundary(&mut self, count: u8) {
        self.suppress_next_ws = false;
        if self.out.is_empty() || count == 0 {
            return;
        }
        self.pending_sep = match self.pending_sep {
            PendingSep::RequiredNewlines(existing) => {
                PendingSep::RequiredNewlines(existing.max(count))
            }
            PendingSep::None | PendingSep::Space | PendingSep::Tab => {
                PendingSep::RequiredNewlines(count)
            }
        };
    }

    fn table_cell_boundary(&mut self) {
        self.suppress_next_ws = false;
        if !self.out.is_empty() && !matches!(self.pending_sep, PendingSep::RequiredNewlines(_)) {
            self.pending_sep = PendingSep::Tab;
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

fn has_non_whitespace(text: &str) -> bool {
    text.chars().any(|ch| !is_html_ascii_whitespace(ch))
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
    tag.starts_with('#')
        || tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("template")
        || tag.eq_ignore_ascii_case("head")
        || tag.eq_ignore_ascii_case("title")
        || tag.eq_ignore_ascii_case("meta")
        || tag.eq_ignore_ascii_case("link")
}

fn is_pre_element(tag: &str, white_space: Option<WhiteSpace>) -> bool {
    if let Some(ws) = white_space
        && matches!(
            ws,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
        )
    {
        return true;
    }
    tag.eq_ignore_ascii_case("pre")
}

fn classify_element_display(tag: &str, computed: Option<Display>) -> (u8, bool, bool) {
    let p_break = if tag.eq_ignore_ascii_case("p") { 2 } else { 1 };
    if let Some(display) = computed {
        return match display {
            Display::Flex | Display::Grid => (p_break, false, true),
            Display::Block | Display::Table | Display::TableRow => (p_break, false, false),
            Display::TableCell => (0, true, false),
            Display::Inline | Display::None => (0, false, false),
        };
    }
    if tag.eq_ignore_ascii_case("td") || tag.eq_ignore_ascii_case("th") {
        (0, true, false)
    } else if tag.eq_ignore_ascii_case("p") {
        (2, false, false)
    } else if is_block_tag(tag) {
        (1, false, false)
    } else {
        (0, false, false)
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
            .vis { visibility: visible; }
            .row { display: flex; }
        </style></head><body>
            <div class="gone">Removed</div>
            <div class="invis">Invisible<span class="vis">Shown</span></div>
            <nav class="row"><a href="#">Home</a><a href="#">Docs</a><a href="#">Examples</a></nav>
        </body></html>"##;
        let (dom, body) = parse_body(html);
        let styles = compute_styles(&dom);
        let text = dom.inner_text_with_styles(body, &styles);
        // Matches headless Chrome document.body.innerText exactly.
        assert_eq!(text, "Shown\nHome\nDocs\nExamples");
        assert!(!text.contains("Removed"));
        assert!(!text.contains("Invisible"));
    }

    // Expected values captured directly from headless Google Chrome via Playwright.
    const CHROME_INNER_TEXT_CASES: &[(&str, &str, &str)] = &[
        (
            "adjacent_links",
            r##"<div><a href="#">Afrikaans</a><a href="#">Alemannisch</a><a href="#">Aragonés</a></div>"##,
            "AfrikaansAlemannischAragonés",
        ),
        (
            "adjacent_spans",
            "<div><span>Animals</span><span>Fossils</span><span>Landscapes</span></div>",
            "AnimalsFossilsLandscapes",
        ),
        (
            "links_with_ws",
            "<div><a href=\"#\">Afrikaans</a>\n  <a href=\"#\">Alemannisch</a> <a href=\"#\">Aragonés</a></div>",
            "Afrikaans Alemannisch Aragonés",
        ),
        (
            "flex_adjacent_links",
            "<style>.f{display:flex}</style><nav class=\"f\"><a href=\"#\">Home</a><a href=\"#\">Docs</a><a href=\"#\">Examples</a></nav>",
            "Home\nDocs\nExamples",
        ),
        (
            "grid_adjacent_spans",
            "<style>.g{display:grid}</style><div class=\"g\"><a href=\"#\">One</a><a href=\"#\">Two</a><a href=\"#\">Three</a></div>",
            "One\nTwo\nThree",
        ),
        (
            "hlist_inline_li",
            "<style>.hlist li{display:inline}</style><div class=\"hlist\"><ul><li><a>Animals</a></li>\n<li><a>Fossils</a></li>\n<li><a>Landscapes</a></li></ul></div>",
            "Animals Fossils Landscapes",
        ),
        (
            "hlist_no_ws",
            "<style>.hlist li{display:inline}</style><div class=\"hlist\"><ul><li><a>Animals</a></li><li><a>Fossils</a></li><li><a>Landscapes</a></li></ul></div>",
            "AnimalsFossilsLandscapes",
        ),
        (
            "paragraphs",
            "<p>First paragraph</p><p>Second paragraph</p>",
            "First paragraph\n\nSecond paragraph",
        ),
        (
            "heading_then_para",
            "<h1>Title</h1><p>one<br>two</p>",
            "Title\n\none\ntwo",
        ),
        ("para_then_div", "<p>Para</p><div>Div</div>", "Para\n\nDiv"),
        ("div_then_para", "<div>Div</div><p>Para</p>", "Div\n\nPara"),
        (
            "br_single_and_double",
            "<div>a<br>b<br><br>c</div>",
            "a\nb\n\nc",
        ),
        (
            "table_cells",
            "<table><tr><th>H1</th><th>H2</th></tr><tr><td>A</td><td>B</td></tr><tr><td>C</td><td>D</td></tr></table>",
            "H1\tH2\nA\tB\nC\tD",
        ),
        (
            "hidden_and_display_none",
            "<style>.gone{display:none}.invis{visibility:hidden}.vis{visibility:visible}</style><div class=\"gone\">Removed</div><div class=\"invis\">Invisible<span class=\"vis\">Shown</span></div><div hidden>HiddenAttr</div><p>Visible <span hidden>nope</span> text</p>",
            "Shown\n\nVisible text",
        ),
        (
            "nested_inline",
            "<div><span><b>a</b><i>b</i></span><em>c</em><strong>d</strong><code>e</code></div>",
            "abcde",
        ),
        (
            "pre_and_collapse",
            "<div>  hello    world  </div><pre>a  b\nc</pre>",
            "hello world\na  b\nc",
        ),
        (
            "trailing_ws_before_block",
            "<div>hello   </div><div>world</div>",
            "hello\nworld",
        ),
        (
            "ws_around_inline",
            "<div>  <span>a</span>  <span>b</span>  </div>",
            "a b",
        ),
        (
            "flex_wrap_ul",
            "<style>ul{display:flex}li{display:inline}</style><ul><li><a>Animals</a></li>\n<li><a>Fossils</a></li>\n<li><a>Landscapes</a></li></ul>",
            "Animals\nFossils\nLandscapes",
        ),
        (
            "hlist_after_trailing_space",
            "<style>.hlist li{display:inline}.hlist li::after{content:\" · \"}.hlist li:last-child::after{content:none}</style><div class=\"hlist\"><ul><li><a>RSS feed</a></li>\n<li><a>Subscribe</a></li>\n<li><a>Previous</a></li></ul></div>",
            "RSS feedSubscribePrevious",
        ),
        (
            "hlist_after_no_trailing_space",
            "<style>.hlist li{display:inline}.hlist li::after{content:\"·\"}.hlist li:last-child::after{content:none}</style><div class=\"hlist\"><ul><li><a>RSS feed</a></li>\n<li><a>Subscribe</a></li>\n<li><a>Previous</a></li></ul></div>",
            "RSS feed Subscribe Previous",
        ),
        (
            "hlist_after_content_none",
            "<style>.hlist li{display:inline}.hlist li::after{content:none}</style><div class=\"hlist\"><ul><li><a>RSS feed</a></li>\n<li><a>Subscribe</a></li>\n<li><a>Previous</a></li></ul></div>",
            "RSS feed Subscribe Previous",
        ),
    ];

    #[test]
    fn matches_chrome_inner_text_cases() {
        for &(name, snippet, expected) in CHROME_INNER_TEXT_CASES {
            let html = format!("<!doctype html><html><body>{snippet}</body></html>");
            let (dom, body) = parse_body(&html);
            let styles = compute_styles(&dom);
            let got = dom.inner_text_with_styles(body, &styles);
            assert_eq!(got, expected, "case {name}");
        }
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
