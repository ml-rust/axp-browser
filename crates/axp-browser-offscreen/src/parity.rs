//! Four-mode differential parity runner across `HumanDirect`, `AgentHeadless`,
//! `AgentHeaded`, and `Collaborative` execution paths with SHA-256 frame comparison.

use axp_browser_compositor::{CompositorFrameInput, composite_frame};
use axp_browser_ui::{
    ActorOrigin, ChromeLayout, CommandDispatcher, CommandOutcome, ControlRegistry, LayoutInput,
    TabLayoutItem, UiCommand, UiState, build_accesskit_tree, build_chrome_control_tree,
    command_for_hit, compute_chrome_layout,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::OffscreenError;
use crate::session::OffscreenWindow;

const PARITY_WINDOW_ID: u64 = 1;
const PARITY_TITLE: &str = "axp-browser";

/// Operating mode under differential parity verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityMode {
    /// Human direct interaction routed through `ActorOrigin::Human`.
    HumanDirect,
    /// Headless agent semantic dispatch routed through `ActorOrigin::Agent`.
    AgentHeadless,
    /// Headed/graphical agent path routing commands via `OffscreenWindow` control hit-tests.
    AgentHeaded,
    /// Alternating human/agent collaborative command sequence.
    Collaborative,
}

/// Comparable summary of `accesskit::TreeUpdate` (which does not derive `PartialEq`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A11yProjectionSummary {
    /// Total node count including the root window node.
    pub total_nodes: usize,
    /// Focused `accesskit::NodeId` raw value.
    pub focus_node_id: u64,
    /// Ordered `(node_id, label, selected)` tuples matching `TreeUpdate.nodes`.
    pub nodes: Vec<(u64, String, Option<bool>)>,
}

/// Complete canonical post-state snapshot for one [`ParityMode`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeSnapshot {
    /// Executed mode.
    pub mode: ParityMode,
    /// Final window-independent UI state after all commands.
    pub final_state: UiState,
    /// Per-command dispatch outcomes (compared ignoring `actor`).
    pub outcomes: Vec<CommandOutcome>,
    /// Final unified control tree built from `layout`.
    pub controls: ControlRegistry,
    /// Final computed chrome layout.
    pub layout: ChromeLayout,
    /// Comparable projection of `accesskit::TreeUpdate`.
    pub a11y: A11yProjectionSummary,
    /// Lowercase hex SHA-256 digest of `CompositedFrame::rgba`.
    pub frame_sha256: String,
}

/// Describes a divergence between baseline mode (`HumanDirect`) and another mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityMismatch {
    /// Mode that diverged from `HumanDirect`.
    pub mode: ParityMode,
    /// Divergent artifact (`"state"`, `"outcomes"`, `"controls"`, `"layout"`, `"a11y"`, `"frame_sha256"`).
    pub field: String,
    /// Concise mismatch description.
    pub detail: String,
}

/// Aggregate result across all four parity modes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DifferentialRunResult {
    /// Ordered snapshots for `[HumanDirect, AgentHeadless, AgentHeaded, Collaborative]`.
    pub snapshots: Vec<ModeSnapshot>,
    /// All cross-mode mismatches detected against `HumanDirect`.
    pub mismatches: Vec<ParityMismatch>,
    /// True when all four modes produced identical state, controls, layout, a11y, and frame SHA-256.
    pub passed: bool,
}

fn layout_input_from_ui_state(state: &UiState, window_id: u64) -> LayoutInput {
    let tabs = state
        .tabs
        .iter()
        .map(|&id| {
            let active = Some(id) == state.active_tab_id;
            TabLayoutItem {
                tab_id: id,
                title: format!("Tab {id}"),
                url: String::new(),
                active,
                agent_active: state.agent_active && active,
            }
        })
        .collect();

    LayoutInput {
        window_id,
        sidebar_mode: state.sidebar_mode,
        tabs,
        omnibox_text: state.omnibox_text.clone(),
        omnibox_focused: state.omnibox_focused,
        active_profile_name: state.active_profile_id.clone(),
        profile_switcher_open: state.profile_switcher_open,
        devtools_open: state.devtools_open,
        devtools_active_tab: state.devtools_active_tab,
        theme_dark: state.theme_dark,
        revision: state.revision,
        ..LayoutInput::default()
    }
}

fn actor_for_step(mode: ParityMode, index: usize) -> ActorOrigin {
    match mode {
        ParityMode::HumanDirect => ActorOrigin::Human,
        ParityMode::AgentHeadless | ParityMode::AgentHeaded => ActorOrigin::Agent,
        ParityMode::Collaborative => {
            if index.is_multiple_of(2) {
                ActorOrigin::Human
            } else {
                ActorOrigin::Agent
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn summarize_a11y(registry: &ControlRegistry) -> A11yProjectionSummary {
    let tree = build_accesskit_tree(registry, PARITY_TITLE);
    let nodes = tree
        .nodes
        .iter()
        .map(|(id, node)| {
            (
                id.0,
                node.label().unwrap_or_default().to_owned(),
                node.is_selected(),
            )
        })
        .collect();
    A11yProjectionSummary {
        total_nodes: tree.nodes.len(),
        focus_node_id: tree.focus.0,
        nodes,
    }
}

fn run_single_mode(
    mode: ParityMode,
    commands: &[UiCommand],
    width: u32,
    height: u32,
) -> Result<ModeSnapshot, OffscreenError> {
    let mut dispatcher = CommandDispatcher::new(UiState::default());
    let mut outcomes = Vec::with_capacity(commands.len());
    let mut window = (mode == ParityMode::AgentHeaded)
        .then(|| OffscreenWindow::new(PARITY_WINDOW_ID, width, height));

    for (idx, cmd) in commands.iter().enumerate() {
        let actor = actor_for_step(mode, idx);
        if let Some(win) = window.as_mut() {
            win.set_layout_input(layout_input_from_ui_state(
                dispatcher.state(),
                PARITY_WINDOW_ID,
            ));
            if let Some(ctrl) = win
                .control_tree
                .nodes()
                .iter()
                .find(|n| n.command.as_deref() == Some(cmd.canonical_name()))
            {
                let (cx, cy) = ctrl.bounds.center();
                let hit = win.apply_click(cx, cy);
                let hit_cmd = command_for_hit(&hit);
                if hit_cmd.as_ref().map(UiCommand::canonical_name) != Some(cmd.canonical_name()) {
                    return Err(OffscreenError::UnknownControl(format!(
                        "hit target {hit:?} resolved to {:?}, expected {}",
                        hit_cmd.as_ref().map(UiCommand::canonical_name),
                        cmd.canonical_name()
                    )));
                }
            }
        }
        let outcome = dispatcher.dispatch(cmd.clone(), actor)?;
        outcomes.push(outcome);
    }

    let state = dispatcher.state();
    let layout_input = layout_input_from_ui_state(state, PARITY_WINDOW_ID);
    let layout = compute_chrome_layout(&layout_input, width, height);
    let controls = build_chrome_control_tree(&layout, &layout_input);
    let a11y = summarize_a11y(&controls);
    let frame = if let Some(win) = window.as_mut() {
        win.set_layout_input(layout_input);
        win.render_frame()?
    } else {
        composite_frame(&CompositorFrameInput {
            width,
            height,
            layout_input: &layout_input,
            web_panes: &[],
            overlays: &[],
            frame_rev: state.revision,
        })?
    };
    let frame_sha256 = sha256_hex(&frame.rgba);

    Ok(ModeSnapshot {
        mode,
        final_state: state.clone(),
        outcomes,
        controls,
        layout,
        a11y,
        frame_sha256,
    })
}

fn outcomes_match(left: &[CommandOutcome], right: &[CommandOutcome]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right.iter()).all(|(a, b)| {
            a.command == b.command
                && a.applied == b.applied
                && a.prev_revision == b.prev_revision
                && a.new_revision == b.new_revision
                && a.changed_uris == b.changed_uris
        })
}

fn compare_snapshot(
    baseline: &ModeSnapshot,
    candidate: &ModeSnapshot,
    out: &mut Vec<ParityMismatch>,
) {
    if baseline.final_state != candidate.final_state {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "state".to_owned(),
            detail: "final UiState diverged from HumanDirect".to_owned(),
        });
    }
    if !outcomes_match(&baseline.outcomes, &candidate.outcomes) {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "outcomes".to_owned(),
            detail: "dispatch outcomes diverged from HumanDirect".to_owned(),
        });
    }
    if baseline.controls != candidate.controls {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "controls".to_owned(),
            detail: "ControlRegistry diverged from HumanDirect".to_owned(),
        });
    }
    if baseline.layout != candidate.layout {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "layout".to_owned(),
            detail: "ChromeLayout diverged from HumanDirect".to_owned(),
        });
    }
    if baseline.a11y != candidate.a11y {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "a11y".to_owned(),
            detail: "AccessKit projection summary diverged from HumanDirect".to_owned(),
        });
    }
    if baseline.frame_sha256 != candidate.frame_sha256 {
        out.push(ParityMismatch {
            mode: candidate.mode,
            field: "frame_sha256".to_owned(),
            detail: format!(
                "frame hash {} != baseline {}",
                candidate.frame_sha256, baseline.frame_sha256
            ),
        });
    }
}

/// Execute `commands` across all four [`ParityMode`]s and verify canonical equivalence.
///
/// # Errors
/// Propagates [`OffscreenError`] on frame composition failure or invalid command dispatch.
pub fn run_four_mode_differential(
    commands: &[UiCommand],
    width: u32,
    height: u32,
) -> Result<DifferentialRunResult, OffscreenError> {
    let modes = [
        ParityMode::HumanDirect,
        ParityMode::AgentHeadless,
        ParityMode::AgentHeaded,
        ParityMode::Collaborative,
    ];
    let mut snapshots = Vec::with_capacity(modes.len());
    for mode in modes {
        snapshots.push(run_single_mode(mode, commands, width, height)?);
    }

    let mut mismatches = Vec::new();
    if let Some(baseline) = snapshots.first() {
        for candidate in &snapshots[1..] {
            compare_snapshot(baseline, candidate, &mut mismatches);
        }
    }

    let passed = mismatches.is_empty();
    Ok(DifferentialRunResult {
        snapshots,
        mismatches,
        passed,
    })
}
