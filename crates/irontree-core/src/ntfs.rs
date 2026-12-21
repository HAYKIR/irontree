#![cfg(windows)]

use crate::drives::volume_space;
use crate::format::filetime_to_unix;
use crate::model::{
    EngineKind, NO_NODE, Node, NodeFlags, ScanPhase, ScanProgress, ScanStats, ScanTree, StringArena,
};
use crate::tree_builder::{ExtInterner, finalize_tree};
use crossbeam_channel::bounded;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_BEGIN, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle, OPEN_EXISTING, ReadFile, SetFilePointerEx,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};

const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const ROOT_MFT_RECORD: u64 = 5;
const USA_SECTOR_STRIDE: usize = 512;

// NTFS attribute type codes
const ATTR_STANDARD_INFO: u32 = 0x10;
const ATTR_ATTRIBUTE_LIST: u32 = 0x20;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_REPARSE_POINT: u32 = 0xC0;
const ATTR_END: u32 = 0xFFFF_FFFF;

// Windows / NTFS file attribute flags
const FA_READONLY: u32 = 0x0000_0001;
const FA_HIDDEN: u32 = 0x0000_0002;
const FA_SYSTEM: u32 = 0x0000_0004;
const FA_SPARSE: u32 = 0x0000_0200;
const FA_REPARSE_POINT: u32 = 0x0000_0400;
const FA_COMPRESSED: u32 = 0x0000_0800;
const FA_OFFLINE: u32 = 0x0000_1000;
const FA_ENCRYPTED: u32 = 0x0000_4000;
const FA_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FA_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

// Reparse tags
const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;

struct VolumeHandle(HANDLE);

impl VolumeHandle {
    fn open(drive_letter: char) -> Result<Self, String> {
        let path_str = format!("\\\\.\\{}:", drive_letter.to_ascii_uppercase());
        let wide: Vec<u16> = OsStr::new(&path_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 device path (`\\.\X:`) that outlives
        // the `CreateFileW` call; null security attributes and template handle are permitted by Win32.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_SEQUENTIAL_SCAN,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code with no preconditions.
            let err = unsafe { GetLastError() };
            return Err(match err {
                5 => "Administrator privileges are required to read raw NTFS MFT.".to_string(),
                _ => format!(
                    "Failed to open raw volume {} (Win32 error {})",
                    path_str, err
                ),
            });
        }
        Ok(Self(h))
    }

    fn query_ntfs_data(&self) -> Result<NtfsVolumeGeometry, String> {
        // SAFETY: `NTFS_VOLUME_DATA_BUFFER` is a plain C POD struct of integers; all-zero is a valid bit pattern.
        let mut buf: NTFS_VOLUME_DATA_BUFFER = unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        // SAFETY: `self.0` is an open volume handle, `buf` is valid for `size_of::<NTFS_VOLUME_DATA_BUFFER>()`
        // bytes, `returned` is a valid mutable `u32`, and the operation is synchronous (`lpOverlapped = null`).
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                FSCTL_GET_NTFS_VOLUME_DATA,
                std::ptr::null(),
                0,
                &mut buf as *mut _ as *mut _,
                std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let err = unsafe { GetLastError() };
            return Err(format!(
                "FSCTL_GET_NTFS_VOLUME_DATA failed (Win32 error {})",
                err
            ));
        }
        let bytes_per_sector = buf.BytesPerSector as u64;
        let bytes_per_cluster = buf.BytesPerCluster as u64;
        let bytes_per_record = buf.BytesPerFileRecordSegment as usize;
        if bytes_per_sector == 0 || bytes_per_cluster == 0 || bytes_per_record < 512 {
            return Err("Invalid NTFS volume geometry returned by OS.".to_string());
        }
        Ok(NtfsVolumeGeometry {
            bytes_per_sector,
            bytes_per_cluster,
            bytes_per_record,
            mft_start_lcn: buf.MftStartLcn as u64,
            mft_valid_data_len: buf.MftValidDataLength.max(0) as u64,
        })
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, String> {
        let offset_i64 = i64::try_from(offset)
            .map_err(|_| format!("Volume read offset {} exceeds i64::MAX", offset))?;
        let mut new_pos = 0i64;
        // SAFETY: `self.0` is an open synchronous volume handle and `&mut new_pos` is valid for writes.
        let seek_ok = unsafe { SetFilePointerEx(self.0, offset_i64, &mut new_pos, FILE_BEGIN) };
        if seek_ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let err = unsafe { GetLastError() };
            return Err(format!(
                "SetFilePointerEx failed at {} (error {})",
                offset, err
            ));
        }
        let mut total_read = 0usize;
        while total_read < buf.len() {
            let mut chunk_read = 0u32;
            let remaining = (buf.len() - total_read).min(u32::MAX as usize) as u32;
            // SAFETY: `buf[total_read..]` has at least `remaining` writable bytes, `chunk_read` is a
            // valid out-pointer, and the handle is opened for synchronous I/O (`lpOverlapped = null`).
            let ok = unsafe {
                ReadFile(
                    self.0,
                    buf[total_read..].as_mut_ptr(),
                    remaining,
                    &mut chunk_read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
                let err = unsafe { GetLastError() };
                return Err(format!(
                    "ReadFile failed at {} (error {})",
                    offset + total_read as u64,
                    err
                ));
            }
            if chunk_read == 0 {
                break;
            }
            total_read += chunk_read as usize;
        }
        Ok(total_read)
    }
}

impl Drop for VolumeHandle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            // SAFETY: `VolumeHandle` exclusively owns `self.0`, and `drop` closes it exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

// SAFETY: A Win32 kernel `HANDLE` is process-global and thread-safe to transfer ownership of;
// `VolumeHandle` is NOT `Sync`, so only one thread accesses the handle at a time.
unsafe impl Send for VolumeHandle {}

#[derive(Copy, Clone, Debug)]
struct NtfsVolumeGeometry {
    bytes_per_sector: u64,
    bytes_per_cluster: u64,
    bytes_per_record: usize,
    mft_start_lcn: u64,
    mft_valid_data_len: u64,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct DataRun {
    vcn: u64,
    lcn: u64,
    cluster_count: u64,
}

#[derive(Clone, Debug)]
struct NameEntry {
    parent_mft: u64,
    namespace: u8,
    name: String,
}

/// Compact name storage avoiding a heap `Vec` allocation for the 98%+ of MFT records
/// that only carry a single non-DOS filename (or at most 2 before DOS filtering).
#[derive(Clone, Debug, Default)]
enum RecordNames {
    #[default]
    Empty,
    One(NameEntry),
    Many(Vec<NameEntry>),
}

impl RecordNames {
    #[inline]
    fn push(&mut self, entry: NameEntry) {
        match self {
            Self::Empty => *self = Self::One(entry),
            Self::One(_) => {
                let prev = match std::mem::replace(self, Self::Empty) {
                    Self::One(e) => e,
                    _ => unreachable!(),
                };
                *self = Self::Many(vec![prev, entry]);
            }
            Self::Many(v) => v.push(entry),
        }
    }

    #[inline]
    fn extend_from(&mut self, other: Self) {
        match other {
            Self::Empty => {}
            Self::One(e) => self.push(e),
            Self::Many(v) => {
                for e in v {
                    self.push(e);
                }
            }
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    fn resolve(self) -> Vec<(u64, String)> {
        match self {
            Self::Empty => Vec::new(),
            Self::One(e) => vec![(e.parent_mft, e.name)],
            Self::Many(v) => resolve_record_names(v),
        }
    }
}

#[derive(Clone, Debug)]
enum ParsedMftEntry {
    Base {
        mft_id: u64,
        flags: NodeFlags,
        modified_unix: i64,
        logical_size: u64,
        allocated_size: u64,
        ads_count: u16,
        ads_bytes: u64,
        names: RecordNames,
    },
    Extension {
        base_mft_id: u64,
        extra_flags: NodeFlags,
        logical_size: u64,
        allocated_size: u64,
        ads_count: u16,
        ads_bytes: u64,
        names: RecordNames,
    },
}

/// Resolves the 48-bit NTFS MFT record number for any existing directory on an NTFS volume.
pub fn resolve_ntfs_mft_id(dir_path: &Path) -> Result<u64, String> {
    let wide: Vec<u16> = dir_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 path; `FILE_FLAG_BACKUP_SEMANTICS` allows opening
    // directories with zero data access (`dwDesiredAccess = 0`) strictly to query metadata.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0, // Query metadata only, no data read needed
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let err = unsafe { GetLastError() };
        return Err(format!(
            "Failed to resolve MFT ID for {} (Win32 error {})",
            dir_path.display(),
            err
        ));
    }
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain C POD struct; all-zero is a valid representation.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `h` is a valid open handle returned by `CreateFileW` and `&mut info` is valid for writes.
    let ok = unsafe { GetFileInformationByHandle(h, &mut info) };
    // SAFETY: `h` is owned locally and closed exactly once here before returning.
    unsafe { CloseHandle(h) };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let err = unsafe { GetLastError() };
        return Err(format!(
            "GetFileInformationByHandle failed for {} (error {})",
            dir_path.display(),
            err
        ));
    }
    let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Ok(file_index & 0x0000_FFFF_FFFF_FFFF)
}

/// Public entry point: Scans a local NTFS volume root directly from its raw `$MFT`.
pub fn scan_ntfs_volume(
    drive_letter: char,
    progress: Arc<ScanProgress>,
) -> Result<ScanTree, String> {
    let root_path = PathBuf::from(format!("{}:\\", drive_letter.to_ascii_uppercase()));
    scan_ntfs_subtree(drive_letter, ROOT_MFT_RECORD, root_path, progress)
}

/// Scans an entire NTFS volume OR a specific directory subtree (`target_root_mft`) directly
/// from the raw `$MFT` using a zero-churn ring buffer pool and Rayon parallel parsers.
pub fn scan_ntfs_subtree(
    drive_letter: char,
    target_root_mft: u64,
    root_path: PathBuf,
    progress: Arc<ScanProgress>,
) -> Result<ScanTree, String> {
    progress.set_phase(ScanPhase::Initializing);

    let handle = VolumeHandle::open(drive_letter)?;
    let geom = handle.query_ntfs_data()?;
    let (vol_total, vol_free) = volume_space(&root_path);

    // 1. Discover every physical extent (data run) of $MFT (handles fragmented $MFT + $ATTRIBUTE_LIST)
    let mft_runs = discover_mft_runs(&handle, &geom)?;
    let total_mft_bytes = compute_total_run_bytes(&mft_runs, geom.bytes_per_cluster)
        .min(geom.mft_valid_data_len.max(geom.bytes_per_record as u64));
    progress
        .mft_total_bytes
        .store(total_mft_bytes, Ordering::Relaxed);
    progress.set_phase(ScanPhase::ReadingMft);

    // 2. Zero-churn double-buffered ring pool: 6 fixed 16 MiB buffers for peak NVMe throughput
    const TARGET_CHUNK_BYTES: usize = 16 * 1024 * 1024;
    const POOL_DEPTH: usize = 6;
    let rec_size = geom.bytes_per_record;
    let cluster_size = geom.bytes_per_cluster as usize;
    let align_unit = rec_size.max(cluster_size);
    let chunk_bytes = (TARGET_CHUNK_BYTES / align_unit).max(1) * align_unit;

    let (work_tx, work_rx) = bounded::<(u64, usize, Vec<u8>)>(POOL_DEPTH);
    let (free_tx, free_rx) = bounded::<Vec<u8>>(POOL_DEPTH);
    for _ in 0..POOL_DEPTH {
        let _ = free_tx.send(vec![0u8; chunk_bytes]);
    }

    let reader_progress = Arc::clone(&progress);
    let runs_for_reader = mft_runs.clone();

    let reader_thread = std::thread::spawn(move || -> Result<u64, String> {
        let mut total_read = 0u64;
        let mut current_rec_id = 0u64;
        let mut carry: Vec<u8> = Vec::new();
        let mut scratch = vec![0u8; chunk_bytes];
        let mut spare_buf: Option<Vec<u8>> = None;

        for run in &runs_for_reader {
            if reader_progress.is_cancelled() || total_read >= total_mft_bytes {
                break;
            }
            if carry.is_empty() {
                current_rec_id = run.vcn.saturating_mul(geom.bytes_per_cluster) / (rec_size as u64);
            }
            let run_bytes = run.cluster_count.saturating_mul(geom.bytes_per_cluster);
            let mut offset_in_run = 0u64;
            let disk_base = run.lcn.saturating_mul(geom.bytes_per_cluster);

            while offset_in_run < run_bytes && total_read < total_mft_bytes {
                if reader_progress.is_cancelled() {
                    break;
                }
                let remaining_mft = total_mft_bytes - total_read;
                let remaining_run = run_bytes - offset_in_run;
                let want = remaining_run.min(remaining_mft).min(chunk_bytes as u64) as usize;
                let sec = geom.bytes_per_sector as usize;
                let aligned_want = want.div_ceil(sec) * sec;
                let actual_want = aligned_want.min(chunk_bytes);

                let mut buf = match spare_buf.take() {
                    Some(b) => b,
                    None => match free_rx.recv() {
                        Ok(b) => b,
                        Err(_) => break,
                    },
                };
                if buf.len() < chunk_bytes {
                    buf.resize(chunk_bytes, 0);
                }

                let valid_len = if carry.is_empty() {
                    let got =
                        handle.read_exact_at(disk_base + offset_in_run, &mut buf[..actual_want])?;
                    if got == 0 {
                        break;
                    }
                    let valid = got.min(want);
                    offset_in_run += valid as u64;
                    total_read += valid as u64;
                    valid
                } else {
                    let max_read = (chunk_bytes - carry.len()).min(actual_want);
                    let got = handle
                        .read_exact_at(disk_base + offset_in_run, &mut scratch[..max_read])?;
                    if got == 0 {
                        break;
                    }
                    let valid = got.min(want).min(chunk_bytes - carry.len());
                    offset_in_run += valid as u64;
                    total_read += valid as u64;
                    buf[..carry.len()].copy_from_slice(&carry);
                    buf[carry.len()..carry.len() + valid].copy_from_slice(&scratch[..valid]);
                    let total_v = carry.len() + valid;
                    carry.clear();
                    total_v
                };

                reader_progress
                    .mft_bytes_read
                    .store(total_read, Ordering::Relaxed);

                let rem = valid_len % rec_size;
                let send_len = valid_len - rem;
                if rem != 0 {
                    carry.extend_from_slice(&buf[send_len..valid_len]);
                }

                if send_len > 0 {
                    let count = (send_len / rec_size) as u64;
                    let start_id = current_rec_id;
                    current_rec_id += count;
                    if work_tx.send((start_id, send_len, buf)).is_err() {
                        break;
                    }
                } else {
                    spare_buf = Some(buf);
                }
            }
        }
        Ok(total_read)
    });

    // 3. Parse incoming recycled chunks in parallel with Rayon
    let mut base_records: Vec<ParsedMftEntry> =
        Vec::with_capacity((total_mft_bytes / rec_size as u64) as usize / 2);
    let mut ext_records: Vec<ParsedMftEntry> = Vec::with_capacity(4096);
    let mut mft_records_total = 0u64;

    for (start_id, valid_len, mut chunk) in work_rx {
        if progress.is_cancelled() {
            let _ = free_tx.try_send(chunk);
            break;
        }
        let chunk_recs = (valid_len / rec_size) as u64;
        mft_records_total += chunk_recs;

        let parsed: Vec<ParsedMftEntry> = chunk[..valid_len]
            .par_chunks_exact_mut(rec_size)
            .enumerate()
            .filter_map(|(i, rec)| parse_mft_record(start_id + i as u64, rec))
            .collect();

        // Recycle buffer back to reader thread immediately (zero allocations!)
        let _ = free_tx.try_send(chunk);

        let mut chunk_files = 0u64;
        let mut chunk_dirs = 0u64;
        let mut chunk_bytes_alloc = 0u64;

        for entry in parsed {
            match entry {
                ParsedMftEntry::Base {
                    flags,
                    allocated_size,
                    ..
                } => {
                    if flags.is_dir() {
                        chunk_dirs += 1;
                    } else {
                        chunk_files += 1;
                        chunk_bytes_alloc += allocated_size;
                    }
                    base_records.push(entry);
                }
                ParsedMftEntry::Extension { .. } => {
                    ext_records.push(entry);
                }
            }
        }

        progress
            .files_scanned
            .fetch_add(chunk_files, Ordering::Relaxed);
        progress
            .dirs_scanned
            .fetch_add(chunk_dirs, Ordering::Relaxed);
        progress
            .bytes_scanned
            .fetch_add(chunk_bytes_alloc, Ordering::Relaxed);
    }

    drop(free_tx);
    let mft_bytes_read = reader_thread
        .join()
        .map_err(|_| "MFT reader thread panicked".to_string())??;

    if progress.is_cancelled() {
        return Err("Scan cancelled by user.".to_string());
    }

    progress.set_phase(ScanPhase::BuildingTree);

    // 4. Merge extension records into their base records (O(1) lookup via mft_id -> base_idx)
    let max_mft_id = base_records
        .iter()
        .map(|e| match e {
            ParsedMftEntry::Base { mft_id, .. } => *mft_id,
            _ => 0,
        })
        .max()
        .unwrap_or(target_root_mft)
        .max(target_root_mft)
        .max(ROOT_MFT_RECORD);

    let use_flat_lookup = max_mft_id <= 16_000_000;
    let mut flat_base_idx: Vec<u32> = if use_flat_lookup {
        vec![NO_NODE; (max_mft_id + 1) as usize]
    } else {
        Vec::new()
    };
    let mut map_base_idx: FxHashMap<u64, u32> = FxHashMap::default();

    for (idx, entry) in base_records.iter().enumerate() {
        if let ParsedMftEntry::Base { mft_id, .. } = entry {
            if use_flat_lookup {
                flat_base_idx[*mft_id as usize] = idx as u32;
            } else {
                map_base_idx.insert(*mft_id, idx as u32);
            }
        }
    }

    for ext in ext_records {
        if let ParsedMftEntry::Extension {
            base_mft_id,
            extra_flags,
            logical_size,
            allocated_size,
            ads_count,
            ads_bytes,
            names,
        } = ext
        {
            let target_idx = if use_flat_lookup {
                flat_base_idx
                    .get(base_mft_id as usize)
                    .copied()
                    .unwrap_or(NO_NODE)
            } else {
                map_base_idx.get(&base_mft_id).copied().unwrap_or(NO_NODE)
            };
            if target_idx != NO_NODE
                && let ParsedMftEntry::Base {
                    flags,
                    logical_size: b_log,
                    allocated_size: b_alloc,
                    ads_count: b_ads,
                    ads_bytes: b_ads_bytes,
                    names: b_names,
                    ..
                } = &mut base_records[target_idx as usize]
            {
                flags.insert(extra_flags);
                *b_log = b_log.saturating_add(logical_size);
                *b_alloc = b_alloc.saturating_add(allocated_size);
                *b_ads = b_ads.saturating_add(ads_count);
                *b_ads_bytes = b_ads_bytes.saturating_add(ads_bytes);
                b_names.extend_from(names);
            }
        }
    }
    drop(flat_base_idx);
    drop(map_base_idx);

    // 5. Build compact arena `nodes` & resolve MFT parent references
    let mut nodes: Vec<Node> = Vec::with_capacity(base_records.len() + 64);
    let mut strings = StringArena::with_capacity(base_records.len() * 24);
    let mut interner = ExtInterner::new();

    // Node 0 represents `target_root_mft` (MFT Record 5 for full volume, or target directory MFT ID for subtree scan)
    let root_label = root_path.to_string_lossy().into_owned();
    let (root_name_off, root_name_len) = strings.push(&root_label);
    nodes.push(Node {
        parent: NO_NODE,
        name_offset: root_name_off,
        name_len: root_name_len,
        flags: NodeFlags::IS_DIR,
        ..Default::default()
    });

    let mut flat_dir_map: Vec<u32> = if use_flat_lookup {
        vec![NO_NODE; (max_mft_id + 1) as usize]
    } else {
        Vec::new()
    };
    let mut hash_dir_map: FxHashMap<u64, u32> = FxHashMap::default();
    if use_flat_lookup {
        flat_dir_map[target_root_mft as usize] = 0;
    } else {
        hash_dir_map.insert(target_root_mft, 0);
    }

    let mut pending_parents: Vec<(u32, u64)> = Vec::with_capacity(base_records.len());

    let mut hardlink_deduped_count = 0u64;
    let mut hardlink_saved_bytes = 0u64;
    let mut ads_total_bytes = 0u64;

    for entry in base_records {
        let ParsedMftEntry::Base {
            mft_id,
            flags,
            modified_unix,
            logical_size,
            allocated_size,
            ads_count,
            ads_bytes,
            names,
        } = entry
        else {
            continue;
        };

        if mft_id == target_root_mft {
            nodes[0].modified_unix = modified_unix;
            continue;
        }

        let resolved_links = names.resolve();
        if resolved_links.is_empty() {
            continue;
        }

        ads_total_bytes = ads_total_bytes.saturating_add(ads_bytes);

        if flags.is_dir() {
            let (parent_mft, name) = &resolved_links[0];
            if *parent_mft == mft_id || name == "." {
                continue;
            }
            let (name_off, name_len) = strings.push(name);
            let node_idx = nodes.len() as u32;
            nodes.push(Node {
                logical_size: 0,
                allocated_size: 0,
                modified_unix,
                parent: NO_NODE,
                name_offset: name_off,
                name_len,
                ext_id: 0,
                ads_count,
                hardlink_count: 1,
                flags,
                ..Default::default()
            });
            if use_flat_lookup {
                if (mft_id as usize) < flat_dir_map.len() {
                    flat_dir_map[mft_id as usize] = node_idx;
                }
            } else {
                hash_dir_map.insert(mft_id, node_idx);
            }
            pending_parents.push((node_idx, *parent_mft));
        } else {
            let link_count = resolved_links.len().min(u16::MAX as usize) as u16;
            if link_count > 1 {
                hardlink_deduped_count += (link_count - 1) as u64;
                hardlink_saved_bytes = hardlink_saved_bytes
                    .saturating_add(allocated_size.saturating_mul((link_count - 1) as u64));
            }

            let eff_alloc = allocated_size;

            for (link_i, (parent_mft, name)) in resolved_links.into_iter().enumerate() {
                if parent_mft == mft_id {
                    continue;
                }
                let ext_id = interner.intern_for_name(&name, false);
                let (name_off, name_len) = strings.push(&name);
                let mut link_flags = flags;
                let link_alloc = if link_i == 0 {
                    eff_alloc
                } else {
                    link_flags.insert(NodeFlags::IS_HARDLINK_DEDUPED);
                    0
                };
                if ads_count > 0 {
                    link_flags.insert(NodeFlags::HAS_ADS);
                }

                let node_idx = nodes.len() as u32;
                nodes.push(Node {
                    logical_size,
                    allocated_size: link_alloc,
                    modified_unix,
                    parent: NO_NODE,
                    name_offset: name_off,
                    name_len,
                    ext_id,
                    ads_count,
                    hardlink_count: link_count,
                    flags: link_flags,
                    ..Default::default()
                });
                pending_parents.push((node_idx, parent_mft));
            }
        }
    }

    // 6. Wire parent indices (finalize_tree's BFS from node 0 cleanly isolates target_root_mft subtree)
    for (node_idx, parent_mft) in pending_parents {
        let parent_node = if use_flat_lookup {
            flat_dir_map
                .get(parent_mft as usize)
                .copied()
                .unwrap_or(NO_NODE)
        } else {
            hash_dir_map.get(&parent_mft).copied().unwrap_or(NO_NODE)
        };
        if parent_node != NO_NODE && parent_node != node_idx {
            nodes[node_idx as usize].parent = parent_node;
        }
    }

    let stats = ScanStats {
        hardlink_deduped_count,
        hardlink_saved_bytes,
        ads_total_bytes,
        mft_records_total,
        mft_bytes_read,
        volume_total_bytes: vol_total,
        volume_free_bytes: vol_free,
        ..Default::default()
    };

    Ok(finalize_tree(
        root_path,
        0,
        EngineKind::NtfsRawMft,
        None,
        nodes,
        strings,
        interner.into_vec(),
        stats,
        &progress,
    ))
}

/// Discovers all physical data runs of `$MFT` by parsing Record 0 (and any `$ATTRIBUTE_LIST`
/// extension records if `$MFT` is heavily fragmented).
fn discover_mft_runs(
    handle: &VolumeHandle,
    geom: &NtfsVolumeGeometry,
) -> Result<Vec<DataRun>, String> {
    let read_len = geom
        .bytes_per_record
        .max(geom.bytes_per_cluster as usize)
        .max(geom.bytes_per_sector as usize);
    let mut buf = vec![0u8; read_len];
    let rec0_offset = geom.mft_start_lcn.saturating_mul(geom.bytes_per_cluster);
    let got = handle.read_exact_at(rec0_offset, &mut buf)?;
    if got < geom.bytes_per_record {
        return Err("Failed to read MFT Record 0.".to_string());
    }
    let rec0 = &mut buf[..geom.bytes_per_record];
    if !apply_usa_fixup(rec0) {
        return Err("MFT Record 0 failed USA fixup validation.".to_string());
    }

    let mut runs = extract_unnamed_data_runs(rec0);

    // Check if Record 0 has an $ATTRIBUTE_LIST pointing to extension records for additional $MFT runs
    let ext_record_ids = extract_attr_list_mft_data_records(handle, geom, rec0);
    if !ext_record_ids.is_empty() && !runs.is_empty() {
        let mut ext_buf = vec![0u8; read_len];
        for ext_id in ext_record_ids {
            if ext_id == 0 {
                continue;
            }
            if let Some(disk_off) = mft_record_disk_offset(ext_id, &runs, geom) {
                // Align read down to sector boundary
                let sec = geom.bytes_per_sector;
                let aligned_off = (disk_off / sec) * sec;
                let delta = (disk_off - aligned_off) as usize;
                let need = (delta + geom.bytes_per_record).div_ceil(sec as usize) * sec as usize;
                if ext_buf.len() < need {
                    ext_buf.resize(need, 0);
                }
                if let Ok(n) = handle.read_exact_at(aligned_off, &mut ext_buf[..need])
                    && n >= delta + geom.bytes_per_record
                {
                    let rec = &mut ext_buf[delta..delta + geom.bytes_per_record];
                    if apply_usa_fixup(rec) {
                        runs.extend(extract_unnamed_data_runs(rec));
                    }
                }
            }
        }
    }

    if runs.is_empty() {
        // Fallback: single contiguous extent from MftStartLcn
        let clusters = geom.mft_valid_data_len.div_ceil(geom.bytes_per_cluster);
        runs.push(DataRun {
            vcn: 0,
            lcn: geom.mft_start_lcn,
            cluster_count: clusters.max(1),
        });
    } else {
        runs.sort_by_key(|r| r.vcn);
        runs.dedup_by_key(|r| r.vcn);
    }

    Ok(runs)
}

fn mft_record_disk_offset(mft_id: u64, runs: &[DataRun], geom: &NtfsVolumeGeometry) -> Option<u64> {
    let byte_off = mft_id.checked_mul(geom.bytes_per_record as u64)?;
    let target_vcn = byte_off / geom.bytes_per_cluster;
    let in_cluster = byte_off % geom.bytes_per_cluster;
    for r in runs {
        if target_vcn >= r.vcn && target_vcn < r.vcn + r.cluster_count {
            let lcn = r.lcn + (target_vcn - r.vcn);
            return Some(lcn * geom.bytes_per_cluster + in_cluster);
        }
    }
    None
}

fn compute_total_run_bytes(runs: &[DataRun], bytes_per_cluster: u64) -> u64 {
    runs.iter().fold(0u64, |acc, r| {
        acc.saturating_add(r.cluster_count.saturating_mul(bytes_per_cluster))
    })
}

fn extract_unnamed_data_runs(rec: &[u8]) -> Vec<DataRun> {
    let mut runs = Vec::new();
    let mut offset = read_u16(rec, 20) as usize;
    while offset + 16 <= rec.len() {
        let attr_type = read_u32(rec, offset);
        if attr_type == ATTR_END {
            break;
        }
        let attr_len = read_u32(rec, offset + 4) as usize;
        if attr_len < 16 || offset + attr_len > rec.len() {
            break;
        }
        let non_resident = rec[offset + 8];
        let name_len = rec[offset + 9];
        if attr_type == ATTR_DATA && name_len == 0 && non_resident != 0 && attr_len >= 64 {
            let lowest_vcn = read_u64(rec, offset + 16);
            let mp_off = read_u16(rec, offset + 32) as usize;
            if mp_off < attr_len {
                decode_data_runs(
                    &rec[offset + mp_off..offset + attr_len],
                    lowest_vcn,
                    &mut runs,
                );
            }
        }
        offset += attr_len;
    }
    runs
}

fn extract_attr_list_mft_data_records(
    handle: &VolumeHandle,
    geom: &NtfsVolumeGeometry,
    rec0: &[u8],
) -> Vec<u64> {
    let mut ids = Vec::new();
    let mut offset = read_u16(rec0, 20) as usize;
    while offset + 16 <= rec0.len() {
        let attr_type = read_u32(rec0, offset);
        if attr_type == ATTR_END {
            break;
        }
        let attr_len = read_u32(rec0, offset + 4) as usize;
        if attr_len < 16 || offset + attr_len > rec0.len() {
            break;
        }
        if attr_type == ATTR_ATTRIBUTE_LIST {
            let non_resident = rec0[offset + 8];
            if non_resident == 0 && attr_len >= 24 {
                let val_len = read_u32(rec0, offset + 16) as usize;
                let val_off = read_u16(rec0, offset + 20) as usize;
                if val_off + val_len <= attr_len {
                    parse_attr_list_bytes(
                        &rec0[offset + val_off..offset + val_off + val_len],
                        &mut ids,
                    );
                }
            } else if non_resident != 0 && attr_len >= 64 {
                let data_size = read_u64(rec0, offset + 48) as usize;
                let mp_off = read_u16(rec0, offset + 32) as usize;
                if mp_off < attr_len && data_size > 0 && data_size <= 4 * 1024 * 1024 {
                    let mut list_runs = Vec::new();
                    decode_data_runs(&rec0[offset + mp_off..offset + attr_len], 0, &mut list_runs);
                    let mut raw = Vec::with_capacity(data_size);
                    for r in list_runs {
                        let bytes = (r.cluster_count * geom.bytes_per_cluster) as usize;
                        let mut tmp = vec![0u8; bytes];
                        if let Ok(got) =
                            handle.read_exact_at(r.lcn * geom.bytes_per_cluster, &mut tmp)
                        {
                            raw.extend_from_slice(&tmp[..got]);
                        }
                    }
                    raw.truncate(data_size);
                    parse_attr_list_bytes(&raw, &mut ids);
                }
            }
        }
        offset += attr_len;
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn parse_attr_list_bytes(bytes: &[u8], out_ids: &mut Vec<u64>) {
    let mut pos = 0usize;
    while pos + 26 <= bytes.len() {
        let entry_type = read_u32(bytes, pos);
        let entry_len = read_u16(bytes, pos + 4) as usize;
        let name_len = bytes[pos + 6];
        if entry_len < 26 || pos + entry_len > bytes.len() {
            break;
        }
        if entry_type == ATTR_DATA && name_len == 0 {
            let mft_ref = read_u64(bytes, pos + 16) & 0x0000_FFFF_FFFF_FFFF;
            if mft_ref != 0 {
                out_ids.push(mft_ref);
            }
        }
        pos += entry_len;
    }
}

/// Decodes NTFS variable-length mapping pairs (data runs).
pub(crate) fn decode_data_runs(bytes: &[u8], start_vcn: u64, out: &mut Vec<DataRun>) {
    let mut pos = 0usize;
    let mut cur_vcn = start_vcn;
    let mut cur_lcn: i64 = 0;

    while pos < bytes.len() {
        let header = bytes[pos];
        pos += 1;
        if header == 0 {
            break;
        }
        let len_size = (header & 0x0F) as usize;
        let off_size = ((header >> 4) & 0x0F) as usize;
        if len_size == 0 || len_size > 8 || off_size > 8 || pos + len_size + off_size > bytes.len()
        {
            break;
        }

        let mut cluster_count = 0u64;
        for i in 0..len_size {
            cluster_count |= (bytes[pos + i] as u64) << (i * 8);
        }
        pos += len_size;

        if off_size > 0 {
            let mut lcn_delta = 0i64;
            for i in 0..off_size {
                lcn_delta |= (bytes[pos + i] as i64) << (i * 8);
            }
            if off_size < 8 && (bytes[pos + off_size - 1] & 0x80) != 0 {
                lcn_delta |= !0i64 << (off_size * 8);
            }
            pos += off_size;
            cur_lcn = cur_lcn.wrapping_add(lcn_delta);
            if cur_lcn >= 0 && cluster_count > 0 {
                out.push(DataRun {
                    vcn: cur_vcn,
                    lcn: cur_lcn as u64,
                    cluster_count,
                });
            }
        }
        cur_vcn = cur_vcn.saturating_add(cluster_count);
    }
}

/// Applies the NTFS Update Sequence Array (USA) fixup to a raw MFT record in-place.
pub(crate) fn apply_usa_fixup(rec: &mut [u8]) -> bool {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return false;
    }
    let usa_offset = read_u16(rec, 4) as usize;
    let usa_count = read_u16(rec, 6) as usize;
    if usa_count < 2 || usa_offset + usa_count * 2 > rec.len() {
        return false;
    }
    let usn0 = rec[usa_offset];
    let usn1 = rec[usa_offset + 1];

    for i in 1..usa_count {
        let sector_end = i * USA_SECTOR_STRIDE;
        if sector_end > rec.len() {
            break;
        }
        if rec[sector_end - 2] != usn0 || rec[sector_end - 1] != usn1 {
            return false;
        }
        let fix_pos = usa_offset + i * 2;
        rec[sector_end - 2] = rec[fix_pos];
        rec[sector_end - 1] = rec[fix_pos + 1];
    }
    true
}

/// Zero-copy parser for a single MFT record (base or extension).
fn parse_mft_record(mft_id: u64, rec: &mut [u8]) -> Option<ParsedMftEntry> {
    if !apply_usa_fixup(rec) {
        return None;
    }
    let rec_flags = read_u16(rec, 22);
    // Bit 0 = IN_USE; skip deleted / unused MFT slots
    if (rec_flags & 0x0001) == 0 {
        return None;
    }

    let is_dir = (rec_flags & 0x0002) != 0;
    let base_record = read_u64(rec, 32) & 0x0000_FFFF_FFFF_FFFF;
    let first_attr = read_u16(rec, 20) as usize;
    let used_size = (read_u32(rec, 24) as usize).min(rec.len());

    let mut flags = if is_dir {
        NodeFlags::IS_DIR
    } else {
        NodeFlags::NONE
    };
    let mut modified_unix = 0i64;
    let mut fn_modified_unix = 0i64;
    let mut logical_size = 0u64;
    let mut allocated_size = 0u64;
    let mut ads_count = 0u16;
    let mut ads_bytes = 0u64;
    let mut names = RecordNames::Empty;

    let mut offset = first_attr;
    while offset + 16 <= used_size {
        let attr_type = read_u32(rec, offset);
        if attr_type == ATTR_END {
            break;
        }
        let attr_len = read_u32(rec, offset + 4) as usize;
        if attr_len < 16 || offset + attr_len > used_size {
            break;
        }
        let non_resident = rec[offset + 8];
        let name_len = rec[offset + 9] as usize;
        let name_off = read_u16(rec, offset + 10) as usize;
        let attr_flags = read_u16(rec, offset + 12);

        match attr_type {
            ATTR_STANDARD_INFO if non_resident == 0 && attr_len >= 24 => {
                let val_len = read_u32(rec, offset + 16) as usize;
                let val_off = read_u16(rec, offset + 20) as usize;
                if val_len >= 36 && val_off + val_len <= attr_len {
                    let val = &rec[offset + val_off..offset + val_off + val_len];
                    let mtime_ft = read_u64(val, 8);
                    modified_unix = filetime_to_unix(mtime_ft);
                    let dos_attrs = read_u32(val, 32);
                    if (dos_attrs & FA_READONLY) != 0 {
                        flags.insert(NodeFlags::IS_READONLY);
                    }
                    if (dos_attrs & FA_HIDDEN) != 0 {
                        flags.insert(NodeFlags::IS_HIDDEN);
                    }
                    if (dos_attrs & FA_SYSTEM) != 0 {
                        flags.insert(NodeFlags::IS_SYSTEM);
                    }
                    if (dos_attrs & FA_COMPRESSED) != 0 {
                        flags.insert(NodeFlags::IS_COMPRESSED);
                    }
                    if (dos_attrs & FA_SPARSE) != 0 {
                        flags.insert(NodeFlags::IS_SPARSE);
                    }
                    if (dos_attrs & FA_ENCRYPTED) != 0 {
                        flags.insert(NodeFlags::IS_ENCRYPTED);
                    }
                    if (dos_attrs & FA_REPARSE_POINT) != 0 {
                        flags.insert(NodeFlags::IS_REPARSE_POINT);
                    }
                    if (dos_attrs & (FA_RECALL_ON_DATA_ACCESS | FA_RECALL_ON_OPEN | FA_OFFLINE))
                        != 0
                    {
                        flags.insert(NodeFlags::IS_CLOUD_ONLY);
                    }
                }
            }
            ATTR_FILE_NAME if non_resident == 0 && attr_len >= 24 => {
                let val_len = read_u32(rec, offset + 16) as usize;
                let val_off = read_u16(rec, offset + 20) as usize;
                if val_len >= 66 && val_off + val_len <= attr_len {
                    let val = &rec[offset + val_off..offset + val_off + val_len];
                    let parent_mft = read_u64(val, 0) & 0x0000_FFFF_FFFF_FFFF;
                    if fn_modified_unix == 0 {
                        fn_modified_unix = filetime_to_unix(read_u64(val, 16));
                    }
                    let fn_len = val[64] as usize;
                    let namespace = val[65];
                    let name_byte_len = fn_len * 2;
                    if 66 + name_byte_len <= val.len() {
                        let name = decode_utf16le(&val[66..66 + name_byte_len]);
                        names.push(NameEntry {
                            parent_mft,
                            namespace,
                            name,
                        });
                    }
                }
            }
            ATTR_DATA if !is_dir => {
                // Determine if unnamed primary stream, WofCompressedData, or regular ADS
                let is_ads = name_len > 0;
                let is_wof_stream = if is_ads && name_off + name_len * 2 <= attr_len {
                    utf16le_eq_ascii(
                        &rec[offset + name_off..offset + name_off + name_len * 2],
                        "WofCompressedData",
                    )
                } else {
                    false
                };

                if is_wof_stream {
                    flags.insert(NodeFlags::IS_COMPRESSED);
                } else if is_ads {
                    ads_count = ads_count.saturating_add(1);
                    flags.insert(NodeFlags::HAS_ADS);
                }

                if (attr_flags & 0x0001) != 0 {
                    flags.insert(NodeFlags::IS_COMPRESSED);
                }
                if (attr_flags & 0x8000) != 0 {
                    flags.insert(NodeFlags::IS_SPARSE);
                }
                if (attr_flags & 0x4000) != 0 {
                    flags.insert(NodeFlags::IS_ENCRYPTED);
                }

                if non_resident == 0 && attr_len >= 24 {
                    // Resident data lives inside the MFT record -> 0 extra clusters allocated on disk
                    let val_len = read_u32(rec, offset + 16) as u64;
                    if !is_wof_stream {
                        logical_size = logical_size.saturating_add(val_len);
                        if is_ads {
                            ads_bytes = ads_bytes.saturating_add(val_len);
                        }
                    }
                } else if non_resident != 0 && attr_len >= 64 {
                    let lowest_vcn = read_u64(rec, offset + 16);
                    // Only the first extent (lowest_vcn == 0) stores total stream sizes!
                    if lowest_vcn == 0 {
                        let mp_off = read_u16(rec, offset + 32) as usize;
                        let comp_unit = read_u16(rec, offset + 34);
                        let virt_alloc = read_u64(rec, offset + 40);
                        let real_size = read_u64(rec, offset + 48);

                        // For compressed/sparse attributes, NTFS stores the true physical on-disk
                        // allocation at offset 64..72 (`TotalAllocated` / `compressed_size`).
                        let has_compressed_size = (comp_unit != 0 || (attr_flags & 0x8001) != 0)
                            && mp_off >= 72
                            && attr_len >= 72;
                        let phys_alloc = if has_compressed_size {
                            read_u64(rec, offset + 64)
                        } else {
                            virt_alloc
                        };

                        if is_wof_stream {
                            // CompactOS WOF: primary stream already gave uncompressed logical_size
                            // (with 0 sparse physical bytes); WofCompressedData holds physical disk bytes!
                            allocated_size = allocated_size.saturating_add(phys_alloc);
                        } else {
                            logical_size = logical_size.saturating_add(real_size);
                            allocated_size = allocated_size.saturating_add(phys_alloc);
                            if is_ads {
                                ads_bytes = ads_bytes.saturating_add(phys_alloc.max(real_size));
                            }
                        }
                    }
                }
            }
            ATTR_REPARSE_POINT if non_resident == 0 && attr_len >= 24 => {
                flags.insert(NodeFlags::IS_REPARSE_POINT);
                let val_len = read_u32(rec, offset + 16) as usize;
                let val_off = read_u16(rec, offset + 20) as usize;
                if val_len >= 4 && val_off + 4 <= attr_len {
                    let tag = read_u32(rec, offset + val_off);
                    if tag == IO_REPARSE_TAG_WOF {
                        flags.insert(NodeFlags::IS_COMPRESSED);
                    } else if (tag & 0xFFFF_0FFF) == 0x9000_001A {
                        // Cloud Files API reparse tags (OneDrive / iCloud / Dropbox Files On-Demand)
                        flags.insert(NodeFlags::IS_CLOUD_ONLY);
                    }
                }
            }
            _ => {}
        }

        offset += attr_len;
    }

    if modified_unix == 0 {
        modified_unix = fn_modified_unix;
    }

    if base_record != 0 {
        // Extension MFT record -> merge into base_record later
        if names.is_empty() && logical_size == 0 && allocated_size == 0 && ads_count == 0 {
            return None;
        }
        Some(ParsedMftEntry::Extension {
            base_mft_id: base_record,
            extra_flags: flags,
            logical_size,
            allocated_size,
            ads_count,
            ads_bytes,
            names,
        })
    } else {
        Some(ParsedMftEntry::Base {
            mft_id,
            flags,
            modified_unix,
            logical_size,
            allocated_size,
            ads_count,
            ads_bytes,
            names,
        })
    }
}

/// Filters out 8.3 DOS short-name aliases when a Win32/POSIX name exists for the same parent,
/// preserving genuine hardlinks (distinct `(parent, name)` pairs).
fn resolve_record_names(names: Vec<NameEntry>) -> Vec<(u64, String)> {
    if names.is_empty() {
        return Vec::new();
    }
    if names.len() == 1 {
        let e = names.into_iter().next().unwrap();
        return vec![(e.parent_mft, e.name)];
    }

    // Group by parent_mft to drop DOS-only (namespace == 2) aliases if a non-DOS name exists
    let mut non_dos_parents: Vec<u64> = Vec::with_capacity(names.len());
    for e in &names {
        if e.namespace != 2 && !non_dos_parents.contains(&e.parent_mft) {
            non_dos_parents.push(e.parent_mft);
        }
    }

    let mut result: Vec<(u64, String)> = Vec::with_capacity(names.len());
    for e in names {
        if e.namespace == 2 && non_dos_parents.contains(&e.parent_mft) {
            continue;
        }
        if !result
            .iter()
            .any(|(p, n)| *p == e.parent_mft && *n == e.name)
        {
            result.push((e.parent_mft, e.name));
        }
    }
    result
}

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let n = bytes.len() / 2;
    if n <= 260 {
        // Fast stack path: eliminates >99.9% of temporary Vec<u16> heap allocations across 1M+ records
        let mut stack = [0u16; 260];
        for (dst, chunk) in stack.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *dst = u16::from_le_bytes([chunk[0], chunk[1]]);
        }
        String::from_utf16_lossy(&stack[..n])
    } else {
        let mut units = Vec::with_capacity(n);
        for chunk in bytes.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        String::from_utf16_lossy(&units)
    }
}

fn utf16le_eq_ascii(bytes: &[u8], ascii: &str) -> bool {
    if bytes.len() != ascii.len() * 2 {
        return false;
    }
    for (chunk, &a) in bytes.as_chunks::<2>().0.iter().zip(ascii.as_bytes()) {
        if chunk[0] != a || chunk[1] != 0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_data_runs_signed_and_multi() {
        // Run 1: len=0x10 (1 byte), off=+0x0020 (2 bytes) -> header 0x21
        // Run 2: len=0x05 (1 byte), off=-0x10 (1 byte = 0xF0) -> header 0x11
        // Terminator: 0x00
        let bytes = [0x21, 0x10, 0x20, 0x00, 0x11, 0x05, 0xF0, 0x00];
        let mut runs = Vec::new();
        decode_data_runs(&bytes, 0, &mut runs);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].vcn, 0);
        assert_eq!(runs[0].lcn, 0x20);
        assert_eq!(runs[0].cluster_count, 0x10);
        assert_eq!(runs[1].vcn, 0x10);
        assert_eq!(runs[1].lcn, 0x10);
        assert_eq!(runs[1].cluster_count, 0x05);
    }

    #[test]
    fn test_usa_fixup_and_dos_filter() {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // usa_offset
        rec[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa_count (1 usn + 2 sectors)
        // USN = 0x1234
        rec[48..50].copy_from_slice(&0x1234u16.to_le_bytes());
        // Original bytes for sector 1 & 2
        rec[50..52].copy_from_slice(&0xABCDu16.to_le_bytes());
        rec[52..54].copy_from_slice(&0xEF01u16.to_le_bytes());
        // Place USN at ends of 512-byte sectors
        rec[510..512].copy_from_slice(&0x1234u16.to_le_bytes());
        rec[1022..1024].copy_from_slice(&0x1234u16.to_le_bytes());

        assert!(apply_usa_fixup(&mut rec));
        assert_eq!(&rec[510..512], &0xABCDu16.to_le_bytes());
        assert_eq!(&rec[1022..1024], &0xEF01u16.to_le_bytes());

        let names = vec![
            NameEntry {
                parent_mft: 5,
                namespace: 2,
                name: "PROGRA~1".into(),
            },
            NameEntry {
                parent_mft: 5,
                namespace: 1,
                name: "Program Files".into(),
            },
            NameEntry {
                parent_mft: 42,
                namespace: 1,
                name: "HardlinkCopy".into(),
            },
        ];
        let resolved = resolve_record_names(names);
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0], (5, "Program Files".to_string()));
        assert_eq!(resolved[1], (42, "HardlinkCopy".to_string()));
    }
}
