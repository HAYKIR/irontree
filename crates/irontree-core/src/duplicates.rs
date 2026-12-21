use crate::model::ScanTree;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DuplicateStage {
    GroupingBySize = 0,
    PartialHash = 1,
    FullHash = 2,
    Done = 3,
}

impl DuplicateStage {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::PartialHash,
            2 => Self::FullHash,
            3 => Self::Done,
            _ => Self::GroupingBySize,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub blake3_hex: String,
    pub file_size: u64,
    pub wasted_bytes: u64,
    pub node_indices: Vec<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub total_duplicate_files: u64,
    pub total_wasted_bytes: u64,
    pub candidates_hashed: u64,
    pub hardlinks_skipped: u64,
    pub elapsed_ms: u64,
}

pub struct DuplicateProgress {
    pub stage: AtomicU8,
    pub total_candidates: AtomicU64,
    pub hashed_candidates: AtomicU64,
    pub cancelled: AtomicBool,
}

impl DuplicateProgress {
    pub fn new() -> Self {
        Self {
            stage: AtomicU8::new(DuplicateStage::GroupingBySize as u8),
            total_candidates: AtomicU64::new(0),
            hashed_candidates: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
        }
    }

    pub fn set_stage(&self, stage: DuplicateStage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    pub fn current_stage(&self) -> DuplicateStage {
        DuplicateStage::from_u8(self.stage.load(Ordering::Relaxed))
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn fraction(&self) -> f32 {
        let total = self.total_candidates.load(Ordering::Relaxed);
        if total == 0 {
            0.0
        } else {
            let done = self.hashed_candidates.load(Ordering::Relaxed).min(total);
            (done as f64 / total as f64) as f32
        }
    }
}

impl Default for DuplicateProgress {
    fn default() -> Self {
        Self::new()
    }
}

/// Unique physical file identity `(volume_id, file_index / inode)` used to ensure hardlinks
/// pointing to the exact same physical file on disk are NEVER reported as false-positive duplicates.
type FileIdentity = (u64, u64);
type HashKey = (u64, [u8; 32]);

fn query_file_identity(file: &File) -> Option<FileIdentity> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain C POD struct; all-zero is valid.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file` is open for the duration of this call, so its raw handle is valid, and
        // `&mut info` is valid for writes.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        if ok != 0 {
            let index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
            Some((info.dwVolumeSerialNumber as u64, index))
        } else {
            None
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        None
    }
}

/// 3-stage ultra-fast BLAKE3 duplicate detector with OS hardlink false-positive protection:
/// 1. Exact `logical_size` grouping (eliminates >90% of files with zero disk I/O).
/// 2. Parallel 4 KiB head + 4 KiB tail BLAKE3 partial hash + physical inode/FileIndex deduplication.
/// 3. Parallel full-file SIMD BLAKE3 hash for exact byte-for-byte verification.
pub fn find_duplicates(
    tree: &ScanTree,
    min_file_size: u64,
    progress: Arc<DuplicateProgress>,
) -> DuplicateReport {
    let start = std::time::Instant::now();
    progress.set_stage(DuplicateStage::GroupingBySize);

    // Stage 1: Group candidate files by exact logical_size
    let mut hardlinks_skipped = 0u64;
    let mut by_size: FxHashMap<u64, Vec<u32>> = FxHashMap::default();
    let min_sz = min_file_size.max(1);
    for (idx, node) in tree.nodes.iter().enumerate() {
        if node.flags.is_dir()
            || node.flags.is_deleted()
            || node.flags.is_cloud_only()
            || node.logical_size < min_sz
        {
            continue;
        }
        if node.flags.is_hardlink_deduped() {
            hardlinks_skipped += 1;
            continue;
        }
        by_size
            .entry(node.logical_size)
            .or_default()
            .push(idx as u32);
    }

    let size_candidates: Vec<(u64, u32)> = by_size
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .flat_map(|(sz, v)| v.into_iter().map(move |idx| (sz, idx)))
        .collect();

    if size_candidates.is_empty() || progress.is_cancelled() {
        progress.set_stage(DuplicateStage::Done);
        return DuplicateReport {
            hardlinks_skipped,
            elapsed_ms: start.elapsed().as_millis() as u64,
            ..Default::default()
        };
    }

    progress.set_stage(DuplicateStage::PartialHash);
    progress
        .total_candidates
        .store(size_candidates.len() as u64, Ordering::Relaxed);

    // Stage 2: Parallel quick head+tail BLAKE3 hash + physical file identity lookup
    let partial_hashed: Vec<(HashKey, u32, Option<FileIdentity>)> = size_candidates
        .par_iter()
        .filter_map(|&(sz, idx)| {
            if progress.is_cancelled() {
                return None;
            }
            let path = tree.full_path(idx);
            let (h, fid) = partial_blake3_and_id(&path, sz).ok()?;
            progress.hashed_candidates.fetch_add(1, Ordering::Relaxed);
            Some(((sz, h), idx, fid))
        })
        .collect();

    if progress.is_cancelled() {
        progress.set_stage(DuplicateStage::Done);
        return DuplicateReport {
            elapsed_ms: start.elapsed().as_millis() as u64,
            ..Default::default()
        };
    }

    // Deduplicate hardlinks pointing to the same physical file BEFORE Stage 3!
    let mut seen_identities: FxHashSet<FileIdentity> = FxHashSet::default();
    let mut by_partial: FxHashMap<(u64, [u8; 32]), Vec<u32>> = FxHashMap::default();

    for (key, idx, fid) in partial_hashed {
        if let Some(id) = fid
            && !seen_identities.insert(id)
        {
            hardlinks_skipped += 1;
            continue;
        }
        by_partial.entry(key).or_default().push(idx);
    }

    let full_candidates: Vec<(u64, u32)> = by_partial
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .flat_map(|((sz, _), v)| v.into_iter().map(move |idx| (sz, idx)))
        .collect();

    let candidates_hashed = full_candidates.len() as u64;
    progress.set_stage(DuplicateStage::FullHash);
    progress
        .total_candidates
        .store(candidates_hashed, Ordering::Relaxed);
    progress.hashed_candidates.store(0, Ordering::Relaxed);

    // Stage 3: Full-file SIMD BLAKE3 hash
    let full_hashed: Vec<((u64, [u8; 32]), u32)> = full_candidates
        .par_iter()
        .filter_map(|&(sz, idx)| {
            if progress.is_cancelled() {
                return None;
            }
            let path = tree.full_path(idx);
            let h = full_blake3(&path, &progress).ok()?;
            progress.hashed_candidates.fetch_add(1, Ordering::Relaxed);
            Some(((sz, h), idx))
        })
        .collect();

    let mut by_full: FxHashMap<(u64, [u8; 32]), Vec<u32>> = FxHashMap::default();
    for (key, idx) in full_hashed {
        by_full.entry(key).or_default().push(idx);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut total_duplicate_files = 0u64;
    let mut total_wasted_bytes = 0u64;

    for ((file_size, hash_bytes), indices) in by_full {
        if indices.len() >= 2 {
            let dup_count = (indices.len() - 1) as u64;
            let wasted_bytes = file_size.saturating_mul(dup_count);
            total_duplicate_files += dup_count;
            total_wasted_bytes = total_wasted_bytes.saturating_add(wasted_bytes);
            let blake3_hex = blake3::Hash::from_bytes(hash_bytes).to_hex().to_string();
            groups.push(DuplicateGroup {
                blake3_hex,
                file_size,
                wasted_bytes,
                node_indices: indices,
            });
        }
    }

    groups.sort_unstable_by_key(|a| std::cmp::Reverse(a.wasted_bytes));
    progress.set_stage(DuplicateStage::Done);

    DuplicateReport {
        groups,
        total_duplicate_files,
        total_wasted_bytes,
        candidates_hashed,
        hardlinks_skipped,
        elapsed_ms: start.elapsed().as_millis() as u64,
    }
}

fn partial_blake3_and_id(
    path: &Path,
    size: u64,
) -> std::io::Result<([u8; 32], Option<FileIdentity>)> {
    const SAMPLE: usize = 4096;
    let mut file = File::open(path)?;
    let fid = query_file_identity(&file);
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; SAMPLE];

    let n = file.read(&mut buf)?;
    hasher.update(&buf[..n]);

    if size > (SAMPLE as u64) * 2 {
        file.seek(SeekFrom::End(-(SAMPLE as i64)))?;
        let n2 = file.read(&mut buf)?;
        hasher.update(&buf[..n2]);
    }

    Ok((*hasher.finalize().as_bytes(), fid))
}

fn full_blake3(path: &Path, progress: &DuplicateProgress) -> std::io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        if progress.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Cancelled",
            ));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    Ok(*hasher.finalize().as_bytes())
}
