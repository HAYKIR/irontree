use crate::drives::{volume_cluster_size, volume_space};
use crate::model::{
    EngineKind, NO_NODE, Node, NodeFlags, ScanPhase, ScanProgress, ScanStats, ScanTree, StringArena,
};
use crate::tree_builder::{ExtInterner, finalize_tree};
use std::path::Path;
use std::sync::Arc;
#[cfg(not(windows))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// High-speed cross-platform parallel directory walker.
///
/// - On Windows: uses native NT kernel `NtQueryDirectoryFile` (`FileIdFullDirectoryInformation`
///   with automatic fallback to `FileFullDirectoryInformation`) in 64 KiB aligned kernel buffers,
///   providing exact `AllocationSize`, free Reparse Tag (`EaSize`), and 64-way sharded `FileId`
///   hardlink deduplication even WITHOUT Administrator privileges!
/// - On Unix (Linux / macOS): uses `std::fs::read_dir` + `symlink_metadata` with `st_blocks * 512`
///   allocated disk size and `(st_dev, st_ino)` hardlink deduplication.
pub fn scan_parallel(
    root: &Path,
    fallback_reason: Option<String>,
    progress: Arc<ScanProgress>,
) -> Result<ScanTree, String> {
    progress.set_phase(ScanPhase::WalkingFilesystem);
    if !root.exists() {
        return Err(format!("Path does not exist: {}", root.display()));
    }

    let (vol_total, vol_free) = volume_space(root);
    let cluster_size = volume_cluster_size(root).max(512);
    let access_denied = AtomicU64::new(0);
    let hardlink_deduped = AtomicU64::new(0);
    let hardlink_saved = AtomicU64::new(0);

    #[cfg(windows)]
    let (engine, raw_root) = (
        EngineKind::WindowsParallel,
        win_walk::walk_dir_root(
            root,
            cluster_size,
            &progress,
            &access_denied,
            &hardlink_deduped,
            &hardlink_saved,
        ),
    );

    #[cfg(not(windows))]
    let (engine, raw_root) = {
        let _ = cluster_size;
        let seen_inodes = Mutex::new(rustc_hash::FxHashSet::<(u64, u64)>::default());
        (
            EngineKind::UnixParallel,
            unix_walk::walk_dir_recursive(
                root,
                &progress,
                &access_denied,
                &hardlink_deduped,
                &hardlink_saved,
                &seen_inodes,
            ),
        )
    };

    if progress.is_cancelled() {
        return Err("Scan cancelled by user.".to_string());
    }

    progress.set_phase(ScanPhase::BuildingTree);
    let estimated = (progress.files_scanned.load(Ordering::Relaxed)
        + progress.dirs_scanned.load(Ordering::Relaxed)
        + 64) as usize;
    let mut nodes = Vec::with_capacity(estimated);
    let mut strings = StringArena::with_capacity(estimated * 24);
    let mut interner = ExtInterner::new();

    let root_label = root.to_string_lossy().into_owned();
    let (r_off, r_len) = strings.push(&root_label);
    nodes.push(Node {
        parent: NO_NODE,
        name_offset: r_off,
        name_len: r_len,
        modified_unix: raw_root.modified_unix,
        flags: NodeFlags::IS_DIR,
        ..Default::default()
    });

    let mut stack: Vec<(u32, RawDir)> = vec![(0, raw_root)];
    while let Some((parent_idx, dir)) = stack.pop() {
        for f in dir.files {
            let ext_id = interner.intern_for_name(&f.name, false);
            let (off, len) = strings.push(&f.name);
            nodes.push(Node {
                logical_size: f.logical_size,
                allocated_size: f.allocated_size,
                modified_unix: f.modified_unix,
                parent: parent_idx,
                name_offset: off,
                name_len: len,
                ext_id,
                hardlink_count: if f.flags.is_hardlink_deduped() { 2 } else { 1 },
                flags: f.flags,
                ..Default::default()
            });
        }
        for sub in dir.subdirs {
            let (off, len) = strings.push(&sub.name);
            let sub_idx = nodes.len() as u32;
            nodes.push(Node {
                modified_unix: sub.modified_unix,
                parent: parent_idx,
                name_offset: off,
                name_len: len,
                flags: sub.flags,
                ..Default::default()
            });
            stack.push((sub_idx, sub));
        }
    }

    let stats = ScanStats {
        hardlink_deduped_count: hardlink_deduped.load(Ordering::Relaxed),
        hardlink_saved_bytes: hardlink_saved.load(Ordering::Relaxed),
        access_denied_count: access_denied.load(Ordering::Relaxed),
        volume_total_bytes: vol_total,
        volume_free_bytes: vol_free,
        ..Default::default()
    };

    Ok(finalize_tree(
        root.to_path_buf(),
        0,
        engine,
        fallback_reason,
        nodes,
        strings,
        interner.into_vec(),
        stats,
        &progress,
    ))
}

struct RawFile {
    name: String,
    logical_size: u64,
    allocated_size: u64,
    modified_unix: i64,
    flags: NodeFlags,
}

struct RawDir {
    name: String,
    modified_unix: i64,
    flags: NodeFlags,
    files: Vec<RawFile>,
    subdirs: Vec<RawDir>,
}

#[cfg(windows)]
mod win_walk {
    use super::{RawDir, RawFile};
    use crate::format::filetime_to_unix;
    use crate::model::{NodeFlags, ScanProgress};
    use rayon::prelude::*;
    use rustc_hash::FxHashSet;
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_FULL_DIR_INFORMATION, FILE_ID_FULL_DIR_INFORMATION, FileFullDirectoryInformation,
        FileIdFullDirectoryInformation, NtQueryDirectoryFile,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    thread_local! {
        /// Reusable 64 KiB 8-byte aligned kernel enumeration buffer per Rayon worker thread.
        /// Eliminates ~330,000 heap allocations & >20 GB of zero-fill traffic on full C:\ scans!
        static DIR_ENUM_BUF: RefCell<Vec<u64>> = RefCell::new(vec![0u64; 8192]);
    }

    #[inline]
    fn decode_utf16_fast(slice: &[u16]) -> String {
        if slice.iter().all(|&c| c < 0x80) {
            let mut bytes = Vec::with_capacity(slice.len());
            for &c in slice {
                bytes.push(c as u8);
            }
            // SAFETY: every byte is verified < 0x80 (valid ASCII / UTF-8)
            unsafe { String::from_utf8_unchecked(bytes) }
        } else {
            String::from_utf16_lossy(slice)
        }
    }

    const STATUS_SUCCESS: i32 = 0;
    const STATUS_NO_MORE_FILES: i32 = 0x8000_0006u32 as i32;

    const FA_READONLY: u32 = 0x0000_0001;
    const FA_HIDDEN: u32 = 0x0000_0002;
    const FA_SYSTEM: u32 = 0x0000_0004;
    const FA_DIRECTORY: u32 = 0x0000_0010;
    const FA_SPARSE: u32 = 0x0000_0200;
    const FA_REPARSE_POINT: u32 = 0x0000_0400;
    const FA_COMPRESSED: u32 = 0x0000_0800;
    const FA_OFFLINE: u32 = 0x0000_1000;
    const FA_ENCRYPTED: u32 = 0x0000_4000;
    const FA_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FA_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

    const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;

    const SHARDS: usize = 64;

    /// 64-way sharded set for near-zero-contention parallel NTFS FileId hardlink deduplication.
    struct ShardedFileIds {
        shards: Vec<Mutex<FxHashSet<u64>>>,
    }

    impl ShardedFileIds {
        fn new() -> Self {
            let mut shards = Vec::with_capacity(SHARDS);
            for _ in 0..SHARDS {
                shards.push(Mutex::new(FxHashSet::default()));
            }
            Self { shards }
        }

        /// Returns `true` if `file_id` is new, `false` if already seen (duplicate hardlink).
        #[inline]
        fn insert(&self, file_id: u64) -> bool {
            if file_id == 0 {
                return true;
            }
            let shard_idx = ((file_id.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 58) as usize;
            let mut guard = self.shards[shard_idx].lock().unwrap();
            guard.insert(file_id)
        }
    }

    fn make_extended_path(path: &Path) -> Vec<u16> {
        let s = path.to_string_lossy();
        let prefixed = if s.starts_with("\\\\?\\") {
            s.into_owned()
        } else if s.starts_with("\\\\") {
            format!("\\\\?\\UNC\\{}", s.trim_start_matches('\\'))
        } else {
            format!("\\\\?\\{}", s)
        };
        OsStr::new(&prefixed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn attrs_to_flags(attrs: u32, reparse_tag: u32, is_dir: bool) -> NodeFlags {
        let mut f = if is_dir {
            NodeFlags::IS_DIR
        } else {
            NodeFlags::NONE
        };
        if (attrs & FA_READONLY) != 0 {
            f.insert(NodeFlags::IS_READONLY);
        }
        if (attrs & FA_HIDDEN) != 0 {
            f.insert(NodeFlags::IS_HIDDEN);
        }
        if (attrs & FA_SYSTEM) != 0 {
            f.insert(NodeFlags::IS_SYSTEM);
        }
        if (attrs & FA_COMPRESSED) != 0 || reparse_tag == IO_REPARSE_TAG_WOF {
            f.insert(NodeFlags::IS_COMPRESSED);
        }
        if (attrs & FA_SPARSE) != 0 {
            f.insert(NodeFlags::IS_SPARSE);
        }
        if (attrs & FA_ENCRYPTED) != 0 {
            f.insert(NodeFlags::IS_ENCRYPTED);
        }
        if (attrs & FA_REPARSE_POINT) != 0 {
            f.insert(NodeFlags::IS_REPARSE_POINT);
        }
        if (attrs & (FA_RECALL_ON_DATA_ACCESS | FA_RECALL_ON_OPEN | FA_OFFLINE)) != 0
            || (reparse_tag & 0xFFFF_0FFF) == 0x9000_001A
        {
            f.insert(NodeFlags::IS_CLOUD_ONLY);
        }
        f
    }

    struct WalkCtx<'a> {
        cluster_size: u64,
        progress: &'a ScanProgress,
        access_denied: &'a AtomicU64,
        hardlink_deduped: &'a AtomicU64,
        hardlink_saved: &'a AtomicU64,
        seen_ids: ShardedFileIds,
    }

    pub fn walk_dir_root(
        dir_path: &Path,
        cluster_size: u64,
        progress: &ScanProgress,
        access_denied: &AtomicU64,
        hardlink_deduped: &AtomicU64,
        hardlink_saved: &AtomicU64,
    ) -> RawDir {
        let ctx = WalkCtx {
            cluster_size,
            progress,
            access_denied,
            hardlink_deduped,
            hardlink_saved,
            seen_ids: ShardedFileIds::new(),
        };
        walk_inner(dir_path, String::new(), 0, NodeFlags::IS_DIR, &ctx, 0)
    }

    fn walk_inner(
        dir_path: &Path,
        name: String,
        modified_unix: i64,
        dir_flags: NodeFlags,
        ctx: &WalkCtx<'_>,
        depth: u32,
    ) -> RawDir {
        if ctx.progress.is_cancelled() || depth > 256 {
            return RawDir {
                name,
                modified_unix,
                flags: dir_flags,
                files: Vec::new(),
                subdirs: Vec::new(),
            };
        }

        let wide_dir = make_extended_path(dir_path);
        // SAFETY: `wide_dir` is a valid NUL-terminated extended-length UTF-16 path that outlives
        // `CreateFileW`; `FILE_FLAG_BACKUP_SEMANTICS` permits opening directories for enumeration.
        let handle = unsafe {
            CreateFileW(
                wide_dir.as_ptr(),
                FILE_LIST_DIRECTORY | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            ctx.access_denied.fetch_add(1, Ordering::Relaxed);
            return RawDir {
                name,
                modified_unix,
                flags: dir_flags,
                files: Vec::new(),
                subdirs: Vec::new(),
            };
        }

        let mut files = Vec::new();
        let mut sub_entries: Vec<(PathBuf, String, i64, NodeFlags, bool)> = Vec::new();
        let mut local_files = 0u64;
        let mut local_dirs = 0u64;
        let mut local_bytes = 0u64;

        // Borrow per-thread reusable 64 KiB aligned buffer ONLY during enumeration (released before recursing!)
        DIR_ENUM_BUF.with(|cell| {
            let mut buf = cell.borrow_mut();
            let buf_byte_len = (buf.len() * std::mem::size_of::<u64>()) as u32;
            let mut use_file_id = true;
            let mut restart_scan = 1u8;

            loop {
                if ctx.progress.is_cancelled() {
                    break;
                }
                // SAFETY: `IO_STATUS_BLOCK` is a plain C union/struct of integers; all-zero is valid.
                let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
                let info_class = if use_file_id {
                    FileIdFullDirectoryInformation
                } else {
                    FileFullDirectoryInformation
                };

                // SAFETY: `handle` is a valid open directory handle with `FILE_LIST_DIRECTORY | SYNCHRONIZE`,
                // `buf` is an 8-byte-aligned owned buffer of `buf_byte_len` bytes, `&mut iosb` is valid
                // for writes, and the call is synchronous (no APC / event handle).
                let status = unsafe {
                    NtQueryDirectoryFile(
                        handle,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null(),
                        &mut iosb,
                        buf.as_mut_ptr() as *mut _,
                        buf_byte_len,
                        info_class,
                        0, // ReturnSingleEntry = FALSE (batch fill 64 KiB buffer!)
                        std::ptr::null(),
                        restart_scan,
                    )
                };

                if status == STATUS_NO_MORE_FILES {
                    break;
                }
                if status != STATUS_SUCCESS {
                    // On FAT32/exFAT/legacy SMB where FileIdFullDirectoryInformation isn't supported,
                    // transparently retry once with FileFullDirectoryInformation (still gives AllocationSize!).
                    if use_file_id && restart_scan == 1 {
                        use_file_id = false;
                        continue;
                    }
                    break;
                }
                restart_scan = 0;

                // Clamp slice length to the byte count written by the kernel (`iosb.Information`),
                // falling back to `buf_byte_len` only if a third-party driver leaves `Information == 0`.
                let valid_bytes = if iosb.Information > 0 {
                    iosb.Information.min(buf_byte_len as usize)
                } else {
                    buf_byte_len as usize
                };
                // SAFETY: `buf` is initialized (`vec![0u64; 8192]`) and uniquely borrowed here via
                // `RefCell::borrow_mut`; `valid_bytes <= buf_byte_len`, so the byte slice is in-bounds
                // and initialized for the duration of this loop iteration.
                let raw_bytes =
                    unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, valid_bytes) };
                let mut offset = 0usize;

                #[inline]
                fn rd_u32(hdr: &[u8], off: usize) -> u32 {
                    u32::from_le_bytes(hdr[off..off + 4].try_into().unwrap())
                }
                #[inline]
                fn rd_i64(hdr: &[u8], off: usize) -> i64 {
                    i64::from_le_bytes(hdr[off..off + 8].try_into().unwrap())
                }

                loop {
                    // Use exact pre-`FileName` header length (80B / 68B) instead of `size_of` (88B / 72B),
                    // because the final entry in `NtQueryDirectoryFile` with a <=3-char name (e.g. `bin`, `x64`)
                    // ends strictly before struct tail-padding!
                    let (
                        next_off,
                        attrs,
                        mtime_ft,
                        eof,
                        alloc,
                        ea_size,
                        file_id,
                        name_off,
                        name_bytes,
                    ) = if use_file_id {
                        let name_field_off =
                            std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileName);
                        let Some(end_hdr) = offset.checked_add(name_field_off) else {
                            break;
                        };
                        if end_hdr > raw_bytes.len() {
                            break;
                        }
                        let hdr = &raw_bytes[offset..end_hdr];
                        (
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, NextEntryOffset),
                            ) as usize,
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileAttributes),
                            ),
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, LastWriteTime),
                            )
                            .max(0) as u64,
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, EndOfFile),
                            )
                            .max(0) as u64,
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, AllocationSize),
                            )
                            .max(0) as u64,
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, EaSize),
                            ),
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileId),
                            ) as u64,
                            end_hdr,
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileNameLength),
                            ) as usize,
                        )
                    } else {
                        let name_field_off =
                            std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, FileName);
                        let Some(end_hdr) = offset.checked_add(name_field_off) else {
                            break;
                        };
                        if end_hdr > raw_bytes.len() {
                            break;
                        }
                        let hdr = &raw_bytes[offset..end_hdr];
                        (
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, NextEntryOffset),
                            ) as usize,
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, FileAttributes),
                            ),
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, LastWriteTime),
                            )
                            .max(0) as u64,
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, EndOfFile),
                            )
                            .max(0) as u64,
                            rd_i64(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, AllocationSize),
                            )
                            .max(0) as u64,
                            rd_u32(hdr, std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, EaSize)),
                            0u64,
                            end_hdr,
                            rd_u32(
                                hdr,
                                std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, FileNameLength),
                            ) as usize,
                        )
                    };

                    if let Some(name_end) = name_off.checked_add(name_bytes)
                        && name_end <= raw_bytes.len()
                        && name_bytes >= 2
                    {
                        let utf16_len = name_bytes / 2;
                        let name_raw = &raw_bytes[name_off..name_off + utf16_len * 2];
                        let mut unaligned_utf16_buf: Vec<u16> = Vec::new();
                        let utf16_slice: &[u16] = if (name_raw.as_ptr() as usize).is_multiple_of(2)
                        {
                            // SAFETY: `name_raw` has length `utf16_len * 2` bytes of initialized memory
                            // and its base pointer was just verified to be 2-byte aligned for `u16`.
                            unsafe {
                                std::slice::from_raw_parts(
                                    name_raw.as_ptr() as *const u16,
                                    utf16_len,
                                )
                            }
                        } else {
                            unaligned_utf16_buf.extend(
                                name_raw
                                    .as_chunks::<2>()
                                    .0
                                    .iter()
                                    .map(|&c| u16::from_le_bytes(c)),
                            );
                            &unaligned_utf16_buf
                        };
                        let is_dot = (utf16_len == 1 && utf16_slice[0] == b'.' as u16)
                            || (utf16_len == 2
                                && utf16_slice[0] == b'.' as u16
                                && utf16_slice[1] == b'.' as u16);

                        if !is_dot {
                            let entry_name = decode_utf16_fast(utf16_slice);
                            let is_dir = (attrs & FA_DIRECTORY) != 0;
                            let reparse_tag = if (attrs & FA_REPARSE_POINT) != 0 {
                                ea_size
                            } else {
                                0
                            };
                            let mtime = filetime_to_unix(mtime_ft);
                            let mut flags = attrs_to_flags(attrs, reparse_tag, is_dir);

                            if is_dir {
                                local_dirs += 1;
                                let should_recurse = (attrs & FA_REPARSE_POINT) == 0;
                                let sub_path = dir_path.join(&entry_name);
                                sub_entries.push((
                                    sub_path,
                                    entry_name,
                                    mtime,
                                    flags,
                                    should_recurse,
                                ));
                            } else {
                                local_files += 1;
                                let is_zero_alloc_reparse = reparse_tag == IO_REPARSE_TAG_SYMLINK
                                    || reparse_tag == IO_REPARSE_TAG_APPEXECLINK;

                                let mut allocated_size =
                                    if flags.is_cloud_only() || is_zero_alloc_reparse {
                                        0
                                    } else if alloc > 0 {
                                        alloc
                                    } else if eof > 0
                                        && !flags.contains(NodeFlags::IS_SPARSE)
                                        && !flags.contains(NodeFlags::IS_COMPRESSED)
                                        && eof >= ctx.cluster_size
                                    {
                                        eof.div_ceil(ctx.cluster_size) * ctx.cluster_size
                                    } else {
                                        alloc
                                    };

                                // Hardlink deduplication even in Non-Admin mode via NTFS FileId!
                                if file_id != 0 && !ctx.seen_ids.insert(file_id) {
                                    flags.insert(NodeFlags::IS_HARDLINK_DEDUPED);
                                    ctx.hardlink_deduped.fetch_add(1, Ordering::Relaxed);
                                    ctx.hardlink_saved
                                        .fetch_add(allocated_size, Ordering::Relaxed);
                                    allocated_size = 0;
                                }

                                local_bytes += allocated_size;
                                files.push(RawFile {
                                    name: entry_name,
                                    logical_size: eof,
                                    allocated_size,
                                    modified_unix: mtime,
                                    flags,
                                });
                            }
                        }
                    }

                    if next_off == 0 {
                        break;
                    }
                    let Some(next_offset) = offset.checked_add(next_off) else {
                        break;
                    };
                    offset = next_offset;
                }
            }
        });

        // SAFETY: `handle` is a valid directory handle owned locally and closed exactly once here.
        unsafe { CloseHandle(handle) };

        ctx.progress
            .files_scanned
            .fetch_add(local_files, Ordering::Relaxed);
        ctx.progress
            .dirs_scanned
            .fetch_add(local_dirs, Ordering::Relaxed);
        ctx.progress
            .bytes_scanned
            .fetch_add(local_bytes, Ordering::Relaxed);

        let subdirs: Vec<RawDir> = sub_entries
            .into_par_iter()
            .map(|(sub_path, sub_name, mtime, flags, should_recurse)| {
                if should_recurse {
                    walk_inner(&sub_path, sub_name, mtime, flags, ctx, depth + 1)
                } else {
                    RawDir {
                        name: sub_name,
                        modified_unix: mtime,
                        flags,
                        files: Vec::new(),
                        subdirs: Vec::new(),
                    }
                }
            })
            .collect();

        RawDir {
            name,
            modified_unix,
            flags: dir_flags,
            files,
            subdirs,
        }
    }
}

#[cfg(not(windows))]
mod unix_walk {
    use super::{RawDir, RawFile};
    use crate::model::{NodeFlags, ScanProgress};
    use rayon::prelude::*;
    use rustc_hash::FxHashSet;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub fn walk_dir_recursive(
        dir_path: &Path,
        progress: &ScanProgress,
        access_denied: &AtomicU64,
        hardlink_deduped: &AtomicU64,
        hardlink_saved: &AtomicU64,
        seen_inodes: &Mutex<FxHashSet<(u64, u64)>>,
    ) -> RawDir {
        walk_inner(
            dir_path,
            String::new(),
            0,
            NodeFlags::IS_DIR,
            progress,
            access_denied,
            hardlink_deduped,
            hardlink_saved,
            seen_inodes,
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_inner(
        dir_path: &Path,
        name: String,
        modified_unix: i64,
        dir_flags: NodeFlags,
        progress: &ScanProgress,
        access_denied: &AtomicU64,
        hardlink_deduped: &AtomicU64,
        hardlink_saved: &AtomicU64,
        seen_inodes: &Mutex<FxHashSet<(u64, u64)>>,
        depth: u32,
    ) -> RawDir {
        if progress.is_cancelled() || depth > 256 {
            return RawDir {
                name,
                modified_unix,
                flags: dir_flags,
                files: Vec::new(),
                subdirs: Vec::new(),
            };
        }

        let Ok(rd) = std::fs::read_dir(dir_path) else {
            access_denied.fetch_add(1, Ordering::Relaxed);
            return RawDir {
                name,
                modified_unix,
                flags: dir_flags,
                files: Vec::new(),
                subdirs: Vec::new(),
            };
        };

        let mut files = Vec::new();
        let mut sub_entries: Vec<(PathBuf, String, i64, NodeFlags)> = Vec::new();
        let mut local_files = 0u64;
        let mut local_dirs = 0u64;
        let mut local_bytes = 0u64;

        for entry_res in rd {
            if progress.is_cancelled() {
                break;
            }
            let Ok(entry) = entry_res else { continue };
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                access_denied.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let ft = meta.file_type();
            let mtime = meta.mtime();

            let mut flags = NodeFlags::NONE;
            if entry_name.starts_with('.') {
                flags.insert(NodeFlags::IS_HIDDEN);
            }
            if ft.is_symlink() {
                flags.insert(NodeFlags::IS_REPARSE_POINT);
            }

            if ft.is_dir() && !ft.is_symlink() {
                flags.insert(NodeFlags::IS_DIR);
                local_dirs += 1;
                sub_entries.push((path, entry_name, mtime, flags));
            } else {
                local_files += 1;
                let logical_size = meta.len();
                let mut allocated_size = meta.blocks().saturating_mul(512);
                if meta.nlink() > 1 {
                    let key = (meta.dev(), meta.ino());
                    let mut guard = seen_inodes.lock().unwrap();
                    if !guard.insert(key) {
                        flags.insert(NodeFlags::IS_HARDLINK_DEDUPED);
                        hardlink_deduped.fetch_add(1, Ordering::Relaxed);
                        hardlink_saved.fetch_add(allocated_size, Ordering::Relaxed);
                        allocated_size = 0;
                    }
                }
                if allocated_size < logical_size && logical_size > 0 && !flags.is_hardlink_deduped()
                {
                    flags.insert(NodeFlags::IS_SPARSE);
                }
                local_bytes += allocated_size;
                files.push(RawFile {
                    name: entry_name,
                    logical_size,
                    allocated_size,
                    modified_unix: mtime,
                    flags,
                });
            }
        }

        progress
            .files_scanned
            .fetch_add(local_files, Ordering::Relaxed);
        progress
            .dirs_scanned
            .fetch_add(local_dirs, Ordering::Relaxed);
        progress
            .bytes_scanned
            .fetch_add(local_bytes, Ordering::Relaxed);

        let subdirs = sub_entries
            .into_par_iter()
            .map(|(p, n, mtime, f)| {
                walk_inner(
                    &p,
                    n,
                    mtime,
                    f,
                    progress,
                    access_denied,
                    hardlink_deduped,
                    hardlink_saved,
                    seen_inodes,
                    depth + 1,
                )
            })
            .collect();

        RawDir {
            name,
            modified_unix,
            flags: dir_flags,
            files,
            subdirs,
        }
    }
}
