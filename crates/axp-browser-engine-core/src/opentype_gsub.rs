//! Pure-Rust OpenType `GSUB` table evaluator (types 1–7).

use skrifa::raw::TableProvider;
use skrifa::raw::tables::gdef::Gdef;
use skrifa::raw::tables::gsub::{
    AlternateSubst, LigatureSubst, MultipleSubst, SingleSubst, SubstitutionChainContext,
    SubstitutionLookup, SubstitutionLookupList, SubstitutionSequenceContext, SubstitutionSubtables,
};
use skrifa::raw::tables::layout::{LookupFlag, SequenceLookupRecord};
use skrifa::{FontRef, GlyphId, GlyphId16};

use crate::opentype_cache::{CoverageFilter, PreparedLookup};
use crate::opentype_shaper::{
    FEAT_GLOBAL, GlyphSlot, MAX_GLYPH_BUFFER, MAX_LOOKUP_STEPS, collect_active_lookups,
    lookup_should_skip, next_active_glyph, prev_active_glyph,
};
use crate::text_shaping::ScriptKind;

/// Maximum recursive context-lookup depth to prevent cyclic lookup DoS.
const MAX_CONTEXT_DEPTH: usize = 8;

/// Apply pre-resolved `GSUB` lookups to `slots`, skipping lookups whose coverage misses the run.
pub(crate) fn apply_gsub_prepared(
    font: &FontRef<'_>,
    slots: &mut Vec<GlyphSlot>,
    lookups: &[PreparedLookup],
) {
    if lookups.is_empty() || slots.is_empty() {
        return;
    }
    let any_match = lookups.iter().any(|entry| {
        entry
            .coverage
            .matches_any_slot_with_mask(slots, entry.feature_mask)
    });
    if !any_match {
        return;
    }
    let Ok(gsub) = font.gsub() else {
        return;
    };
    let Ok(lookup_list) = gsub.lookup_list() else {
        return;
    };
    let gdef = font.gdef().ok();
    let mut steps = 0usize;

    for entry in lookups {
        if steps >= MAX_LOOKUP_STEPS {
            break;
        }
        if !entry
            .coverage
            .matches_any_slot_with_mask(slots, entry.feature_mask)
        {
            continue;
        }
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        apply_lookup_over_run(
            gdef.as_ref(),
            &lookup_list,
            &lookup,
            entry.feature_mask,
            Some(&entry.coverage),
            slots,
            &mut steps,
            0,
        );
    }
}

/// Apply all enabled `GSUB` lookups for `script` to `slots` in place.
#[allow(dead_code)]
pub(crate) fn apply_gsub(font: &FontRef<'_>, slots: &mut Vec<GlyphSlot>, script: ScriptKind) {
    let Ok(gsub) = font.gsub() else {
        return;
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gsub.script_list(), gsub.feature_list(), gsub.lookup_list())
    else {
        return;
    };
    let gdef = font.gdef().ok();
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut steps = 0usize;

    for entry in active {
        if steps >= MAX_LOOKUP_STEPS {
            break;
        }
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        apply_lookup_over_run(
            gdef.as_ref(),
            &lookup_list,
            &lookup,
            entry.feature_mask,
            None,
            slots,
            &mut steps,
            0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_lookup_over_run(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    lookup: &SubstitutionLookup<'_>,
    feature_mask: u32,
    coverage: Option<&CoverageFilter>,
    slots: &mut Vec<GlyphSlot>,
    steps: &mut usize,
    depth: usize,
) {
    let flag = lookup.lookup_flag();
    let mark_set = lookup.mark_filtering_set();
    let Ok(subtables) = lookup.subtables() else {
        return;
    };
    let mut i = 0usize;
    while i < slots.len() && *steps < MAX_LOOKUP_STEPS {
        *steps += 1;
        let slot = slots[i];
        if !feature_matches(feature_mask, slot.feature_mask)
            || coverage.is_some_and(|cov| !cov.matches_gid(slot.glyph_id.to_u32() as u16))
            || lookup_should_skip(gdef, flag, mark_set, slot.glyph_id)
        {
            i += 1;
            continue;
        }
        if let Some(advance) = apply_subtables_at(
            gdef,
            lookup_list,
            &subtables,
            flag,
            mark_set,
            slots,
            i,
            steps,
            depth,
        ) {
            i = i.saturating_add(advance.max(1));
        } else {
            i += 1;
        }
    }
}

fn feature_matches(lookup_mask: u32, glyph_mask: u32) -> bool {
    lookup_mask == FEAT_GLOBAL || (lookup_mask & glyph_mask) != 0
}

#[allow(clippy::too_many_arguments)]
fn apply_subtables_at(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    subtables: &SubstitutionSubtables<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
    steps: &mut usize,
    depth: usize,
) -> Option<usize> {
    let gid = GlyphId16::new(slots[pos].glyph_id.to_u32() as u16);
    match subtables {
        SubstitutionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                if let Some(repl) = eval_single(&sub, gid) {
                    slots[pos].glyph_id = GlyphId::from(repl);
                    return Some(1);
                }
            }
            None
        }
        SubstitutionSubtables::Multiple(subs) => {
            for sub in subs.iter().flatten() {
                if let Some(consumed) = eval_multiple(&sub, gid, slots, pos) {
                    return Some(consumed);
                }
            }
            None
        }
        SubstitutionSubtables::Alternate(subs) => {
            for sub in subs.iter().flatten() {
                if let Some(repl) = eval_alternate(&sub, gid) {
                    slots[pos].glyph_id = GlyphId::from(repl);
                    return Some(1);
                }
            }
            None
        }
        SubstitutionSubtables::Ligature(subs) => {
            for sub in subs.iter().flatten() {
                if eval_ligature(gdef, flag, mark_set, &sub, gid, slots, pos) {
                    return Some(1);
                }
            }
            None
        }
        SubstitutionSubtables::Contextual(subs) if depth < MAX_CONTEXT_DEPTH => {
            for sub in subs.iter().flatten() {
                if let Some(adv) = eval_sequence_context(
                    gdef,
                    lookup_list,
                    flag,
                    mark_set,
                    &sub,
                    slots,
                    pos,
                    steps,
                    depth,
                ) {
                    return Some(adv);
                }
            }
            None
        }
        SubstitutionSubtables::ChainContextual(subs) if depth < MAX_CONTEXT_DEPTH => {
            for sub in subs.iter().flatten() {
                if let Some(adv) = eval_chain_context(
                    gdef,
                    lookup_list,
                    flag,
                    mark_set,
                    &sub,
                    slots,
                    pos,
                    steps,
                    depth,
                ) {
                    return Some(adv);
                }
            }
            None
        }
        _ => None,
    }
}

fn eval_single(sub: &SingleSubst<'_>, gid: GlyphId16) -> Option<GlyphId16> {
    match sub {
        SingleSubst::Format1(f1) => {
            f1.coverage().ok()?.get(gid)?;
            let delta = i32::from(f1.delta_glyph_id());
            let new_gid = (i32::from(gid.to_u16()) + delta).rem_euclid(65_536) as u16;
            Some(GlyphId16::new(new_gid))
        }
        SingleSubst::Format2(f2) => {
            let idx = f2.coverage().ok()?.get(gid)?;
            let repl = f2.substitute_glyph_ids().get(idx as usize)?;
            Some(repl.get())
        }
        _ => None,
    }
}

fn eval_multiple(
    sub: &MultipleSubst<'_>,
    gid: GlyphId16,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
) -> Option<usize> {
    let MultipleSubst::Format1(sub) = sub else {
        return None;
    };
    let idx = sub.coverage().ok()?.get(gid)?;
    let seq = sub.sequences().get(idx as usize).ok()?;
    let repls = seq.substitute_glyph_ids();
    if repls.is_empty() {
        slots.remove(pos);
        return Some(0);
    }
    let added = repls.len().saturating_sub(1);
    if slots.len().saturating_add(added) > MAX_GLYPH_BUFFER {
        return None;
    }
    let cluster = slots[pos].cluster;
    let mask = slots[pos].feature_mask;
    let new_slots: Vec<GlyphSlot> = repls
        .iter()
        .map(|g| GlyphSlot {
            glyph_id: GlyphId::from(g.get()),
            cluster,
            feature_mask: mask,
        })
        .collect();
    let count = new_slots.len();
    slots.splice(pos..=pos, new_slots);
    Some(count)
}

fn eval_alternate(sub: &AlternateSubst<'_>, gid: GlyphId16) -> Option<GlyphId16> {
    let AlternateSubst::Format1(sub) = sub else {
        return None;
    };
    let idx = sub.coverage().ok()?.get(gid)?;
    let alt_set = sub.alternate_sets().get(idx as usize).ok()?;
    alt_set.alternate_glyph_ids().first().map(|g| g.get())
}

fn eval_ligature(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    sub: &LigatureSubst<'_>,
    gid: GlyphId16,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
) -> bool {
    let LigatureSubst::Format1(sub) = sub else {
        return false;
    };
    let Ok(cov) = sub.coverage() else {
        return false;
    };
    let Some(cov_idx) = cov.get(gid) else {
        return false;
    };
    let Ok(lig_set) = sub.ligature_sets().get(cov_idx as usize) else {
        return false;
    };

    for lig in lig_set.ligatures().iter().flatten() {
        let components = lig.component_glyph_ids();
        let mut matched_indices = Vec::with_capacity(components.len());
        let mut cursor = pos;
        let mut ok = true;
        for comp in components {
            let Some(next_idx) =
                next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |k| {
                    slots[k].glyph_id
                })
            else {
                ok = false;
                break;
            };
            if slots[next_idx].glyph_id != GlyphId::from(comp.get()) {
                ok = false;
                break;
            }
            matched_indices.push(next_idx);
            cursor = next_idx;
        }
        if ok {
            slots[pos].glyph_id = GlyphId::from(lig.ligature_glyph());
            for remove_idx in matched_indices.into_iter().rev() {
                slots.remove(remove_idx);
            }
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn eval_sequence_context(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    sub: &SubstitutionSequenceContext<'_>,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
    steps: &mut usize,
    depth: usize,
) -> Option<usize> {
    let gid = GlyphId16::new(slots[pos].glyph_id.to_u32() as u16);
    match sub {
        SubstitutionSequenceContext::Format1(f1) => {
            let idx = f1.coverage().ok()?.get(gid)?;
            let rule_set = f1.seq_rule_sets().get(idx as usize)?.ok()?;
            for rule in rule_set.seq_rules().iter().flatten() {
                let seq: Vec<GlyphId16> = rule.input_sequence().iter().map(|g| g.get()).collect();
                if let Some(matched) = match_input_gids(gdef, flag, mark_set, slots, pos, &seq) {
                    apply_seq_records(
                        gdef,
                        lookup_list,
                        rule.seq_lookup_records(),
                        &matched,
                        slots,
                        steps,
                        depth,
                    );
                    return Some(matched.len());
                }
            }
            None
        }
        SubstitutionSequenceContext::Format2(f2) => {
            f2.coverage().ok()?.get(gid)?;
            let class_def = f2.class_def().ok()?;
            let cls = class_def.get(gid);
            let rule_set = f2.class_seq_rule_sets().get(cls as usize)?.ok()?;
            for rule in rule_set.class_seq_rules().iter().flatten() {
                let classes: Vec<u16> = rule.input_sequence().iter().map(|c| c.get()).collect();
                if let Some(matched) =
                    match_input_classes(gdef, flag, mark_set, slots, pos, &class_def, &classes)
                {
                    apply_seq_records(
                        gdef,
                        lookup_list,
                        rule.seq_lookup_records(),
                        &matched,
                        slots,
                        steps,
                        depth,
                    );
                    return Some(matched.len());
                }
            }
            None
        }
        SubstitutionSequenceContext::Format3(f3) => {
            let covs = f3.coverages();
            let mut matched = Vec::with_capacity(covs.len());
            let mut cursor = pos;
            for (k, cov_res) in covs.iter().enumerate() {
                let cov = cov_res.ok()?;
                let idx = if k == 0 {
                    pos
                } else {
                    next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
                        slots[j].glyph_id
                    })?
                };
                cov.get(GlyphId16::new(slots[idx].glyph_id.to_u32() as u16))?;
                matched.push(idx);
                cursor = idx;
            }
            apply_seq_records(
                gdef,
                lookup_list,
                f3.seq_lookup_records(),
                &matched,
                slots,
                steps,
                depth,
            );
            Some(matched.len())
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_chain_context(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    sub: &SubstitutionChainContext<'_>,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
    steps: &mut usize,
    depth: usize,
) -> Option<usize> {
    let gid = GlyphId16::new(slots[pos].glyph_id.to_u32() as u16);
    match sub {
        SubstitutionChainContext::Format1(f1) => {
            let idx = f1.coverage().ok()?.get(gid)?;
            let rule_set = f1.chained_seq_rule_sets().get(idx as usize)?.ok()?;
            for rule in rule_set.chained_seq_rules().iter().flatten() {
                let back: Vec<GlyphId16> =
                    rule.backtrack_sequence().iter().map(|g| g.get()).collect();
                let input: Vec<GlyphId16> = rule.input_sequence().iter().map(|g| g.get()).collect();
                let ahead: Vec<GlyphId16> =
                    rule.lookahead_sequence().iter().map(|g| g.get()).collect();
                if let Some(matched) = match_input_gids(gdef, flag, mark_set, slots, pos, &input)
                    && match_backtrack_gids(gdef, flag, mark_set, slots, pos, &back)
                    && match_lookahead_gids(gdef, flag, mark_set, slots, *matched.last()?, &ahead)
                {
                    apply_seq_records(
                        gdef,
                        lookup_list,
                        rule.seq_lookup_records(),
                        &matched,
                        slots,
                        steps,
                        depth,
                    );
                    return Some(matched.len());
                }
            }
            None
        }
        SubstitutionChainContext::Format2(f2) => {
            f2.coverage().ok()?.get(gid)?;
            let back_cd = f2.backtrack_class_def().ok()?;
            let input_cd = f2.input_class_def().ok()?;
            let ahead_cd = f2.lookahead_class_def().ok()?;
            let cls = input_cd.get(gid);
            let rule_set = f2.chained_class_seq_rule_sets().get(cls as usize)?.ok()?;
            for rule in rule_set.chained_class_seq_rules().iter().flatten() {
                let back: Vec<u16> = rule.backtrack_sequence().iter().map(|c| c.get()).collect();
                let input: Vec<u16> = rule.input_sequence().iter().map(|c| c.get()).collect();
                let ahead: Vec<u16> = rule.lookahead_sequence().iter().map(|c| c.get()).collect();
                if let Some(matched) =
                    match_input_classes(gdef, flag, mark_set, slots, pos, &input_cd, &input)
                    && match_backtrack_classes(gdef, flag, mark_set, slots, pos, &back_cd, &back)
                    && match_lookahead_classes(
                        gdef,
                        flag,
                        mark_set,
                        slots,
                        *matched.last()?,
                        &ahead_cd,
                        &ahead,
                    )
                {
                    apply_seq_records(
                        gdef,
                        lookup_list,
                        rule.seq_lookup_records(),
                        &matched,
                        slots,
                        steps,
                        depth,
                    );
                    return Some(matched.len());
                }
            }
            None
        }
        SubstitutionChainContext::Format3(f3) => eval_chain_context_f3(
            gdef,
            lookup_list,
            flag,
            mark_set,
            f3,
            slots,
            pos,
            steps,
            depth,
        ),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_chain_context_f3(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    f3: &skrifa::raw::tables::layout::ChainedSequenceContextFormat3<'_>,
    slots: &mut Vec<GlyphSlot>,
    pos: usize,
    steps: &mut usize,
    depth: usize,
) -> Option<usize> {
    let mut cursor = pos;
    for cov_res in f3.backtrack_coverages().iter() {
        let cov = cov_res.ok()?;
        cursor = prev_active_glyph(gdef, flag, mark_set, cursor, |j| slots[j].glyph_id)?;
        cov.get(GlyphId16::new(slots[cursor].glyph_id.to_u32() as u16))?;
    }
    let input_covs = f3.input_coverages();
    let mut matched = Vec::with_capacity(input_covs.len());
    cursor = pos;
    for (k, cov_res) in input_covs.iter().enumerate() {
        let cov = cov_res.ok()?;
        let idx = if k == 0 {
            pos
        } else {
            next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
                slots[j].glyph_id
            })?
        };
        cov.get(GlyphId16::new(slots[idx].glyph_id.to_u32() as u16))?;
        matched.push(idx);
        cursor = idx;
    }
    for cov_res in f3.lookahead_coverages().iter() {
        let cov = cov_res.ok()?;
        cursor = next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
            slots[j].glyph_id
        })?;
        cov.get(GlyphId16::new(slots[cursor].glyph_id.to_u32() as u16))?;
    }
    apply_seq_records(
        gdef,
        lookup_list,
        f3.seq_lookup_records(),
        &matched,
        slots,
        steps,
        depth,
    );
    Some(matched.len())
}

fn match_input_gids(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    pos: usize,
    seq: &[GlyphId16],
) -> Option<Vec<usize>> {
    let mut matched = vec![pos];
    let mut cursor = pos;
    for &expected in seq {
        cursor = next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
            slots[j].glyph_id
        })?;
        if slots[cursor].glyph_id != GlyphId::from(expected) {
            return None;
        }
        matched.push(cursor);
    }
    Some(matched)
}

fn match_backtrack_gids(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    pos: usize,
    seq: &[GlyphId16],
) -> bool {
    let mut cursor = pos;
    for &expected in seq {
        let Some(prev) = prev_active_glyph(gdef, flag, mark_set, cursor, |j| slots[j].glyph_id)
        else {
            return false;
        };
        if slots[prev].glyph_id != GlyphId::from(expected) {
            return false;
        }
        cursor = prev;
    }
    true
}

fn match_lookahead_gids(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    last_input: usize,
    seq: &[GlyphId16],
) -> bool {
    let mut cursor = last_input;
    for &expected in seq {
        let Some(next) = next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
            slots[j].glyph_id
        }) else {
            return false;
        };
        if slots[next].glyph_id != GlyphId::from(expected) {
            return false;
        }
        cursor = next;
    }
    true
}

fn match_input_classes(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    pos: usize,
    class_def: &skrifa::raw::tables::layout::ClassDef<'_>,
    classes: &[u16],
) -> Option<Vec<usize>> {
    let mut matched = vec![pos];
    let mut cursor = pos;
    for &expected in classes {
        cursor = next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
            slots[j].glyph_id
        })?;
        let gid = GlyphId16::new(slots[cursor].glyph_id.to_u32() as u16);
        if class_def.get(gid) != u32::from(expected) {
            return None;
        }
        matched.push(cursor);
    }
    Some(matched)
}

fn match_backtrack_classes(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    pos: usize,
    class_def: &skrifa::raw::tables::layout::ClassDef<'_>,
    classes: &[u16],
) -> bool {
    let mut cursor = pos;
    for &expected in classes {
        let Some(prev) = prev_active_glyph(gdef, flag, mark_set, cursor, |j| slots[j].glyph_id)
        else {
            return false;
        };
        let gid = GlyphId16::new(slots[prev].glyph_id.to_u32() as u16);
        if class_def.get(gid) != u32::from(expected) {
            return false;
        }
        cursor = prev;
    }
    true
}

fn match_lookahead_classes(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    slots: &[GlyphSlot],
    last_input: usize,
    class_def: &skrifa::raw::tables::layout::ClassDef<'_>,
    classes: &[u16],
) -> bool {
    let mut cursor = last_input;
    for &expected in classes {
        let Some(next) = next_active_glyph(gdef, flag, mark_set, slots.len(), cursor, |j| {
            slots[j].glyph_id
        }) else {
            return false;
        };
        let gid = GlyphId16::new(slots[next].glyph_id.to_u32() as u16);
        if class_def.get(gid) != u32::from(expected) {
            return false;
        }
        cursor = next;
    }
    true
}

fn apply_seq_records(
    gdef: Option<&Gdef<'_>>,
    lookup_list: &SubstitutionLookupList<'_>,
    records: &[SequenceLookupRecord],
    matched: &[usize],
    slots: &mut Vec<GlyphSlot>,
    steps: &mut usize,
    depth: usize,
) {
    for rec in records {
        if *steps >= MAX_LOOKUP_STEPS {
            break;
        }
        *steps += 1;
        let Some(&target_pos) = matched.get(usize::from(rec.sequence_index())) else {
            continue;
        };
        if target_pos >= slots.len() {
            continue;
        }
        let Ok(nested_lookup) = lookup_list
            .lookups()
            .get(usize::from(rec.lookup_list_index()))
        else {
            continue;
        };
        let Ok(nested_subs) = nested_lookup.subtables() else {
            continue;
        };
        let nested_flag = nested_lookup.lookup_flag();
        let nested_mark_set = nested_lookup.mark_filtering_set();
        let _ = apply_subtables_at(
            gdef,
            lookup_list,
            &nested_subs,
            nested_flag,
            nested_mark_set,
            slots,
            target_pos,
            steps,
            depth + 1,
        );
    }
}
