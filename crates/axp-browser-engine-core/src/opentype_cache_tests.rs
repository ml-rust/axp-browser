//! Unit tests verifying OpenType lookup caching, coverage filtering, width cache isolation,
//! and single-pass `wrap_paragraph` accuracy across Latin, Arabic, Devanagari, and variable axes.

use skrifa::FontRef;
use skrifa::instance::{LocationRef, Size};

use super::*;
use crate::shaping_metrics::{VariableAxisConfig, measure_shaped_width};

struct Buf(Vec<u8>);

impl Buf {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn tag(&mut self, t: &[u8; 4]) {
        self.0.extend_from_slice(t);
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn patch_u16(&mut self, pos: usize, v: u16) {
        let b = v.to_be_bytes();
        self.0[pos] = b[0];
        self.0[pos + 1] = b[1];
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn finish(self) -> Vec<u8> {
        self.0
    }
}

fn build_sfnt(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let num = tables.len() as u16;
    let mut out = Buf::new();
    out.u32(0x0001_0000);
    out.u16(num);
    let mut entry_sel = 0u16;
    let mut search_range = 16u16;
    while search_range * 2 <= num * 16 {
        search_range *= 2;
        entry_sel += 1;
    }
    out.u16(search_range);
    out.u16(entry_sel);
    out.u16(num * 16 - search_range);
    let mut cur_offset = 12 + tables.len() * 16;
    for (tag, data) in &tables {
        out.tag(tag);
        out.u32(0);
        out.u32(cur_offset as u32);
        out.u32(data.len() as u32);
        cur_offset += (data.len() + 3) & !3;
    }
    for (_, data) in tables {
        out.bytes(&data);
        while !out.len().is_multiple_of(4) {
            out.0.push(0);
        }
    }
    out.finish()
}

fn build_head(upem: u16) -> Vec<u8> {
    let mut b = Buf::new();
    b.u32(0x0001_0000);
    b.u32(0x0001_0000);
    b.u32(0);
    b.u32(0x5F0F_3CF5);
    b.u16(0);
    b.u16(upem);
    b.bytes(&[0; 16]);
    b.i16(0);
    b.i16(-200);
    b.i16(1000);
    b.i16(800);
    b.u16(0);
    b.u16(8);
    b.i16(2);
    b.i16(0);
    b.i16(0);
    b.finish()
}

fn build_hhea(num_hmetrics: u16) -> Vec<u8> {
    let mut b = Buf::new();
    b.u32(0x0001_0000);
    b.i16(800);
    b.i16(-200);
    b.i16(0);
    b.u16(1000);
    b.i16(0);
    b.i16(0);
    b.i16(1000);
    b.i16(1);
    b.i16(0);
    b.i16(0);
    b.bytes(&[0; 8]);
    b.i16(0);
    b.u16(num_hmetrics);
    b.finish()
}

fn build_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut b = Buf::new();
    b.u32(0x0000_5000);
    b.u16(num_glyphs);
    b.finish()
}

fn build_hmtx(advances: &[u16]) -> Vec<u8> {
    let mut b = Buf::new();
    for &adv in advances {
        b.u16(adv);
        b.i16(0);
    }
    b.finish()
}

fn build_cmap(mappings: &[(char, u16)]) -> Vec<u8> {
    let mut sorted: Vec<(u16, u16)> = mappings.iter().map(|&(c, g)| (c as u16, g)).collect();
    sorted.sort_by_key(|&(c, _)| c);
    let seg_count = sorted.len() + 1;
    let mut sub = Buf::new();
    sub.u16(4);
    let len_pos = sub.len();
    sub.u16(0);
    sub.u16(0);
    sub.u16((seg_count * 2) as u16);
    sub.u16((seg_count * 2) as u16);
    sub.u16(0);
    sub.u16(0);
    for &(cp, _) in &sorted {
        sub.u16(cp);
    }
    sub.u16(0xFFFF);
    sub.u16(0);
    for &(cp, _) in &sorted {
        sub.u16(cp);
    }
    sub.u16(0xFFFF);
    for &(cp, gid) in &sorted {
        sub.i16((i32::from(gid) - i32::from(cp)) as i16);
    }
    sub.i16(1);
    for _ in 0..seg_count {
        sub.u16(0);
    }
    let sub_len = sub.len() as u16;
    sub.patch_u16(len_pos, sub_len);
    let mut cmap = Buf::new();
    cmap.u16(0);
    cmap.u16(1);
    cmap.u16(3);
    cmap.u16(1);
    cmap.u32(12);
    cmap.bytes(&sub.finish());
    cmap.finish()
}

fn build_coverage_f1(gids: &[u16]) -> Vec<u8> {
    let mut b = Buf::new();
    b.u16(1);
    b.u16(gids.len() as u16);
    for &g in gids {
        b.u16(g);
    }
    b.finish()
}

fn build_otl(
    script_tag: &[u8; 4],
    features: &[(&[u8; 4], &[u16])],
    lookups: &[(u16, u16, Vec<u8>)],
) -> Vec<u8> {
    let mut lang_sys = Buf::new();
    lang_sys.u16(0);
    lang_sys.u16(0xFFFF);
    lang_sys.u16(features.len() as u16);
    for idx in 0..features.len() {
        lang_sys.u16(idx as u16);
    }
    let mut script = Buf::new();
    script.u16(4);
    script.u16(0);
    script.bytes(&lang_sys.finish());
    let mut script_list = Buf::new();
    script_list.u16(1);
    script_list.tag(script_tag);
    script_list.u16(8);
    script_list.bytes(&script.finish());

    let mut feat_list = Buf::new();
    feat_list.u16(features.len() as u16);
    let mut feat_bodies = Vec::new();
    let mut off = 2 + features.len() * 6;
    for (tag, lookup_indices) in features {
        let mut fb = Buf::new();
        fb.u16(0);
        fb.u16(lookup_indices.len() as u16);
        for &li in *lookup_indices {
            fb.u16(li);
        }
        let body = fb.finish();
        feat_list.tag(tag);
        feat_list.u16(off as u16);
        off += body.len();
        feat_bodies.push(body);
    }
    for body in feat_bodies {
        feat_list.bytes(&body);
    }

    let mut lookup_list = Buf::new();
    lookup_list.u16(lookups.len() as u16);
    let mut lookup_bodies = Vec::new();
    let mut loff = 2 + lookups.len() * 2;
    for (ltype, lflag, subtable) in lookups {
        let mut lb = Buf::new();
        lb.u16(*ltype);
        lb.u16(*lflag);
        lb.u16(1);
        lb.u16(8);
        lb.bytes(subtable);
        let body = lb.finish();
        lookup_list.u16(loff as u16);
        loff += body.len();
        lookup_bodies.push(body);
    }
    for body in lookup_bodies {
        lookup_list.bytes(&body);
    }

    let sl = script_list.finish();
    let fl = feat_list.finish();
    let ll = lookup_list.finish();
    let mut header = Buf::new();
    header.u32(0x0001_0000);
    let sl_off = 10u16;
    let fl_off = sl_off + sl.len() as u16;
    let ll_off = fl_off + fl.len() as u16;
    header.u16(sl_off);
    header.u16(fl_off);
    header.u16(ll_off);
    header.bytes(&sl);
    header.bytes(&fl);
    header.bytes(&ll);
    header.finish()
}

fn build_pair_pos_f1(first_gid: u16, second_gid: u16, x_adv1: i16) -> Vec<u8> {
    let cov = build_coverage_f1(&[first_gid]);
    let mut b = Buf::new();
    b.u16(1);
    b.u16(12);
    b.u16(0x0004);
    b.u16(0x0000);
    b.u16(1);
    b.u16((12 + cov.len()) as u16);
    b.bytes(&cov);
    b.u16(1);
    b.u16(second_gid);
    b.i16(x_adv1);
    b.finish()
}

fn build_lig_subst_f1(first_gid: u16, second_gid: u16, lig_gid: u16) -> Vec<u8> {
    let cov = build_coverage_f1(&[first_gid]);
    let mut b = Buf::new();
    b.u16(1);
    b.u16(8);
    b.u16(1);
    b.u16((8 + cov.len()) as u16);
    b.bytes(&cov);
    b.u16(1);
    b.u16(4);
    b.u16(lig_gid);
    b.u16(2);
    b.u16(second_gid);
    b.finish()
}

/// Independent uncached reference width using raw `apply_gsub` + `apply_gpos` with no coverage filter.
fn uncached_shape_run_width(
    font: &FontRef<'_>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    let charmap = font.charmap();
    let mut slots = Vec::new();
    let mut chars_for_joining = Vec::new();
    for (byte_idx, ch) in text.char_indices() {
        let mapped_ch = if ch == '\t' {
            ' '
        } else if matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}') {
            continue;
        } else {
            ch
        };
        slots.push(GlyphSlot {
            glyph_id: charmap.map(mapped_ch).unwrap_or_default(),
            cluster: byte_idx as u32,
            feature_mask: FEAT_GLOBAL,
        });
        chars_for_joining.push(mapped_ch);
    }
    if script == ScriptKind::Arabic {
        assign_arabic_joining_masks(&chars_for_joining, &mut slots);
    }
    crate::opentype_gsub::apply_gsub(font, &mut slots, script);

    let loc = axes.skrifa_location(font);
    let metrics = font.glyph_metrics(Size::new(font_px), LocationRef::from(&loc));
    let fallback_adv = font_px * 0.5;
    let mut glyphs: Vec<PositionedGlyph> = slots
        .iter()
        .map(|slot| PositionedGlyph {
            glyph_id: slot.glyph_id,
            cluster: slot.cluster,
            x_advance: metrics
                .advance_width(slot.glyph_id)
                .filter(|w| w.is_finite() && *w >= 0.0)
                .unwrap_or(fallback_adv),
            y_advance: 0.0,
            x_offset: 0.0,
            y_offset: 0.0,
        })
        .collect();
    crate::opentype_gpos::apply_gpos(font, &mut glyphs, script, font_px);
    if dir == TextDirection::Rtl {
        glyphs.reverse();
    }
    glyphs.iter().map(|g| g.x_advance).sum()
}

#[test]
fn optimized_shaping_matches_uncached_latin_ligatures_kerning_and_wrap() {
    let advances = [500, 300, 250, 480, 600, 600, 560, 500, 280];
    let cmap = build_cmap(&[
        ('f', 1),
        ('i', 2),
        ('A', 4),
        ('V', 5),
        ('T', 6),
        ('o', 7),
        (' ', 8),
    ]);
    let gsub = build_otl(
        b"latn",
        &[(b"liga", &[0])],
        &[(4, 0, build_lig_subst_f1(1, 2, 3))],
    );
    let gpos = build_otl(
        b"latn",
        &[(b"kern", &[0, 1])],
        &[
            (2, 0, build_pair_pos_f1(4, 5, -120)),
            (2, 0, build_pair_pos_f1(6, 7, -80)),
        ],
    );
    let sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(advances.len() as u16)),
        (*b"maxp", build_maxp(advances.len() as u16)),
        (*b"hmtx", build_hmtx(&advances)),
        (*b"cmap", cmap),
        (*b"GSUB", gsub),
        (*b"GPOS", gpos),
    ]);
    let font = FontRef::new(&sfnt).expect("valid synthetic Latin font");
    let axes = VariableAxisConfig::default();

    for sample in ["fi", "AV", "To", "fi AV To", "AV To fi AV"] {
        let expected = uncached_shape_run_width(
            &font,
            sample,
            ScriptKind::Latin,
            TextDirection::Ltr,
            100.0,
            axes,
        );
        let first = measure_shaped_width(sample, Some(&font), 100.0, axes);
        let second = measure_shaped_width(sample, Some(&font), 100.0, axes);
        assert!(
            (first - expected).abs() < 1e-3,
            "Latin {sample:?}: first={first} expected={expected}"
        );
        assert!(
            (second - expected).abs() < 1e-3,
            "Latin {sample:?}: second={second} expected={expected}"
        );
    }

    let para = "fi AV To fi";
    let lines = crate::layout::wrap_text_lines(Some(&font), para, 100.0, 160.0);
    assert!(
        lines.len() >= 2,
        "expected wrapping for {para:?}, got {lines:?}"
    );
    for line in &lines {
        let expected = uncached_shape_run_width(
            &font,
            line,
            ScriptKind::Latin,
            TextDirection::Ltr,
            100.0,
            axes,
        );
        let measured = measure_shaped_width(line, Some(&font), 100.0, axes);
        assert!(
            (measured - expected).abs() < 1e-3,
            "wrapped line {line:?}: measured={measured} expected={expected}"
        );
    }

    let fi_lines = crate::layout::wrap_text_lines(Some(&font), "fiAVTo", 100.0, 60.0);
    assert!(fi_lines.len() >= 2);
    for line in &fi_lines {
        let expected = uncached_shape_run_width(
            &font,
            line,
            ScriptKind::Latin,
            TextDirection::Ltr,
            100.0,
            axes,
        );
        let measured = measure_shaped_width(line, Some(&font), 100.0, axes);
        assert!(
            (measured - expected).abs() < 1e-3,
            "split line {line:?}: measured={measured} expected={expected}"
        );
    }
}

#[test]
fn optimized_shaping_matches_uncached_arabic_and_devanagari() {
    let arab_adv = [500, 500, 400, 350, 450, 250];
    let arab_cmap = build_cmap(&[('\u{0628}', 1), (' ', 5)]);
    let single_f2 = |target: u16| -> Vec<u8> {
        let cov = build_coverage_f1(&[1]);
        let mut b = Buf::new();
        b.u16(2);
        b.u16(8);
        b.u16(1);
        b.u16(target);
        b.bytes(&cov);
        b.finish()
    };
    let arab_gsub = build_otl(
        b"arab",
        &[(b"init", &[0]), (b"medi", &[1]), (b"fina", &[2])],
        &[
            (1, 0, single_f2(2)),
            (1, 0, single_f2(3)),
            (1, 0, single_f2(4)),
        ],
    );
    let arab_sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(arab_adv.len() as u16)),
        (*b"maxp", build_maxp(arab_adv.len() as u16)),
        (*b"hmtx", build_hmtx(&arab_adv)),
        (*b"cmap", arab_cmap),
        (*b"GSUB", arab_gsub),
    ]);
    let arab_font = FontRef::new(&arab_sfnt).expect("valid synthetic Arabic font");
    let axes = VariableAxisConfig::default();
    let arab_text = "\u{0628}\u{0628}\u{0628} \u{0628}\u{0628}";
    let arab_expected = uncached_shape_run_width(
        &arab_font,
        arab_text,
        ScriptKind::Arabic,
        TextDirection::Rtl,
        100.0,
        axes,
    );
    let arab_cached = measure_run_width_opentype_cached(
        &arab_font,
        arab_text,
        ScriptKind::Arabic,
        TextDirection::Rtl,
        100.0,
        axes,
    );
    assert!(
        (arab_cached - arab_expected).abs() < 1e-3,
        "Arabic: cached={arab_cached} expected={arab_expected}"
    );
    let arab_hit = measure_run_width_opentype_cached(
        &arab_font,
        arab_text,
        ScriptKind::Arabic,
        TextDirection::Rtl,
        100.0,
        axes,
    );
    assert!((arab_hit - arab_expected).abs() < 1e-3);

    let deva_adv = [500, 600, 0, 420, 600];
    let deva_cmap = build_cmap(&[('\u{0915}', 1), ('\u{094D}', 2), ('\u{0930}', 4)]);
    let deva_gsub = build_otl(
        b"dev2",
        &[(b"akhn", &[0])],
        &[(4, 0, build_lig_subst_f1(1, 2, 3))],
    );
    let deva_sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(deva_adv.len() as u16)),
        (*b"maxp", build_maxp(deva_adv.len() as u16)),
        (*b"hmtx", build_hmtx(&deva_adv)),
        (*b"cmap", deva_cmap),
        (*b"GSUB", deva_gsub),
    ]);
    let deva_font = FontRef::new(&deva_sfnt).expect("valid synthetic Devanagari font");
    let deva_text = "\u{0915}\u{094D}\u{0930}";
    let deva_expected = uncached_shape_run_width(
        &deva_font,
        deva_text,
        ScriptKind::Devanagari,
        TextDirection::Ltr,
        100.0,
        axes,
    );
    let deva_cached = measure_run_width_opentype_cached(
        &deva_font,
        deva_text,
        ScriptKind::Devanagari,
        TextDirection::Ltr,
        100.0,
        axes,
    );
    assert!(
        (deva_cached - deva_expected).abs() < 1e-3,
        "Devanagari: cached={deva_cached} expected={deva_expected}"
    );
}

#[test]
fn width_cache_respects_variable_axes_and_never_collides_across_fonts() {
    let build_font = |a_adv: u16| -> Vec<u8> {
        let advances = [500, a_adv, 500];
        let cmap = build_cmap(&[('A', 1), ('B', 2)]);
        let gpos = build_otl(
            b"latn",
            &[(b"kern", &[0])],
            &[(2, 0, build_pair_pos_f1(1, 2, -40))],
        );
        build_sfnt(vec![
            (*b"head", build_head(1000)),
            (*b"hhea", build_hhea(advances.len() as u16)),
            (*b"maxp", build_maxp(advances.len() as u16)),
            (*b"hmtx", build_hmtx(&advances)),
            (*b"cmap", cmap),
            (*b"GPOS", gpos),
        ])
    };

    let bytes_a = build_font(600);
    let bytes_b = build_font(900);
    assert_eq!(bytes_a.len(), bytes_b.len());

    let font_a = FontRef::new(&bytes_a).expect("font A");
    let font_b = FontRef::new(&bytes_b).expect("font B");
    let default_axes = VariableAxisConfig::default();
    let bold_wide_axes = VariableAxisConfig::from_css(700, 125.0)
        .with_italic(true)
        .with_optical_size(24.0);

    let wa_default = measure_shaped_width("AB", Some(&font_a), 100.0, default_axes);
    let wb_default = measure_shaped_width("AB", Some(&font_b), 100.0, default_axes);
    assert!((wa_default - 106.0).abs() < 1e-3);
    assert!((wb_default - 136.0).abs() < 1e-3);

    let wa_var = measure_shaped_width("AB", Some(&font_a), 100.0, bold_wide_axes);
    let wa_var_raw = uncached_shape_run_width(
        &font_a,
        "AB",
        ScriptKind::Latin,
        TextDirection::Ltr,
        100.0,
        bold_wide_axes,
    );
    assert!((wa_var - wa_var_raw).abs() < 1e-3);

    let bundled = FontRef::new(crate::fonts::resolve_bundled_orlo_font(None, 400, false))
        .expect("bundled font");
    let b_def = measure_shaped_width("AVATAR fi", Some(&bundled), 16.0, default_axes);
    let b_var = measure_shaped_width("AVATAR fi", Some(&bundled), 16.0, bold_wide_axes);
    let b_def_raw = uncached_shape_run_width(
        &bundled,
        "AVATAR fi",
        ScriptKind::Latin,
        TextDirection::Ltr,
        16.0,
        default_axes,
    );
    let b_var_raw = uncached_shape_run_width(
        &bundled,
        "AVATAR fi",
        ScriptKind::Latin,
        TextDirection::Ltr,
        16.0,
        bold_wide_axes,
    );
    assert!((b_def - b_def_raw).abs() < 1e-3);
    assert!((b_var - b_var_raw).abs() < 1e-3);
}
