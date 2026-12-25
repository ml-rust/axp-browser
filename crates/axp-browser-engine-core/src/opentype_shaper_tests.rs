//! Unit tests constructing real binary SFNT tables for GDEF/GSUB/GPOS shaping.

use skrifa::FontRef;
use skrifa::GlyphId;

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
    // SFNT header (OpenType/TrueType).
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

    let dir_end = 12 + tables.len() * 16;
    let mut cur_offset = dir_end;
    for (tag, data) in &tables {
        out.tag(tag);
        out.u32(0); // checksum (not checked by skrifa)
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
    b.u32(0x0001_0000); // major/minor
    b.u32(0x0001_0000); // fontRevision
    b.u32(0); // checksumAdjustment
    b.u32(0x5F0F_3CF5); // magicNumber
    b.u16(0); // flags
    b.u16(upem);
    b.bytes(&[0; 16]); // created/modified
    b.i16(0); // xMin
    b.i16(-200); // yMin
    b.i16(1000); // xMax
    b.i16(800); // yMax
    b.u16(0); // macStyle
    b.u16(8); // lowestRecPPEM
    b.i16(2); // fontDirectionHint
    b.i16(0); // indexToLocFormat
    b.i16(0); // glyphDataFormat
    b.finish()
}

fn build_hhea(num_hmetrics: u16) -> Vec<u8> {
    let mut b = Buf::new();
    b.u32(0x0001_0000); // version
    b.i16(800); // ascender
    b.i16(-200); // descender
    b.i16(0); // lineGap
    b.u16(1000); // advanceWidthMax
    b.i16(0); // minLSB
    b.i16(0); // minRSB
    b.i16(1000); // xMaxExtent
    b.i16(1); // caretSlopeRise
    b.i16(0); // caretSlopeRun
    b.i16(0); // caretOffset
    b.bytes(&[0; 8]); // reserved
    b.i16(0); // metricDataFormat
    b.u16(num_hmetrics);
    b.finish()
}

fn build_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut b = Buf::new();
    b.u32(0x0000_5000); // version 0.5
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

/// Build a cmap format-4 table mapping individual BMP characters to glyph IDs.
fn build_cmap(mappings: &[(char, u16)]) -> Vec<u8> {
    let mut sorted: Vec<(u16, u16)> = mappings.iter().map(|&(c, g)| (c as u16, g)).collect();
    sorted.sort_by_key(|&(c, _)| c);
    let seg_count = sorted.len() + 1;
    let seg_count_x2 = (seg_count * 2) as u16;
    let mut sub = Buf::new();
    sub.u16(4); // format
    let len_pos = sub.len();
    sub.u16(0); // length
    sub.u16(0); // language
    sub.u16(seg_count_x2);
    sub.u16(seg_count_x2); // searchRange (approx)
    sub.u16(0); // entrySelector
    sub.u16(0); // rangeShift
    for &(cp, _) in &sorted {
        sub.u16(cp);
    }
    sub.u16(0xFFFF);
    sub.u16(0); // reservedPad
    for &(cp, _) in &sorted {
        sub.u16(cp);
    }
    sub.u16(0xFFFF);
    for &(cp, gid) in &sorted {
        let delta = (i32::from(gid) - i32::from(cp)) as i16;
        sub.i16(delta);
    }
    sub.i16(1);
    for _ in 0..seg_count {
        sub.u16(0); // idRangeOffset
    }
    let sub_len = sub.len() as u16;
    sub.patch_u16(len_pos, sub_len);

    let mut cmap = Buf::new();
    cmap.u16(0); // version
    cmap.u16(1); // numTables
    cmap.u16(3); // platformID = Windows
    cmap.u16(1); // encodingID = Unicode BMP
    cmap.u32(12); // subtable offset
    cmap.bytes(&sub.finish());
    cmap.finish()
}

fn build_coverage_f1(gids: &[u16]) -> Vec<u8> {
    let mut b = Buf::new();
    b.u16(1); // format 1
    b.u16(gids.len() as u16);
    for &g in gids {
        b.u16(g);
    }
    b.finish()
}

fn build_gdef_classes(ranges: &[(u16, u16, u16)]) -> Vec<u8> {
    let mut cd = Buf::new();
    cd.u16(2); // ClassDef format 2
    cd.u16(ranges.len() as u16);
    for &(start, end, cls) in ranges {
        cd.u16(start);
        cd.u16(end);
        cd.u16(cls);
    }
    let mut b = Buf::new();
    b.u32(0x0001_0000); // GDEF v1.0
    b.u16(12); // glyphClassDefOffset
    b.u16(0); // attachListOffset
    b.u16(0); // ligCaretListOffset
    b.u16(0); // markAttachClassDefOffset
    b.bytes(&cd.finish());
    b.finish()
}

/// Build an OpenType Layout table (GSUB or GPOS v1.0) with one script, N features, and M lookups.
fn build_otl(
    script_tag: &[u8; 4],
    features: &[(&[u8; 4], &[u16])],
    lookups: &[(u16, u16, Vec<u8>)], // (lookupType, lookupFlag, subtableBytes)
) -> Vec<u8> {
    // ScriptList: 1 script with DefaultLangSys referencing all features.
    let mut lang_sys = Buf::new();
    lang_sys.u16(0); // lookupOrder
    lang_sys.u16(0xFFFF); // requiredFeatureIndex
    lang_sys.u16(features.len() as u16);
    for idx in 0..features.len() {
        lang_sys.u16(idx as u16);
    }
    let mut script = Buf::new();
    script.u16(4); // defaultLangSysOffset
    script.u16(0); // langSysCount
    script.bytes(&lang_sys.finish());
    let mut script_list = Buf::new();
    script_list.u16(1);
    script_list.tag(script_tag);
    script_list.u16(8); // scriptOffset
    script_list.bytes(&script.finish());

    // FeatureList
    let mut feat_list = Buf::new();
    feat_list.u16(features.len() as u16);
    let mut feat_bodies = Vec::new();
    let mut off = 2 + features.len() * 6;
    for (tag, lookup_indices) in features {
        let mut fb = Buf::new();
        fb.u16(0); // featureParams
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

    // LookupList
    let mut lookup_list = Buf::new();
    lookup_list.u16(lookups.len() as u16);
    let mut lookup_bodies = Vec::new();
    let mut loff = 2 + lookups.len() * 2;
    for (ltype, lflag, subtable) in lookups {
        let mut lb = Buf::new();
        lb.u16(*ltype);
        lb.u16(*lflag);
        lb.u16(1); // subTableCount
        lb.u16(8); // subtable offset from start of lookup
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
    header.u32(0x0001_0000); // v1.0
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

#[test]
fn gsub_single_and_ligature_substitution_work() {
    // Glyphs: 0=.notdef, 1='f', 2='i', 3=fi_lig, 4='a', 5='A'
    let advances = [500, 300, 250, 500, 500, 600];
    let cmap = build_cmap(&[('f', 1), ('i', 2), ('a', 4)]);

    // Lookup 0: SingleSubst Format 1 ('a' (4) + 1 -> 5)
    let cov_a = build_coverage_f1(&[4]);
    let mut single_f1 = Buf::new();
    single_f1.u16(1); // format 1
    single_f1.u16(6); // coverageOffset
    single_f1.i16(1); // deltaGlyphID
    single_f1.bytes(&cov_a);

    // Lookup 1: LigatureSubst ('f' (1) + 'i' (2) -> 3)
    let cov_f = build_coverage_f1(&[1]);
    let mut lig_sub = Buf::new();
    lig_sub.u16(1); // format 1
    lig_sub.u16(8); // coverageOffset (after header + 1 offset)
    lig_sub.u16(1); // ligatureSetCount
    lig_sub.u16((8 + cov_f.len()) as u16); // ligatureSetOffset
    lig_sub.bytes(&cov_f);
    // LigatureSet
    lig_sub.u16(1); // ligatureCount
    lig_sub.u16(4); // ligatureOffset
    // Ligature table: ligatureGlyph=3, componentCount=2, component[0]=2
    lig_sub.u16(3);
    lig_sub.u16(2);
    lig_sub.u16(2);

    let gsub = build_otl(
        b"latn",
        &[(b"calt", &[0]), (b"liga", &[1])],
        &[(1, 0, single_f1.finish()), (4, 0, lig_sub.finish())],
    );

    let sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(advances.len() as u16)),
        (*b"maxp", build_maxp(advances.len() as u16)),
        (*b"hmtx", build_hmtx(&advances)),
        (*b"cmap", cmap),
        (*b"GSUB", gsub),
    ]);
    let font = FontRef::new(&sfnt).expect("valid synthetic SFNT");
    let shaped = shape_run_opentype(
        &font,
        "fia",
        ScriptKind::Latin,
        TextDirection::Ltr,
        100.0,
        VariableAxisConfig::default(),
    );
    assert_eq!(shaped.len(), 2);
    assert_eq!(shaped[0].glyph_id, GlyphId::new(3)); // fi ligature
    assert_eq!(shaped[0].cluster, 0);
    assert_eq!(shaped[1].glyph_id, GlyphId::new(5)); // 'a' -> glyph 5 via SingleSubst
    assert_eq!(shaped[1].cluster, 2);

    // Verify measure_shaped_width uses GSUB ligature + SingleSubst advances:
    // glyph 3 (500) + glyph 5 (600) = 1100 units at 100px/1000upem = 110.0 px.
    let w = measure_shaped_width("fia", Some(&font), 100.0, VariableAxisConfig::default());
    assert!((w - 110.0).abs() < 0.01, "expected 110.0, got {w}");
}

#[test]
fn arabic_positional_features_select_init_medi_fina() {
    // Beh (U+0628): base=1, init=2, medi=3, fina=4
    let advances = [500, 500, 400, 350, 450];
    let cmap = build_cmap(&[('\u{0628}', 1)]);

    let single_subst_f2 = |target: u16| -> Vec<u8> {
        let cov = build_coverage_f1(&[1]);
        let mut b = Buf::new();
        b.u16(2); // format 2
        b.u16(8); // coverageOffset
        b.u16(1); // glyphCount
        b.u16(target);
        b.bytes(&cov);
        b.finish()
    };

    let gsub = build_otl(
        b"arab",
        &[(b"init", &[0]), (b"medi", &[1]), (b"fina", &[2])],
        &[
            (1, 0, single_subst_f2(2)),
            (1, 0, single_subst_f2(3)),
            (1, 0, single_subst_f2(4)),
        ],
    );
    let sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(advances.len() as u16)),
        (*b"maxp", build_maxp(advances.len() as u16)),
        (*b"hmtx", build_hmtx(&advances)),
        (*b"cmap", cmap),
        (*b"GSUB", gsub),
    ]);
    let font = FontRef::new(&sfnt).expect("valid synthetic Arabic SFNT");
    // Logical: init(2), medi(3), fina(4) -> RTL visual order: [4, 3, 2]
    let shaped = shape_run_opentype(
        &font,
        "\u{0628}\u{0628}\u{0628}",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        100.0,
        VariableAxisConfig::default(),
    );
    let gids: Vec<u32> = shaped.iter().map(|g| g.glyph_id.to_u32()).collect();
    assert_eq!(gids, vec![4, 3, 2]);
}

#[test]
fn gpos_pair_kerning_and_mark_to_base_anchors_work() {
    // Glyphs: 0=.notdef, 1='A', 2='V', 3=combining acute (U+0301)
    let advances = [500, 600, 600, 0];
    let cmap = build_cmap(&[('A', 1), ('V', 2), ('\u{0301}', 3)]);
    let gdef = build_gdef_classes(&[(1, 2, 1), (3, 3, 3)]); // A/V = Base(1), acute = Mark(3)

    // Lookup 0: PairPos Format 1 ('A' (1) + 'V' (2) -> xAdvance1 = -120)
    let cov_a = build_coverage_f1(&[1]);
    let mut pair_pos = Buf::new();
    pair_pos.u16(1); // format 1
    pair_pos.u16(12); // coverageOffset (6 * u16 header)
    pair_pos.u16(0x0004); // valueFormat1 = X_ADVANCE
    pair_pos.u16(0x0000); // valueFormat2 = none
    pair_pos.u16(1); // pairSetCount
    pair_pos.u16((12 + cov_a.len()) as u16); // pairSetOffset
    pair_pos.bytes(&cov_a);
    // PairSet
    pair_pos.u16(1); // pairValueCount
    pair_pos.u16(2); // secondGlyph = 'V'
    pair_pos.i16(-120); // value1.xAdvance

    // Lookup 1: MarkToBase (mark 3 anchor=(50, 500) -> base 'A' (1) anchor=(300, 700))
    let mark_cov = build_coverage_f1(&[3]);
    let base_cov = build_coverage_f1(&[1]);
    let mut m2b = Buf::new();
    m2b.u16(1); // format 1
    let mark_cov_off = 12u16;
    let base_cov_off = mark_cov_off + mark_cov.len() as u16;
    let mark_arr_off = base_cov_off + base_cov.len() as u16;
    let mark_arr_len = 2 + 4 + 6; // count + 1 MarkRecord + 1 AnchorFormat1
    let base_arr_off = mark_arr_off + mark_arr_len as u16;
    m2b.u16(mark_cov_off);
    m2b.u16(base_cov_off);
    m2b.u16(1); // markClassCount
    m2b.u16(mark_arr_off);
    m2b.u16(base_arr_off);
    m2b.bytes(&mark_cov);
    m2b.bytes(&base_cov);
    // MarkArray
    m2b.u16(1); // markCount
    m2b.u16(0); // markClass
    m2b.u16(6); // markAnchorOffset
    m2b.u16(1); // AnchorFormat1
    m2b.i16(50); // x
    m2b.i16(500); // y
    // BaseArray
    m2b.u16(1); // baseCount
    m2b.u16(4); // baseAnchorOffset
    m2b.u16(1); // AnchorFormat1
    m2b.i16(300); // x
    m2b.i16(700); // y

    let gpos = build_otl(
        b"latn",
        &[(b"kern", &[0]), (b"mark", &[1])],
        &[(2, 0, pair_pos.finish()), (4, 0, m2b.finish())],
    );

    let sfnt = build_sfnt(vec![
        (*b"head", build_head(1000)),
        (*b"hhea", build_hhea(advances.len() as u16)),
        (*b"maxp", build_maxp(advances.len() as u16)),
        (*b"hmtx", build_hmtx(&advances)),
        (*b"cmap", cmap),
        (*b"GDEF", gdef),
        (*b"GPOS", gpos),
    ]);
    let font = FontRef::new(&sfnt).expect("valid synthetic GPOS SFNT");

    // Pair kerning: 'A' (600) + (-120) = 480 units -> 48.0 px at 100px/1000upem
    let kerned = shape_run_opentype(
        &font,
        "AV",
        ScriptKind::Latin,
        TextDirection::Ltr,
        100.0,
        VariableAxisConfig::default(),
    );
    assert_eq!(kerned.len(), 2);
    assert!((kerned[0].x_advance - 48.0).abs() < 0.01);
    assert!((kerned[1].x_advance - 60.0).abs() < 0.01);

    // MarkToBase: 'A' (adv 60.0) + acute (x_anchor 300-50=250 -> 25.0, y_anchor 700-500=200 -> 20.0)
    // Mark x_offset = -60.0 + 25.0 = -35.0, y_offset = 20.0.
    let marked = shape_run_opentype(
        &font,
        "A\u{0301}",
        ScriptKind::Latin,
        TextDirection::Ltr,
        100.0,
        VariableAxisConfig::default(),
    );
    assert_eq!(marked.len(), 2);
    assert!((marked[1].x_offset - (-35.0)).abs() < 0.01);
    assert!((marked[1].y_offset - 20.0).abs() < 0.01);

    let total_w = measure_shaped_width("AV", Some(&font), 100.0, VariableAxisConfig::default());
    assert!((total_w - 108.0).abs() < 0.01);
}
