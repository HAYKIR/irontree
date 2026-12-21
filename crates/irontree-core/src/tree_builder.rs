use crate::insights;
use crate::model::{
    EngineKind, ExtStats, NO_NODE, Node, NodeFlags, ScanPhase, ScanProgress, ScanStats, ScanTree,
    StringArena, extract_extension,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::path::PathBuf;

/// Interns lowercase file extensions into compact `u16` IDs (`0` = none / dir).
pub struct ExtInterner {
    map: FxHashMap<String, u16>,
    list: Vec<String>,
}

impl ExtInterner {
    pub fn new() -> Self {
        Self {
            map: FxHashMap::default(),
            list: vec![String::new()], // 0 = no extension / directory
        }
    }

    #[inline]
    pub fn intern_for_name(&mut self, name: &str, is_dir: bool) -> u16 {
        if is_dir {
            return 0;
        }
        let Some(ext) = extract_extension(name) else {
            return 0;
        };
        if let Some(&id) = self.map.get(&ext) {
            return id;
        }
        if self.list.len() >= u16::MAX as usize {
            return 0;
        }
        let id = self.list.len() as u16;
        self.map.insert(ext.clone(), id);
        self.list.push(ext);
        id
    }

    pub fn into_vec(self) -> Vec<String> {
        self.list
    }
}

impl Default for ExtInterner {
    fn default() -> Self {
        Self::new()
    }
}

/// Finalizes a flat `Vec<Node>` where `node.parent` links are already set:
/// 1. Builds contiguous CSR `children: Vec<u32>` with a single allocation.
/// 2. Runs BFS from `root_index` to guarantee cycle-free reachability.
/// 3. Aggregates `logical_size`, `allocated_size`, `file_count`, `dir_count` bottom-up.
/// 4. Sorts every directory's children slice by `allocated_size DESC`.
/// 5. Computes per-extension statistics (`ExtStats`) and `InsightsReport`.
#[allow(clippy::too_many_arguments)]
pub fn finalize_tree(
    root_path: PathBuf,
    root_index: u32,
    engine: EngineKind,
    fallback_reason: Option<String>,
    mut nodes: Vec<Node>,
    strings: StringArena,
    extensions: Vec<String>,
    mut stats: ScanStats,
    progress: &ScanProgress,
) -> ScanTree {
    progress.set_phase(ScanPhase::BuildingTree);

    let n = nodes.len();
    // 1. Count direct children per parent
    for i in 0..n {
        if i as u32 == root_index {
            nodes[i].parent = NO_NODE;
            continue;
        }
        let p = nodes[i].parent;
        if p != NO_NODE && (p as usize) < n && p != i as u32 {
            nodes[p as usize].children_len = nodes[p as usize].children_len.saturating_add(1);
        } else {
            nodes[i].parent = NO_NODE;
        }
    }

    // 2. Prefix sums -> children_start
    let mut cursor = 0u32;
    for node in &mut nodes {
        node.children_start = cursor;
        cursor = cursor.saturating_add(node.children_len);
    }

    let mut children = vec![0u32; cursor as usize];
    let mut write_pos: Vec<u32> = nodes.iter().map(|node| node.children_start).collect();

    for (i, node) in nodes.iter().enumerate() {
        let p = node.parent;
        if p != NO_NODE && (p as usize) < n {
            let slot = write_pos[p as usize] as usize;
            if slot < children.len() {
                children[slot] = i as u32;
                write_pos[p as usize] += 1;
            }
        }
    }
    drop(write_pos);

    // 3. BFS from root_index (guarantees only reachable nodes are aggregated, immune to cycles)
    let mut order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    if (root_index as usize) < n {
        visited[root_index as usize] = true;
        order.push(root_index);
    }
    let mut head = 0usize;
    while head < order.len() {
        let cur = order[head];
        head += 1;
        let node = &nodes[cur as usize];
        let start = node.children_start as usize;
        let end = start + node.children_len as usize;
        if end <= children.len() {
            for &ch in &children[start..end] {
                if !visited[ch as usize] {
                    visited[ch as usize] = true;
                    order.push(ch);
                }
            }
        }
    }

    // 4. Reset directory aggregate accumulators & aggregate bottom-up
    for &idx in &order {
        let node = &mut nodes[idx as usize];
        if node.flags.is_dir() {
            node.logical_size = 0;
            node.allocated_size = 0;
            node.file_count = 0;
            node.dir_count = 0;
        } else {
            node.file_count = 1;
            node.dir_count = 0;
        }
    }

    // Extension stats accumulators (indexed directly by ext_id)
    let ext_count = extensions.len();
    let mut ext_files = vec![0u64; ext_count];
    let mut ext_logical = vec![0u64; ext_count];
    let mut ext_alloc = vec![0u64; ext_count];

    let mut total_files = 0u64;
    let mut total_dirs = 0u64;
    let mut compressed_files = 0u64;
    let mut compression_saved = 0u64;
    let mut sparse_files = 0u64;
    let mut ads_files = 0u64;
    let mut cloud_only_count = 0u64;
    let mut cloud_only_logical = 0u64;
    let mut reparse_count = 0u64;

    for &idx in order.iter().rev() {
        let node = nodes[idx as usize];
        if node.flags.contains(NodeFlags::IS_REPARSE_POINT) {
            reparse_count += 1;
        }

        if !node.flags.is_dir() {
            total_files += 1;
            let eid = (node.ext_id as usize).min(ext_count.saturating_sub(1));
            ext_files[eid] += 1;
            ext_logical[eid] += node.logical_size;
            ext_alloc[eid] += node.allocated_size;

            if node.flags.is_cloud_only() {
                cloud_only_count += 1;
                cloud_only_logical += node.logical_size;
            } else if !node.flags.is_hardlink_deduped() {
                if node.flags.contains(NodeFlags::IS_COMPRESSED) {
                    compressed_files += 1;
                    if node.logical_size > node.allocated_size {
                        compression_saved += node.logical_size - node.allocated_size;
                    }
                }
                if node.flags.contains(NodeFlags::IS_SPARSE) {
                    sparse_files += 1;
                }
            }
            if node.flags.contains(NodeFlags::HAS_ADS) {
                ads_files += 1;
            }
        } else if idx != root_index {
            total_dirs += 1;
        }

        let p = node.parent;
        if p != NO_NODE && idx != root_index && visited[p as usize] {
            let parent_node = &mut nodes[p as usize];
            parent_node.logical_size = parent_node.logical_size.saturating_add(node.logical_size);
            parent_node.allocated_size = parent_node
                .allocated_size
                .saturating_add(node.allocated_size);
            parent_node.file_count = parent_node.file_count.saturating_add(node.file_count);
            parent_node.dir_count = parent_node
                .dir_count
                .saturating_add(node.dir_count)
                .saturating_add(u32::from(node.flags.is_dir()));
        }
    }

    // 5. Sort every directory's children slice in parallel across all CPU cores (100% safe disjoint splits!)
    {
        let mut slices: Vec<&mut [u32]> = Vec::new();
        let mut rest = children.as_mut_slice();
        for node in &nodes {
            let len = node.children_len as usize;
            if len == 0 {
                continue;
            }
            if len <= rest.len() {
                let (head, tail) = rest.split_at_mut(len);
                if len > 1 {
                    slices.push(head);
                }
                rest = tail;
            }
        }
        let nodes_ref = &nodes;
        slices.into_par_iter().for_each(|slice| {
            slice.sort_unstable_by(|&a, &b| {
                let na = &nodes_ref[a as usize];
                let nb = &nodes_ref[b as usize];
                nb.allocated_size
                    .cmp(&na.allocated_size)
                    .then_with(|| nb.logical_size.cmp(&na.logical_size))
            });
        });
    }

    // 6. Build ExtStats sorted by allocated_size DESC
    let mut ext_stats: Vec<ExtStats> = Vec::with_capacity(ext_count);
    for (i, ext_name) in extensions.iter().enumerate() {
        if ext_files[i] > 0 {
            ext_stats.push(ExtStats {
                ext_id: i as u16,
                extension: if ext_name.is_empty() {
                    "(no ext)".to_string()
                } else {
                    format!(".{}", ext_name)
                },
                file_count: ext_files[i],
                logical_size: ext_logical[i],
                allocated_size: ext_alloc[i],
            });
        }
    }
    ext_stats.sort_unstable_by(|a, b| {
        b.allocated_size
            .cmp(&a.allocated_size)
            .then_with(|| b.logical_size.cmp(&a.logical_size))
    });

    // Update final stats
    if (root_index as usize) < n {
        stats.total_logical_bytes = nodes[root_index as usize].logical_size;
        stats.total_allocated_bytes = nodes[root_index as usize].allocated_size;
    }
    stats.total_files = total_files;
    stats.total_dirs = total_dirs;
    stats.compressed_files_count = compressed_files;
    stats.compression_saved_bytes = compression_saved;
    stats.sparse_files_count = sparse_files;
    stats.ads_files_count = ads_files;
    stats.cloud_only_count = cloud_only_count;
    stats.cloud_only_logical_bytes = cloud_only_logical;
    stats.reparse_points_count = reparse_count;

    let mut tree = ScanTree {
        root_path,
        root_index,
        engine,
        fallback_reason,
        nodes,
        children,
        strings,
        extensions,
        ext_stats,
        stats,
        insights: Default::default(),
    };

    tree.stats.arena_memory_bytes = tree.estimated_memory_bytes();

    progress.set_phase(ScanPhase::AnalyzingInsights);
    tree.insights = insights::compute_insights(&tree, &order);

    tree.stats.elapsed_ms = progress.elapsed().as_millis() as u64;
    progress.set_phase(ScanPhase::Complete);

    tree
}

/// Combines multiple independent `ScanTree` instances (e.g. `C:\`, `D:\`, ...) into a single
/// unified virtual-root `ScanTree` (`root_path = ""`, node 0 = `root_label`), recomputing
/// CSR children, combined extension stats, and cross-drive insights.
pub fn merge_scan_trees(
    root_label: &str,
    trees: Vec<ScanTree>,
    progress: &ScanProgress,
) -> ScanTree {
    progress.set_phase(ScanPhase::BuildingTree);

    let total_nodes: usize = trees.iter().map(|t| t.nodes.len()).sum::<usize>() + 1;
    let total_str_bytes: usize =
        trees.iter().map(|t| t.strings.byte_len()).sum::<usize>() + root_label.len() + 64;

    let mut nodes = Vec::with_capacity(total_nodes);
    let mut strings = StringArena::with_capacity(total_str_bytes);
    let mut interner = ExtInterner::new();

    let (r_off, r_len) = strings.push(root_label);
    nodes.push(Node {
        parent: NO_NODE,
        name_offset: r_off,
        name_len: r_len,
        flags: NodeFlags::IS_DIR,
        ..Default::default()
    });

    let mut combined_stats = ScanStats::default();
    let mut fallback_notes: Vec<String> = Vec::new();
    let mut any_mft = false;
    let mut fallback_engine = EngineKind::WindowsParallel;

    for tree in &trees {
        if tree.engine == EngineKind::NtfsRawMft {
            any_mft = true;
        } else {
            fallback_engine = tree.engine;
        }
        if let Some(reason) = &tree.fallback_reason
            && !fallback_notes.iter().any(|r| r == reason)
        {
            fallback_notes.push(reason.clone());
        }

        combined_stats.hardlink_deduped_count = combined_stats
            .hardlink_deduped_count
            .saturating_add(tree.stats.hardlink_deduped_count);
        combined_stats.hardlink_saved_bytes = combined_stats
            .hardlink_saved_bytes
            .saturating_add(tree.stats.hardlink_saved_bytes);
        combined_stats.access_denied_count = combined_stats
            .access_denied_count
            .saturating_add(tree.stats.access_denied_count);
        combined_stats.mft_records_total = combined_stats
            .mft_records_total
            .saturating_add(tree.stats.mft_records_total);
        combined_stats.mft_bytes_read = combined_stats
            .mft_bytes_read
            .saturating_add(tree.stats.mft_bytes_read);
        combined_stats.volume_total_bytes = combined_stats
            .volume_total_bytes
            .saturating_add(tree.stats.volume_total_bytes);
        combined_stats.volume_free_bytes = combined_stats
            .volume_free_bytes
            .saturating_add(tree.stats.volume_free_bytes);

        let base = nodes.len() as u32;
        for (old_idx, old_node) in tree.nodes.iter().enumerate() {
            let is_sub_root = old_idx as u32 == tree.root_index;
            let name = if is_sub_root {
                tree.root_path.to_string_lossy().into_owned()
            } else {
                tree.strings
                    .get(old_node.name_offset, old_node.name_len)
                    .to_string()
            };
            let (off, len) = strings.push(&name);
            let ext_id = if old_node.flags.is_dir() {
                0
            } else {
                interner.intern_for_name(&name, false)
            };
            let new_parent = if is_sub_root {
                0
            } else if old_node.parent != NO_NODE {
                base + old_node.parent
            } else {
                NO_NODE
            };

            nodes.push(Node {
                logical_size: old_node.logical_size,
                allocated_size: old_node.allocated_size,
                modified_unix: old_node.modified_unix,
                parent: new_parent,
                children_start: 0,
                children_len: 0,
                name_offset: off,
                file_count: old_node.file_count,
                dir_count: old_node.dir_count,
                name_len: len,
                ext_id,
                ads_count: old_node.ads_count,
                hardlink_count: old_node.hardlink_count,
                flags: old_node.flags,
            });
        }
    }

    let engine = if any_mft {
        EngineKind::NtfsRawMft
    } else {
        fallback_engine
    };
    let fallback_reason = if fallback_notes.is_empty() {
        None
    } else {
        Some(fallback_notes.join(" | "))
    };

    finalize_tree(
        PathBuf::new(),
        0,
        engine,
        fallback_reason,
        nodes,
        strings,
        interner.into_vec(),
        combined_stats,
        progress,
    )
}

/// Replaces the subtree under `target_dir_idx` inside `base` with the freshly scanned
/// `fresh_subtree`, compactly reclaiming stale nodes and recomputing exact ancestor totals,
/// extension stats, and insights. Returns `(new_tree, remapped_target_dir_idx)`.
pub fn rebuild_with_replaced_subtree(
    base: &ScanTree,
    target_dir_idx: u32,
    fresh_subtree: &ScanTree,
    progress: &ScanProgress,
) -> (ScanTree, u32) {
    progress.set_phase(ScanPhase::BuildingTree);

    let old_n = base.nodes.len();
    let mut skip_descendant = vec![false; old_n];

    // Mark ALL strict descendants of `target_dir_idx` (keeping `target_dir_idx` itself!)
    if (target_dir_idx as usize) < old_n {
        let mut stack: Vec<u32> = base.children_of(target_dir_idx).to_vec();
        while let Some(cur) = stack.pop() {
            let cu = cur as usize;
            if cu < old_n && !skip_descendant[cu] {
                skip_descendant[cu] = true;
                for &ch in base.children_of(cur) {
                    stack.push(ch);
                }
            }
        }
    }

    let cap_nodes = old_n + fresh_subtree.nodes.len();
    let cap_str = base.strings.byte_len() + fresh_subtree.strings.byte_len();
    let mut nodes = Vec::with_capacity(cap_nodes);
    let mut strings = StringArena::with_capacity(cap_str);
    let mut interner = ExtInterner::new();
    let mut old_to_new = vec![NO_NODE; old_n];

    // 1. Copy surviving nodes from `base` (excluding deleted nodes & old descendants of target)
    for (old_i, old_node) in base.nodes.iter().enumerate() {
        if skip_descendant[old_i] || old_node.flags.is_deleted() {
            continue;
        }
        let new_i = nodes.len() as u32;
        old_to_new[old_i] = new_i;
        let name = base.strings.get(old_node.name_offset, old_node.name_len);
        let (off, len) = strings.push(name);
        let ext_id = if old_node.flags.is_dir() {
            0
        } else {
            interner.intern_for_name(name, false)
        };
        let modified_unix = if old_i as u32 == target_dir_idx
            && (fresh_subtree.root_index as usize) < fresh_subtree.nodes.len()
            && fresh_subtree.nodes[fresh_subtree.root_index as usize].modified_unix > 0
        {
            fresh_subtree.nodes[fresh_subtree.root_index as usize].modified_unix
        } else {
            old_node.modified_unix
        };

        nodes.push(Node {
            logical_size: old_node.logical_size,
            allocated_size: old_node.allocated_size,
            modified_unix,
            parent: old_node.parent, // remapped in pass 2
            children_start: 0,
            children_len: 0,
            name_offset: off,
            file_count: old_node.file_count,
            dir_count: old_node.dir_count,
            name_len: len,
            ext_id,
            ads_count: old_node.ads_count,
            hardlink_count: old_node.hardlink_count,
            flags: old_node.flags,
        });
    }

    // Remap parent links among surviving base nodes
    for node in &mut nodes {
        if node.parent != NO_NODE && (node.parent as usize) < old_n {
            node.parent = old_to_new[node.parent as usize];
        } else {
            node.parent = NO_NODE;
        }
    }

    let new_root = old_to_new
        .get(base.root_index as usize)
        .copied()
        .unwrap_or(0);
    let new_target = old_to_new
        .get(target_dir_idx as usize)
        .copied()
        .unwrap_or(new_root);

    // 2. Append all descendants from `fresh_subtree` wired directly under `new_target`
    let fresh_n = fresh_subtree.nodes.len();
    let mut fresh_to_new = vec![NO_NODE; fresh_n];
    if (fresh_subtree.root_index as usize) < fresh_n {
        fresh_to_new[fresh_subtree.root_index as usize] = new_target;
    }

    let fresh_start = nodes.len();
    for (fi, fnode) in fresh_subtree.nodes.iter().enumerate() {
        if fi as u32 == fresh_subtree.root_index || fnode.flags.is_deleted() {
            continue;
        }
        let new_i = nodes.len() as u32;
        fresh_to_new[fi] = new_i;
        let name = fresh_subtree.strings.get(fnode.name_offset, fnode.name_len);
        let (off, len) = strings.push(name);
        let ext_id = if fnode.flags.is_dir() {
            0
        } else {
            interner.intern_for_name(name, false)
        };
        nodes.push(Node {
            logical_size: fnode.logical_size,
            allocated_size: fnode.allocated_size,
            modified_unix: fnode.modified_unix,
            parent: fnode.parent, // remapped below
            children_start: 0,
            children_len: 0,
            name_offset: off,
            file_count: fnode.file_count,
            dir_count: fnode.dir_count,
            name_len: len,
            ext_id,
            ads_count: fnode.ads_count,
            hardlink_count: fnode.hardlink_count,
            flags: fnode.flags,
        });
    }

    for node in &mut nodes[fresh_start..] {
        if node.parent != NO_NODE && (node.parent as usize) < fresh_n {
            node.parent = fresh_to_new[node.parent as usize];
        } else {
            node.parent = NO_NODE;
        }
    }

    let stats = ScanStats {
        hardlink_deduped_count: base.stats.hardlink_deduped_count,
        hardlink_saved_bytes: base.stats.hardlink_saved_bytes,
        access_denied_count: base.stats.access_denied_count,
        mft_records_total: base.stats.mft_records_total,
        mft_bytes_read: base.stats.mft_bytes_read,
        volume_total_bytes: base.stats.volume_total_bytes,
        volume_free_bytes: base.stats.volume_free_bytes,
        ..Default::default()
    };

    let rebuilt = finalize_tree(
        base.root_path.clone(),
        new_root,
        base.engine,
        base.fallback_reason.clone(),
        nodes,
        strings,
        interner.into_vec(),
        stats,
        progress,
    );

    (rebuilt, new_target)
}
