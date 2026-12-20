//! Patch node-count and tree-depth limit checks for `WireProjectionPatch`.

use std::collections::{HashMap, HashSet};

use crate::error::IpcError;
use crate::limits::{MAX_NODES_PER_PATCH, MAX_TREE_DEPTH};
use crate::messages::{NO_PARENT_SLOT, WireProjectionPatch};

/// Check `MAX_NODES_PER_PATCH` and `MAX_TREE_DEPTH` constraints on a patch.
pub fn check_patch_limits(patch: &WireProjectionPatch) -> Result<(), IpcError> {
    if patch.nodes.len() > MAX_NODES_PER_PATCH {
        return Err(IpcError::PatchTooLarge {
            limit: MAX_NODES_PER_PATCH,
            actual: patch.nodes.len(),
        });
    }
    let parent_map: HashMap<u32, u32> = patch
        .nodes
        .iter()
        .map(|node| (node.slot_index, node.parent_slot))
        .collect();
    let mut depths: HashMap<u32, usize> = HashMap::with_capacity(parent_map.len());
    for node in &patch.nodes {
        let depth = measure_patch_depth(node.slot_index, &parent_map, &mut depths)?;
        if depth > MAX_TREE_DEPTH {
            return Err(IpcError::TreeTooDeep {
                limit: MAX_TREE_DEPTH,
                actual: depth,
            });
        }
    }
    Ok(())
}

fn measure_patch_depth(
    start_slot: u32,
    parent_map: &HashMap<u32, u32>,
    depths: &mut HashMap<u32, usize>,
) -> Result<usize, IpcError> {
    if let Some(&cached) = depths.get(&start_slot) {
        return Ok(cached);
    }
    let mut chain: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut current = start_slot;
    let mut base_depth: usize = 0;

    loop {
        if let Some(&cached) = depths.get(&current) {
            base_depth = cached;
            break;
        }
        let Some(&parent) = parent_map.get(&current) else {
            break;
        };
        if !seen.insert(current) {
            // Stop without looping; host validity checking rejects cyclic links.
            break;
        }
        chain.push(current);
        if chain.len() > MAX_TREE_DEPTH {
            return Err(IpcError::TreeTooDeep {
                limit: MAX_TREE_DEPTH,
                actual: chain.len(),
            });
        }
        if parent == NO_PARENT_SLOT {
            break;
        }
        current = parent;
    }

    let mut depth = base_depth;
    for slot in chain.into_iter().rev() {
        depth = depth.saturating_add(1);
        depths.insert(slot, depth);
    }
    Ok(depth)
}
