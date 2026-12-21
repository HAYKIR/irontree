pub mod drives;
pub mod duplicates;
pub mod export;
pub mod fallback;
pub mod format;
pub mod insights;
pub mod model;
#[cfg(windows)]
pub mod ntfs;
pub mod search;
pub mod tree_builder;

use crate::drives::{ntfs_drive_letter_for_path, ntfs_drive_letter_if_root};
use crate::model::{ScanProgress, ScanTree, normalize_scan_path};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// Attempt raw NTFS MFT scanning whenever targeting a local NTFS volume root on Windows.
    pub prefer_raw_mft: bool,
    /// Also use raw NTFS MFT + subtree pruning when scanning subdirectories on NTFS (Admin only;
    /// dramatically faster on massive subdirectories such as `C:\Users` or `C:\Windows`).
    pub mft_for_subdirs: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            prefer_raw_mft: true,
            mft_for_subdirs: false,
        }
    }
}

/// Scans any drive root or directory using the fastest available engine:
/// - Windows NTFS root (with Admin privileges): direct raw `$MFT` streaming engine.
/// - Optional NTFS subdirectory with `mft_for_subdirs = true`: raw `$MFT` filtered to target MFT ID.
/// - Non-NTFS, subdirectory, or non-Admin: high-speed parallel directory walker.
pub fn scan_path(path: &Path, progress: Arc<ScanProgress>) -> Result<ScanTree, String> {
    scan_path_with_options(path, &ScanOptions::default(), progress)
}

pub fn scan_path_with_options(
    path: &Path,
    options: &ScanOptions,
    progress: Arc<ScanProgress>,
) -> Result<ScanTree, String> {
    let normalized = normalize_scan_path(path);

    #[cfg(windows)]
    if options.prefer_raw_mft {
        if let Some(drive_letter) = ntfs_drive_letter_if_root(&normalized) {
            match ntfs::scan_ntfs_volume(drive_letter, Arc::clone(&progress)) {
                Ok(tree) => return Ok(tree),
                Err(reason) => {
                    if progress.is_cancelled() {
                        return Err(reason);
                    }
                    return fallback::scan_parallel(&normalized, Some(reason), progress);
                }
            }
        } else if options.mft_for_subdirs
            && let Some(drive_letter) = ntfs_drive_letter_for_path(&normalized)
            && let Ok(mft_id) = ntfs::resolve_ntfs_mft_id(&normalized)
        {
            match ntfs::scan_ntfs_subtree(
                drive_letter,
                mft_id,
                normalized.clone(),
                Arc::clone(&progress),
            ) {
                Ok(tree) => return Ok(tree),
                Err(reason) => {
                    if progress.is_cancelled() {
                        return Err(reason);
                    }
                    return fallback::scan_parallel(&normalized, Some(reason), progress);
                }
            }
        }
    }

    let _ = ntfs_drive_letter_for_path;
    let _ = ntfs_drive_letter_if_root;
    fallback::scan_parallel(&normalized, None, progress)
}

/// Scans multiple drives or folders (e.g., all local drives `C:\`, `D:\`, ...) and merges them
/// into a single unified `ScanTree` for combined Tree View, 3D Treemap, File View, Insights,
/// and cross-drive BLAKE3 duplicate detection!
pub fn scan_multiple_paths(
    paths: &[PathBuf],
    root_label: &str,
    options: &ScanOptions,
    progress: Arc<ScanProgress>,
) -> Result<ScanTree, String> {
    if paths.is_empty() {
        return Err("No drives or paths provided to scan.".to_string());
    }
    if paths.len() == 1 {
        return scan_path_with_options(&paths[0], options, progress);
    }

    let mut trees = Vec::with_capacity(paths.len());
    for p in paths {
        if progress.is_cancelled() {
            return Err("Scan cancelled by user.".to_string());
        }
        match scan_path_with_options(p, options, Arc::clone(&progress)) {
            Ok(t) => trees.push(t),
            Err(e) => {
                if progress.is_cancelled() {
                    return Err(e);
                }
                // Skip inaccessible/empty removable drives gracefully if other drives succeed
            }
        }
    }

    if trees.is_empty() {
        return Err("None of the selected drives could be scanned.".to_string());
    }

    Ok(tree_builder::merge_scan_trees(root_label, trees, &progress))
}
