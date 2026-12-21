use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

pub const NO_NODE: u32 = u32::MAX;

/// Bitflags describing NTFS / filesystem metadata attributes on a file or directory.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeFlags(pub u16);

impl NodeFlags {
    pub const NONE: Self = Self(0);
    pub const IS_DIR: Self = Self(1 << 0);
    pub const IS_COMPRESSED: Self = Self(1 << 1);
    pub const IS_SPARSE: Self = Self(1 << 2);
    pub const IS_ENCRYPTED: Self = Self(1 << 3);
    pub const IS_HIDDEN: Self = Self(1 << 4);
    pub const IS_SYSTEM: Self = Self(1 << 5);
    pub const IS_REPARSE_POINT: Self = Self(1 << 6);
    pub const IS_CLOUD_ONLY: Self = Self(1 << 7);
    pub const HAS_ADS: Self = Self(1 << 8);
    pub const IS_HARDLINK_DEDUPED: Self = Self(1 << 9);
    pub const IS_READONLY: Self = Self(1 << 10);
    pub const IS_DELETED: Self = Self(1 << 11);

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    #[inline]
    pub const fn is_dir(self) -> bool {
        self.contains(Self::IS_DIR)
    }

    #[inline]
    pub const fn is_deleted(self) -> bool {
        self.contains(Self::IS_DELETED)
    }

    #[inline]
    pub const fn is_cloud_only(self) -> bool {
        self.contains(Self::IS_CLOUD_ONLY)
    }

    #[inline]
    pub const fn is_hardlink_deduped(self) -> bool {
        self.contains(Self::IS_HARDLINK_DEDUPED)
    }
}

/// Contiguous string arena storing all filenames with zero per-file heap allocations.
#[derive(Clone, Debug, Default)]
pub struct StringArena {
    buf: String,
}

impl StringArena {
    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            buf: String::with_capacity(bytes),
        }
    }

    #[inline]
    pub fn push(&mut self, s: &str) -> (u32, u16) {
        let offset = self.buf.len() as u32;
        if s.len() <= u16::MAX as usize {
            self.buf.push_str(s);
            (offset, s.len() as u16)
        } else {
            let mut end = u16::MAX as usize;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            self.buf.push_str(&s[..end]);
            (offset, end as u16)
        }
    }

    #[inline]
    pub fn get(&self, offset: u32, len: u16) -> &str {
        let start = offset as usize;
        let end = start + len as usize;
        if end <= self.buf.len() {
            &self.buf[start..end]
        } else {
            ""
        }
    }

    pub fn byte_len(&self) -> usize {
        self.buf.len()
    }
}

/// Cache-line sized (64-byte) file/directory node stored in a flat contiguous arena.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct Node {
    /// Apparent/logical file size (or recursive sum for directories).
    pub logical_size: u64,
    /// Actual allocated size on disk (compressed/sparse/WOF/hardlink-deduped aware).
    pub allocated_size: u64,
    /// Last modified timestamp in Unix epoch seconds.
    pub modified_unix: i64,
    /// Index of parent node in `ScanTree::nodes`, or `NO_NODE` for root.
    pub parent: u32,
    /// Start index into `ScanTree::children`.
    pub children_start: u32,
    /// Number of direct children in `ScanTree::children`.
    pub children_len: u32,
    /// Byte offset of filename inside `ScanTree::strings`.
    pub name_offset: u32,
    /// Recursive file count (1 for a file, sum of descendant files for a directory).
    pub file_count: u32,
    /// Recursive directory count (0 for a file, sum of descendant directories for a directory).
    pub dir_count: u32,
    /// Byte length of filename inside `ScanTree::strings`.
    pub name_len: u16,
    /// Interned lowercase extension ID (`0` = none/dir).
    pub ext_id: u16,
    /// Number of Alternate Data Streams (ADS) detected on this file.
    pub ads_count: u16,
    /// Number of hardlinks sharing the same underlying inode / MFT record.
    pub hardlink_count: u16,
    /// Attribute and metadata bitflags.
    pub flags: NodeFlags,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            logical_size: 0,
            allocated_size: 0,
            modified_unix: 0,
            parent: NO_NODE,
            children_start: 0,
            children_len: 0,
            name_offset: 0,
            file_count: 0,
            dir_count: 0,
            name_len: 0,
            ext_id: 0,
            ads_count: 0,
            hardlink_count: 1,
            flags: NodeFlags::NONE,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeMode {
    Allocated,
    Logical,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineKind {
    NtfsRawMft,
    WindowsParallel,
    UnixParallel,
}

impl EngineKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::NtfsRawMft => "NTFS Raw MFT",
            Self::WindowsParallel => "Windows NT Kernel",
            Self::UnixParallel => "Unix Parallel",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExtStats {
    pub ext_id: u16,
    pub extension: String,
    pub file_count: u64,
    pub logical_size: u64,
    pub allocated_size: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScanStats {
    pub total_files: u64,
    pub total_dirs: u64,
    pub total_logical_bytes: u64,
    pub total_allocated_bytes: u64,
    pub hardlink_deduped_count: u64,
    pub hardlink_saved_bytes: u64,
    pub compressed_files_count: u64,
    pub compression_saved_bytes: u64,
    pub sparse_files_count: u64,
    pub ads_files_count: u64,
    pub ads_total_bytes: u64,
    pub cloud_only_count: u64,
    pub cloud_only_logical_bytes: u64,
    pub reparse_points_count: u64,
    pub access_denied_count: u64,
    pub mft_records_total: u64,
    pub mft_bytes_read: u64,
    pub elapsed_ms: u64,
    pub volume_total_bytes: u64,
    pub volume_free_bytes: u64,
    pub arena_memory_bytes: u64,
}

impl ScanStats {
    pub fn files_per_sec(&self) -> f64 {
        if self.elapsed_ms == 0 {
            self.total_files as f64 * 1000.0
        } else {
            (self.total_files as f64) / (self.elapsed_ms as f64 / 1000.0)
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InsightCategory {
    DevBloat,
    CacheAndTemp,
    LargestFile,
    CompressionWin,
    AlternateDataStream,
}

impl InsightCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::DevBloat => "Dev Artifacts",
            Self::CacheAndTemp => "Caches & Temp",
            Self::LargestFile => "Largest Files",
            Self::CompressionWin => "Compression Savings",
            Self::AlternateDataStream => "Alternate Data Streams",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InsightItem {
    pub node_idx: u32,
    pub category: InsightCategory,
    pub tag: String,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub file_count: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InsightsReport {
    pub dev_bloat: Vec<InsightItem>,
    pub dev_bloat_total_bytes: u64,
    pub cache_and_temp: Vec<InsightItem>,
    pub cache_total_bytes: u64,
    pub largest_files: Vec<InsightItem>,
    pub top_ads_files: Vec<InsightItem>,
}

/// Complete scan tree stored in cache-friendly contiguous arrays.
pub struct ScanTree {
    pub root_path: PathBuf,
    pub root_index: u32,
    pub engine: EngineKind,
    pub fallback_reason: Option<String>,
    pub nodes: Vec<Node>,
    pub children: Vec<u32>,
    pub strings: StringArena,
    pub extensions: Vec<String>,
    pub ext_stats: Vec<ExtStats>,
    pub stats: ScanStats,
    pub insights: InsightsReport,
}

impl ScanTree {
    #[inline]
    pub fn node_name(&self, idx: u32) -> &str {
        if let Some(node) = self.nodes.get(idx as usize) {
            self.strings.get(node.name_offset, node.name_len)
        } else {
            ""
        }
    }

    #[inline]
    pub fn node_ext(&self, idx: u32) -> &str {
        if let Some(node) = self.nodes.get(idx as usize) {
            self.extensions
                .get(node.ext_id as usize)
                .map(|s| s.as_str())
                .unwrap_or("")
        } else {
            ""
        }
    }

    #[inline]
    pub fn children_of(&self, idx: u32) -> &[u32] {
        if let Some(node) = self.nodes.get(idx as usize) {
            let start = node.children_start as usize;
            let end = start + node.children_len as usize;
            if end <= self.children.len() {
                return &self.children[start..end];
            }
        }
        &[]
    }

    #[inline]
    pub fn node_size(&self, idx: u32, mode: SizeMode) -> u64 {
        if let Some(node) = self.nodes.get(idx as usize) {
            match mode {
                SizeMode::Allocated => node.allocated_size,
                SizeMode::Logical => node.logical_size,
            }
        } else {
            0
        }
    }

    /// Reconstructs the full filesystem path of any node on demand without storing paths per node.
    pub fn full_path(&self, idx: u32) -> PathBuf {
        if idx == self.root_index {
            return self.root_path.clone();
        }
        let mut parts: Vec<&str> = Vec::with_capacity(12);
        let mut cur = idx;
        let mut guard = 0u32;
        while cur != NO_NODE && cur != self.root_index && guard < 512 {
            let node = &self.nodes[cur as usize];
            let name = self.strings.get(node.name_offset, node.name_len);
            if !name.is_empty() {
                parts.push(name);
            }
            cur = node.parent;
            guard += 1;
        }
        let mut path = self.root_path.clone();
        for part in parts.into_iter().rev() {
            path.push(part);
        }
        path
    }

    #[inline]
    pub fn is_multi_root(&self) -> bool {
        self.root_path.as_os_str().is_empty()
    }

    pub fn full_path_string(&self, idx: u32) -> String {
        if idx == self.root_index && self.is_multi_root() {
            return self.node_name(idx).to_string();
        }
        self.full_path(idx).to_string_lossy().into_owned()
    }

    /// Returns ancestor chain from root down to `idx` (inclusive).
    pub fn ancestor_chain(&self, idx: u32) -> Vec<u32> {
        let mut chain = Vec::with_capacity(12);
        let mut cur = idx;
        let mut guard = 0u32;
        while cur != NO_NODE && guard < 512 {
            chain.push(cur);
            if cur == self.root_index {
                break;
            }
            cur = self.nodes[cur as usize].parent;
            guard += 1;
        }
        chain.reverse();
        chain
    }

    /// Re-sorts all directory children lists according to the selected `SizeMode`.
    pub fn sort_all_children(&mut self, mode: SizeMode) {
        let nodes = &self.nodes;
        let ranges: Vec<(usize, usize)> = nodes
            .iter()
            .filter(|n| n.children_len > 1)
            .map(|n| {
                (
                    n.children_start as usize,
                    (n.children_start + n.children_len) as usize,
                )
            })
            .collect();

        for (start, end) in ranges {
            if end <= self.children.len() {
                self.children[start..end].sort_unstable_by(|&a, &b| {
                    let na = &nodes[a as usize];
                    let nb = &nodes[b as usize];
                    match mode {
                        SizeMode::Allocated => nb
                            .allocated_size
                            .cmp(&na.allocated_size)
                            .then_with(|| nb.logical_size.cmp(&na.logical_size)),
                        SizeMode::Logical => nb
                            .logical_size
                            .cmp(&na.logical_size)
                            .then_with(|| nb.allocated_size.cmp(&na.allocated_size)),
                    }
                });
            }
        }
    }

    /// Marks a node (and its subtree) as deleted in-memory after moving it to Recycle Bin,
    /// subtracting its sizes/counts from all ancestors immediately.
    pub fn mark_deleted(&mut self, idx: u32) {
        if idx == self.root_index || (idx as usize) >= self.nodes.len() {
            return;
        }
        if self.nodes[idx as usize].flags.is_deleted() {
            return;
        }

        let alloc = self.nodes[idx as usize].allocated_size;
        let logical = self.nodes[idx as usize].logical_size;
        let files = self.nodes[idx as usize].file_count;
        let dirs =
            self.nodes[idx as usize].dir_count + u32::from(self.nodes[idx as usize].flags.is_dir());

        // Mark subtree deleted iteratively
        let mut stack = vec![idx];
        while let Some(cur) = stack.pop() {
            let n = &mut self.nodes[cur as usize];
            n.flags.insert(NodeFlags::IS_DELETED);
            let start = n.children_start as usize;
            let end = start + n.children_len as usize;
            if end <= self.children.len() {
                for &child in &self.children[start..end] {
                    if !self.nodes[child as usize].flags.is_deleted() {
                        stack.push(child);
                    }
                }
            }
        }

        // Propagate subtraction up to root
        let mut cur = self.nodes[idx as usize].parent;
        let mut guard = 0u32;
        while cur != NO_NODE && guard < 512 {
            let p = &mut self.nodes[cur as usize];
            p.allocated_size = p.allocated_size.saturating_sub(alloc);
            p.logical_size = p.logical_size.saturating_sub(logical);
            p.file_count = p.file_count.saturating_sub(files);
            p.dir_count = p.dir_count.saturating_sub(dirs);
            if cur == self.root_index {
                break;
            }
            cur = p.parent;
            guard += 1;
        }

        self.stats.total_allocated_bytes = self.stats.total_allocated_bytes.saturating_sub(alloc);
        self.stats.total_logical_bytes = self.stats.total_logical_bytes.saturating_sub(logical);
        self.stats.total_files = self.stats.total_files.saturating_sub(files as u64);
        self.stats.total_dirs = self.stats.total_dirs.saturating_sub(dirs as u64);
    }

    pub fn estimated_memory_bytes(&self) -> u64 {
        let nodes_bytes = self.nodes.len() * std::mem::size_of::<Node>();
        let children_bytes = self.children.len() * std::mem::size_of::<u32>();
        let string_bytes = self.strings.byte_len();
        (nodes_bytes + children_bytes + string_bytes) as u64
    }
}

#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ScanPhase {
    Initializing = 0,
    ReadingMft = 1,
    WalkingFilesystem = 2,
    BuildingTree = 3,
    AnalyzingInsights = 4,
    Complete = 5,
}

impl ScanPhase {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ReadingMft,
            2 => Self::WalkingFilesystem,
            3 => Self::BuildingTree,
            4 => Self::AnalyzingInsights,
            5 => Self::Complete,
            _ => Self::Initializing,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Initializing => "Initializing volume...",
            Self::ReadingMft => "Reading NTFS Master File Table (MFT)...",
            Self::WalkingFilesystem => "Scanning directories in parallel...",
            Self::BuildingTree => "Assembling & aggregating directory tree...",
            Self::AnalyzingInsights => "Computing extension & cleanup insights...",
            Self::Complete => "Scan complete",
        }
    }
}

/// Lock-free progress tracker shared between scanner worker threads and UI.
pub struct ScanProgress {
    pub files_scanned: AtomicU64,
    pub dirs_scanned: AtomicU64,
    pub bytes_scanned: AtomicU64,
    pub mft_bytes_read: AtomicU64,
    pub mft_total_bytes: AtomicU64,
    pub phase: AtomicU8,
    pub cancelled: AtomicBool,
    pub start_instant: std::time::Instant,
}

impl ScanProgress {
    pub fn new() -> Self {
        Self {
            files_scanned: AtomicU64::new(0),
            dirs_scanned: AtomicU64::new(0),
            bytes_scanned: AtomicU64::new(0),
            mft_bytes_read: AtomicU64::new(0),
            mft_total_bytes: AtomicU64::new(0),
            phase: AtomicU8::new(ScanPhase::Initializing as u8),
            cancelled: AtomicBool::new(false),
            start_instant: std::time::Instant::now(),
        }
    }

    #[inline]
    pub fn set_phase(&self, phase: ScanPhase) {
        self.phase.store(phase as u8, Ordering::Relaxed);
    }

    #[inline]
    pub fn current_phase(&self) -> ScanPhase {
        ScanPhase::from_u8(self.phase.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn elapsed(&self) -> Duration {
        self.start_instant.elapsed()
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.mft_total_bytes.load(Ordering::Relaxed);
        if total > 0 {
            let read = self.mft_bytes_read.load(Ordering::Relaxed).min(total);
            Some((read as f64 / total as f64) as f32)
        } else {
            None
        }
    }
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self::new()
    }
}

/// Extracts lowercase extension without the leading dot, capping extreme lengths.
#[inline]
pub fn extract_extension(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    let ext = &name[dot + 1..];
    if ext.len() > 24 || ext.contains(std::path::MAIN_SEPARATOR) {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// Normalizes a scan path cleanly (e.g. `C:` -> `C:\`).
pub fn normalize_scan_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        let trimmed = s.trim();
        if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
            return PathBuf::from(format!("{}\\", trimmed));
        }
    }
    path.to_path_buf()
}
