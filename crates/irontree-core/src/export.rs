use crate::format::format_timestamp;
use crate::model::{EngineKind, NodeFlags, ScanStats, ScanTree};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// Exports the full scan tree to a WizTree-compatible CSV file (with extra Allocated & Flags columns).
pub fn export_csv(tree: &ScanTree, out_path: &Path) -> Result<u64, String> {
    let file = File::create(out_path).map_err(|e| format!("Failed to create CSV: {}", e))?;
    let mut w = BufWriter::with_capacity(256 * 1024, file);

    writeln!(
        w,
        "Path,Type,AllocatedBytes,LogicalBytes,Files,Folders,Modified,Hardlinks,ADS,Flags"
    )
    .map_err(|e| e.to_string())?;

    let mut rows = 0u64;
    let mut stack = vec![tree.root_index];
    while let Some(idx) = stack.pop() {
        let node = &tree.nodes[idx as usize];
        if node.flags.is_deleted() {
            continue;
        }
        let path = tree.full_path_string(idx);
        let kind = if node.flags.is_dir() { "DIR" } else { "FILE" };
        let flags_str = flags_to_csv_string(node.flags);
        writeln!(
            w,
            "{},{},{},{},{},{},{},{},{},{}",
            csv_escape(&path),
            kind,
            node.allocated_size,
            node.logical_size,
            node.file_count,
            node.dir_count,
            format_timestamp(node.modified_unix),
            node.hardlink_count,
            node.ads_count,
            flags_str
        )
        .map_err(|e| e.to_string())?;
        rows += 1;

        let children = tree.children_of(idx);
        for &ch in children.iter().rev() {
            stack.push(ch);
        }
    }

    w.flush().map_err(|e| e.to_string())?;
    Ok(rows)
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn flags_to_csv_string(f: NodeFlags) -> String {
    let mut tags = Vec::new();
    if f.contains(NodeFlags::IS_COMPRESSED) {
        tags.push("CMP");
    }
    if f.contains(NodeFlags::IS_SPARSE) {
        tags.push("SPR");
    }
    if f.contains(NodeFlags::IS_ENCRYPTED) {
        tags.push("ENC");
    }
    if f.contains(NodeFlags::IS_HIDDEN) {
        tags.push("HID");
    }
    if f.contains(NodeFlags::IS_SYSTEM) {
        tags.push("SYS");
    }
    if f.contains(NodeFlags::IS_REPARSE_POINT) {
        tags.push("REP");
    }
    if f.contains(NodeFlags::IS_CLOUD_ONLY) {
        tags.push("CLD");
    }
    if f.contains(NodeFlags::HAS_ADS) {
        tags.push("ADS");
    }
    if f.contains(NodeFlags::IS_HARDLINK_DEDUPED) {
        tags.push("HL_DEDUP");
    }
    tags.join("|")
}

/// Compact serializable Snapshot of a scan for historical comparison ("What grew on my drive?").
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub created_unix: i64,
    pub root_path: String,
    pub engine: EngineKind,
    pub stats: ScanStats,
    pub min_entry_bytes: u64,
    pub entries: Vec<SnapshotEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub path: String,
    pub is_dir: bool,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub file_count: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffKind {
    Added,
    Removed,
    Grew,
    Shrank,
}

impl DiffKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "NEW",
            Self::Removed => "DELETED",
            Self::Grew => "GREW",
            Self::Shrank => "SHRANK",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffItem {
    pub path: String,
    pub is_dir: bool,
    pub kind: DiffKind,
    pub old_allocated: u64,
    pub new_allocated: u64,
    pub delta_allocated: i64,
    pub old_files: u32,
    pub new_files: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SnapshotDiffReport {
    pub baseline_root: String,
    pub baseline_created_unix: i64,
    pub net_delta_allocated: i64,
    pub total_added_bytes: u64,
    pub total_removed_bytes: u64,
    pub items: Vec<DiffItem>,
}

/// Captures a compact snapshot of all folders and significant files (`>= min_entry_bytes`).
pub fn create_snapshot(tree: &ScanTree, min_entry_bytes: u64) -> Snapshot {
    let mut entries = Vec::new();
    for (idx, node) in tree.nodes.iter().enumerate() {
        if node.flags.is_deleted() {
            continue;
        }
        if node.allocated_size >= min_entry_bytes || idx as u32 == tree.root_index {
            entries.push(SnapshotEntry {
                path: tree.full_path_string(idx as u32),
                is_dir: node.flags.is_dir(),
                allocated_size: node.allocated_size,
                logical_size: node.logical_size,
                file_count: node.file_count,
            });
        }
    }
    Snapshot {
        version: 1,
        created_unix: chrono::Utc::now().timestamp(),
        root_path: tree.root_path.to_string_lossy().into_owned(),
        engine: tree.engine,
        stats: tree.stats.clone(),
        min_entry_bytes,
        entries,
    }
}

pub fn save_snapshot(
    tree: &ScanTree,
    out_path: &Path,
    min_entry_bytes: u64,
) -> Result<usize, String> {
    let snap = create_snapshot(tree, min_entry_bytes);
    let count = snap.entries.len();
    let file = File::create(out_path).map_err(|e| format!("Failed to create snapshot: {}", e))?;
    let writer = BufWriter::new(file);
    serde_json::to_writer(writer, &snap)
        .map_err(|e| format!("Failed to serialize snapshot: {}", e))?;
    Ok(count)
}

pub fn load_snapshot(path: &Path) -> Result<Snapshot, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open snapshot: {}", e))?;
    let reader = std::io::BufReader::new(file);
    serde_json::from_reader(reader).map_err(|e| format!("Invalid snapshot file: {}", e))
}

/// Compares a baseline `Snapshot` against the current `ScanTree`.
pub fn diff_snapshot_against_tree(
    baseline: &Snapshot,
    current: &ScanTree,
    min_delta_bytes: u64,
) -> SnapshotDiffReport {
    let cur_snap = create_snapshot(current, baseline.min_entry_bytes.min(1024 * 1024));

    let mut old_map: FxHashMap<&str, &SnapshotEntry> =
        FxHashMap::with_capacity_and_hasher(baseline.entries.len(), Default::default());
    for e in &baseline.entries {
        old_map.insert(e.path.as_str(), e);
    }

    let mut new_map: FxHashMap<&str, &SnapshotEntry> =
        FxHashMap::with_capacity_and_hasher(cur_snap.entries.len(), Default::default());
    for e in &cur_snap.entries {
        new_map.insert(e.path.as_str(), e);
    }

    let mut items = Vec::new();
    let mut total_added = 0u64;
    let mut total_removed = 0u64;

    for (path, new_e) in &new_map {
        match old_map.get(path) {
            None => {
                if new_e.allocated_size >= min_delta_bytes {
                    if !new_e.is_dir {
                        total_added = total_added.saturating_add(new_e.allocated_size);
                    }
                    items.push(DiffItem {
                        path: (*path).to_string(),
                        is_dir: new_e.is_dir,
                        kind: DiffKind::Added,
                        old_allocated: 0,
                        new_allocated: new_e.allocated_size,
                        delta_allocated: new_e.allocated_size as i64,
                        old_files: 0,
                        new_files: new_e.file_count,
                    });
                }
            }
            Some(old_e) => {
                let delta = new_e.allocated_size as i64 - old_e.allocated_size as i64;
                if delta.unsigned_abs() >= min_delta_bytes {
                    let kind = if delta > 0 {
                        if !new_e.is_dir {
                            total_added = total_added.saturating_add(delta as u64);
                        }
                        DiffKind::Grew
                    } else {
                        if !new_e.is_dir {
                            total_removed = total_removed.saturating_add(delta.unsigned_abs());
                        }
                        DiffKind::Shrank
                    };
                    items.push(DiffItem {
                        path: (*path).to_string(),
                        is_dir: new_e.is_dir,
                        kind,
                        old_allocated: old_e.allocated_size,
                        new_allocated: new_e.allocated_size,
                        delta_allocated: delta,
                        old_files: old_e.file_count,
                        new_files: new_e.file_count,
                    });
                }
            }
        }
    }

    for (path, old_e) in &old_map {
        if !new_map.contains_key(path) && old_e.allocated_size >= min_delta_bytes {
            if !old_e.is_dir {
                total_removed = total_removed.saturating_add(old_e.allocated_size);
            }
            items.push(DiffItem {
                path: (*path).to_string(),
                is_dir: old_e.is_dir,
                kind: DiffKind::Removed,
                old_allocated: old_e.allocated_size,
                new_allocated: 0,
                delta_allocated: -(old_e.allocated_size as i64),
                old_files: old_e.file_count,
                new_files: 0,
            });
        }
    }

    items.sort_unstable_by(|a, b| {
        b.delta_allocated
            .unsigned_abs()
            .cmp(&a.delta_allocated.unsigned_abs())
    });
    items.truncate(2000);

    let net_delta_allocated =
        current.stats.total_allocated_bytes as i64 - baseline.stats.total_allocated_bytes as i64;

    SnapshotDiffReport {
        baseline_root: baseline.root_path.clone(),
        baseline_created_unix: baseline.created_unix,
        net_delta_allocated,
        total_added_bytes: total_added,
        total_removed_bytes: total_removed,
        items,
    }
}

/// Exports a clean JSON summary report (ideal for CLI & automation pipelines).
pub fn export_json_summary(tree: &ScanTree, out_path: &Path, top_n: usize) -> Result<(), String> {
    #[derive(Serialize)]
    struct JsonSummary<'a> {
        root: String,
        engine: EngineKind,
        stats: &'a ScanStats,
        top_extensions: &'a [crate::model::ExtStats],
        top_children: Vec<SnapshotEntry>,
        insights: &'a crate::model::InsightsReport,
    }

    let top_children: Vec<SnapshotEntry> = tree
        .children_of(tree.root_index)
        .iter()
        .take(top_n)
        .map(|&idx| {
            let n = &tree.nodes[idx as usize];
            SnapshotEntry {
                path: tree.full_path_string(idx),
                is_dir: n.flags.is_dir(),
                allocated_size: n.allocated_size,
                logical_size: n.logical_size,
                file_count: n.file_count,
            }
        })
        .collect();

    let summary = JsonSummary {
        root: tree.root_path.to_string_lossy().into_owned(),
        engine: tree.engine,
        stats: &tree.stats,
        top_extensions: &tree.ext_stats[..tree.ext_stats.len().min(top_n)],
        top_children,
        insights: &tree.insights,
    };

    let file = File::create(out_path).map_err(|e| format!("Failed to create JSON: {}", e))?;
    serde_json::to_writer_pretty(BufWriter::new(file), &summary)
        .map_err(|e| format!("Failed to write JSON: {}", e))
}
