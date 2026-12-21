#[cfg(windows)]
use crate::actions::{install_explorer_menu, uninstall_explorer_menu};
use crate::actions::{
    is_explorer_menu_installed, move_to_trash, open_item, open_terminal_at, reveal_in_file_manager,
    show_properties,
};
use crate::colors::{Palette, all_categories, color_for_ext, describe_ext};
use crate::i18n::Lang;
#[cfg(windows)]
use crate::icons::draw_bolt_icon;
use crate::icons::{
    draw_color_swatch, draw_drive_icon, draw_file_icon, draw_folder_icon, draw_tree_box,
};
use crate::settings::AppSettings;
use crate::treemap::{HoverInfo, TreemapEvent, TreemapWidget, export_treemap_png};
use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Modifiers, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use irontree_core::drives::{DriveInfo, is_elevated, list_drives, relaunch_as_admin_with_path};
use irontree_core::duplicates::{DuplicateProgress, DuplicateReport, find_duplicates};
use irontree_core::export::{
    DiffKind, SnapshotDiffReport, diff_snapshot_against_tree, export_csv, export_json_summary,
    load_snapshot, save_snapshot,
};
use irontree_core::fallback::scan_parallel;
use irontree_core::format::{
    format_bytes, format_count, format_signed_bytes, format_timestamp, parse_size_filter,
};
use irontree_core::model::{EngineKind, NO_NODE, NodeFlags, ScanProgress, ScanTree, SizeMode};
use irontree_core::search::{
    SearchQuery, SearchSort, cmp_ascii_case_insensitive, search_tree_cancellable,
};
use irontree_core::tree_builder::rebuild_with_replaced_subtree;
use irontree_core::{ScanOptions, scan_multiple_paths, scan_path_with_options};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActiveTab {
    Tree,
    FileView,
    Insights,
    Duplicates,
    SnapshotDiff,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum InsightsSubTab {
    DevBloat,
    Caches,
    LargestFiles,
    Ads,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DiffFilterMode {
    All,
    GrewOrAdded,
    ShrankOrRemoved,
    DirsOnly,
    FilesOnly,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TreeSortCol {
    Name,
    Allocated,
    Logical,
    Items,
    Files,
    Folders,
    Modified,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ScrollMode {
    Center,
    EnsureVisible,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum VisibleTreeRow {
    Node {
        idx: u32,
        depth: u16,
    },
    FileGroup {
        parent_dir: u32,
        depth: u16,
        file_count: u32,
        allocated: u64,
        logical: u64,
        latest_mtime: i64,
    },
}

impl VisibleTreeRow {
    #[inline]
    fn node_idx(self) -> Option<u32> {
        match self {
            VisibleTreeRow::Node { idx, .. } => Some(idx),
            VisibleTreeRow::FileGroup { .. } => None,
        }
    }
}

struct ActiveScan {
    target: PathBuf,
    progress: Arc<ScanProgress>,
    rx: Receiver<Result<ScanTree, String>>,
}

struct ActiveDupScan {
    progress: Arc<DuplicateProgress>,
    rx: Receiver<DuplicateReport>,
}

struct ActiveSearch {
    seq: u64,
    cancel: Arc<AtomicBool>,
    rx: Receiver<(u64, Vec<u32>, usize)>,
}

enum BgJobResult {
    Status {
        text: String,
        is_error: bool,
    },
    SnapshotDiff(Result<SnapshotDiffReport, String>),
    SubtreeRescanned {
        tree: Arc<ScanTree>,
        target_idx: u32,
        elapsed_ms: u64,
        folder_name: String,
    },
    BatchDeleted {
        succeeded: Vec<u32>,
        failed: Vec<String>,
        freed_bytes: u64,
    },
}

struct ActiveBgJob {
    label: String,
    rx: Receiver<BgJobResult>,
}

struct DeleteItem {
    node_idx: u32,
    path: PathBuf,
    size: u64,
    is_dir: bool,
}

struct DeleteBatchRequest {
    items: Vec<DeleteItem>,
}

impl DeleteBatchRequest {
    fn total_bytes(&self) -> u64 {
        self.items
            .iter()
            .fold(0u64, |acc, it| acc.saturating_add(it.size))
    }
}

pub struct IronTreeApp {
    // Persistent settings & system state
    settings: AppSettings,
    drives: Vec<DriveInfo>,
    selected_target: PathBuf,
    selected_all_drives: bool,
    is_admin: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    explorer_menu_installed: bool,
    prefer_raw_mft: bool,

    // Active scan & background job state
    tree: Option<Arc<ScanTree>>,
    tree_revision: u64,
    active_scan: Option<ActiveScan>,
    bg_jobs: Vec<ActiveBgJob>,
    status_banner: Option<(String, bool)>,

    // Safe deferred deletion overlay (prevents Arc::get_mut failures during background jobs)
    deleted_overlay: HashSet<u32>,
    pending_tree_deletes: Vec<u32>,

    // Navigation, sorting & scroll-to-selected
    active_tab: ActiveTab,
    insights_subtab: InsightsSubTab,
    tree_sort_col: TreeSortCol,
    tree_sort_asc: bool,
    selected_node: Option<u32>,
    pending_scroll: Option<ScrollMode>,
    last_tree_visible_range: Range<usize>,
    last_tree_viewport_h: f32,
    treemap_root: u32,
    treemap_history: Vec<u32>,
    expanded_dirs: HashSet<u32>,
    expanded_file_groups: HashSet<u32>,
    visible_tree_rows: Vec<VisibleTreeRow>,
    tree_rows_dirty: bool,
    highlight_ext_id: Option<u16>,

    // Instant File View / Search state (defaults to files_only = true, pre-populated largest-first!)
    search_query: SearchQuery,
    search_sort: SearchSort,
    search_results: Vec<u32>,
    search_total_matched: usize,
    search_seq: u64,
    search_debounce_until: Option<Instant>,
    active_search: Option<ActiveSearch>,
    focus_search_input: bool,

    // Bulk selection state for Insights & Duplicates
    insight_checked: HashSet<u32>,
    dup_checked: HashSet<u32>,

    // Duplicate finder state
    dup_active: Option<ActiveDupScan>,
    dup_report: Option<DuplicateReport>,

    // Snapshot diff state
    diff_report: Option<SnapshotDiffReport>,
    diff_filter: DiffFilterMode,

    // Widgets & modal dialogs
    treemap: TreemapWidget,
    pending_delete: Option<DeleteBatchRequest>,
}

impl IronTreeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        let settings = AppSettings::load();
        let drives = list_drives();
        let default_target = initial_path
            .clone()
            .or_else(|| drives.first().map(|d| d.root.clone()))
            .unwrap_or_else(|| PathBuf::from("."));

        let is_admin = is_elevated();
        let explorer_menu_installed = is_explorer_menu_installed();
        let default_sort = match settings.size_mode {
            SizeMode::Allocated => TreeSortCol::Allocated,
            SizeMode::Logical => TreeSortCol::Logical,
        };

        let mut app = Self {
            settings,
            drives,
            selected_target: default_target,
            selected_all_drives: false,
            is_admin,
            explorer_menu_installed,
            prefer_raw_mft: true,
            tree: None,
            tree_revision: 0,
            active_scan: None,
            bg_jobs: Vec::new(),
            status_banner: None,
            deleted_overlay: HashSet::new(),
            pending_tree_deletes: Vec::new(),
            active_tab: ActiveTab::Tree,
            insights_subtab: InsightsSubTab::DevBloat,
            tree_sort_col: default_sort,
            tree_sort_asc: false,
            selected_node: None,
            pending_scroll: None,
            last_tree_visible_range: 0..0,
            last_tree_viewport_h: 400.0,
            treemap_root: 0,
            treemap_history: Vec::new(),
            expanded_dirs: HashSet::new(),
            expanded_file_groups: HashSet::new(),
            visible_tree_rows: Vec::new(),
            tree_rows_dirty: false,
            highlight_ext_id: None,
            search_query: SearchQuery {
                files_only: true,
                max_results: 30_000,
                ..Default::default()
            },
            search_sort: SearchSort::AllocatedDesc,
            search_results: Vec::new(),
            search_total_matched: 0,
            search_seq: 0,
            search_debounce_until: None,
            active_search: None,
            focus_search_input: false,
            insight_checked: HashSet::new(),
            dup_checked: HashSet::new(),
            dup_active: None,
            dup_report: None,
            diff_report: None,
            diff_filter: DiffFilterMode::All,
            treemap: TreemapWidget::default(),
            pending_delete: None,
        };

        app.apply_theme(&cc.egui_ctx);

        if let Some(p) = initial_path {
            app.start_scan(p, cc.egui_ctx.clone());
        }

        app
    }

    #[inline]
    fn lang(&self) -> Lang {
        self.settings.lang
    }

    fn palette(&self) -> Palette {
        if self.settings.dark_mode {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let mut visuals = if self.settings.dark_mode {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let p = self.palette();
        visuals.panel_fill = p.bg_panel;
        visuals.window_fill = p.bg_card;
        visuals.selection.bg_fill = p.bg_row_selected;
        visuals.hyperlink_color = p.accent;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border_subtle);
        ctx.set_visuals(visuals);
    }

    #[inline]
    fn is_node_deleted(&self, tree: &ScanTree, idx: u32) -> bool {
        tree.nodes[idx as usize].flags.is_deleted() || self.deleted_overlay.contains(&idx)
    }

    /// Finds the mounted volume/drive matching the scanned root path (for Drive Storage Capacity bar).
    fn matched_drive_for_path(&self, path: &Path) -> Option<&DriveInfo> {
        let target_norm = path.to_string_lossy().to_ascii_uppercase();
        self.drives
            .iter()
            .filter(|d| {
                let r = d.root.to_string_lossy().to_ascii_uppercase();
                target_norm.starts_with(&r)
            })
            .max_by_key(|d| d.root.as_os_str().len())
    }

    fn schedule_search(&mut self, immediate: bool) {
        if let Some(active) = &self.active_search {
            active.cancel.store(true, AtomicOrdering::Relaxed);
        }
        self.search_debounce_until = Some(if immediate {
            Instant::now()
        } else {
            Instant::now() + Duration::from_millis(80)
        });
    }

    fn pump_async_search(&mut self, ctx: &egui::Context) {
        if let Some(due) = self.search_debounce_until
            && Instant::now() >= due
        {
            self.search_debounce_until = None;
            if let Some(tree) = self.tree.as_ref().map(Arc::clone) {
                if let Some(prev) = self.active_search.take() {
                    prev.cancel.store(true, AtomicOrdering::Relaxed);
                }
                self.search_seq = self.search_seq.wrapping_add(1);
                let seq = self.search_seq;
                let query = self.search_query.clone();
                let sort = self.search_sort;
                let mode = self.settings.size_mode;
                let cancel = Arc::new(AtomicBool::new(false));
                let bg_cancel = Arc::clone(&cancel);
                let (tx, rx) = mpsc::channel();
                let repaint_ctx = ctx.clone();

                std::thread::spawn(move || {
                    let (matches, total) =
                        search_tree_cancellable(&tree, &query, sort, mode, &bg_cancel);
                    if !bg_cancel.load(AtomicOrdering::Relaxed) {
                        let _ = tx.send((seq, matches, total));
                        repaint_ctx.request_repaint();
                    }
                });

                self.active_search = Some(ActiveSearch { seq, cancel, rx });
            } else {
                self.search_results.clear();
                self.search_total_matched = 0;
            }
        }
    }

    fn flush_pending_tree_deletes(&mut self) {
        if self.pending_tree_deletes.is_empty() {
            return;
        }
        if let Some(arc_tree) = self.tree.as_mut()
            && let Some(tree_mut) = Arc::get_mut(arc_tree)
        {
            for idx in self.pending_tree_deletes.drain(..) {
                tree_mut.mark_deleted(idx);
            }
            self.deleted_overlay.clear();
            self.tree_revision = self.tree_revision.wrapping_add(1);
            self.tree_rows_dirty = true;
            self.treemap.invalidate();
            self.schedule_search(true);
        }
    }

    fn start_scan(&mut self, target: PathBuf, ctx: egui::Context) {
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel();
        }
        if let Some(prev_s) = self.active_search.take() {
            prev_s.cancel.store(true, AtomicOrdering::Relaxed);
        }
        if let Some(prev_d) = self.dup_active.take() {
            prev_d.progress.cancel();
        }

        self.selected_all_drives = false;
        self.selected_target = target.clone();
        self.settings.record_recent(&target);
        self.status_banner = None;
        self.dup_report = None;
        self.diff_report = None;
        self.highlight_ext_id = None;
        self.deleted_overlay.clear();
        self.pending_tree_deletes.clear();
        self.insight_checked.clear();
        self.dup_checked.clear();

        let progress = Arc::new(ScanProgress::new());
        let bg_progress = Arc::clone(&progress);
        let opts = ScanOptions {
            prefer_raw_mft: self.prefer_raw_mft,
            mft_for_subdirs: self.settings.mft_for_subdirs,
        };
        let (tx, rx) = mpsc::channel();

        std::thread::spawn(move || {
            let res = scan_path_with_options(&target, &opts, bg_progress);
            let _ = tx.send(res);
            ctx.request_repaint();
        });

        self.active_scan = Some(ActiveScan {
            target: self.selected_target.clone(),
            progress,
            rx,
        });
    }

    fn start_scan_all_drives(&mut self, ctx: egui::Context) {
        let lang = self.lang();
        self.drives = list_drives();
        let paths: Vec<PathBuf> = self.drives.iter().map(|d| d.root.clone()).collect();
        if paths.is_empty() {
            self.status_banner = Some((
                lang.t("No local drives found.", "Yerel disk bulunamadı.")
                    .to_string(),
                true,
            ));
            return;
        }
        if paths.len() == 1 {
            self.start_scan(paths[0].clone(), ctx);
            return;
        }

        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel();
        }
        if let Some(prev_s) = self.active_search.take() {
            prev_s.cancel.store(true, AtomicOrdering::Relaxed);
        }
        if let Some(prev_d) = self.dup_active.take() {
            prev_d.progress.cancel();
        }

        self.selected_all_drives = true;
        self.status_banner = None;
        self.dup_report = None;
        self.diff_report = None;
        self.highlight_ext_id = None;
        self.deleted_overlay.clear();
        self.pending_tree_deletes.clear();
        self.insight_checked.clear();
        self.dup_checked.clear();

        let root_label = lang.t("All Local Drives", "Tüm Yerel Diskler").to_string();
        let display_target = PathBuf::from(&root_label);
        let progress = Arc::new(ScanProgress::new());
        let bg_progress = Arc::clone(&progress);
        let opts = ScanOptions {
            prefer_raw_mft: self.prefer_raw_mft,
            mft_for_subdirs: self.settings.mft_for_subdirs,
        };
        let (tx, rx) = mpsc::channel();

        std::thread::spawn(move || {
            let res = scan_multiple_paths(&paths, &root_label, &opts, bg_progress);
            let _ = tx.send(res);
            ctx.request_repaint();
        });

        self.active_scan = Some(ActiveScan {
            target: display_target,
            progress,
            rx,
        });
    }

    fn start_rescan_folder(&mut self, node_idx: u32, ctx: egui::Context) {
        let Some(base_tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        if (node_idx as usize) >= base_tree.nodes.len() {
            return;
        }
        let dir_idx = if base_tree.nodes[node_idx as usize].flags.is_dir() {
            node_idx
        } else {
            let parent = base_tree.nodes[node_idx as usize].parent;
            if parent == NO_NODE {
                return;
            }
            parent
        };
        if dir_idx == base_tree.root_index {
            if base_tree.is_multi_root() {
                self.start_scan_all_drives(ctx);
            } else {
                self.start_scan(base_tree.root_path.clone(), ctx);
            }
            return;
        }

        let lang = self.lang();
        let folder_path = base_tree.full_path(dir_idx);
        let folder_name = base_tree.node_name(dir_idx).to_string();
        let job_label = format!(
            "{} {}...",
            lang.t("Rescanning folder", "Klasör yeniden taranıyor:"),
            folder_name
        );

        self.spawn_bg_job(job_label, ctx, move || {
            let t0 = Instant::now();
            let progress = Arc::new(ScanProgress::new());
            match scan_parallel(&folder_path, None, Arc::clone(&progress)) {
                Ok(fresh) => {
                    let (merged, target_idx) =
                        rebuild_with_replaced_subtree(&base_tree, dir_idx, &fresh, &progress);
                    BgJobResult::SubtreeRescanned {
                        tree: Arc::new(merged),
                        target_idx,
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        folder_name,
                    }
                }
                Err(e) => BgJobResult::Status {
                    text: e,
                    is_error: true,
                },
            }
        });
    }

    fn trigger_export_treemap_png(&mut self, ctx: egui::Context) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let lang = self.lang();
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("irontree_treemap_2k.png")
            .add_filter("PNG Image", &["png"])
            .save_file()
        {
            let root_idx = self.treemap_root;
            let size_mode = self.settings.size_mode;
            let hl_ext = self.highlight_ext_id;
            let dark_mode = self.settings.dark_mode;
            self.spawn_bg_job(
                format!(
                    "{} {}...",
                    lang.t(
                        "Rendering 2K Treemap PNG to",
                        "2K Treemap PNG oluşturuluyor:"
                    ),
                    path.display()
                ),
                ctx,
                move || match export_treemap_png(
                    &tree, root_idx, size_mode, hl_ext, dark_mode, 2560, 1440, &path,
                ) {
                    Ok(()) => BgJobResult::Status {
                        text: format!(
                            "{} (2560×1440) -> {}",
                            lang.t("Saved 2K Treemap PNG", "2K Treemap PNG kaydedildi"),
                            path.display()
                        ),
                        is_error: false,
                    },
                    Err(e) => BgJobResult::Status {
                        text: e,
                        is_error: true,
                    },
                },
            );
        }
    }

    fn spawn_bg_job<F>(&mut self, label: impl Into<String>, ctx: egui::Context, job_fn: F)
    where
        F: FnOnce() -> BgJobResult + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = job_fn();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.bg_jobs.push(ActiveBgJob {
            label: label.into(),
            rx,
        });
    }

    fn poll_background_tasks(&mut self) {
        let lang = self.lang();

        if let Some(scan) = &self.active_scan
            && let Ok(result) = scan.rx.try_recv()
        {
            self.active_scan = None;
            match result {
                Ok(tree) => {
                    let root_idx = tree.root_index;
                    let fallback_msg = tree.fallback_reason.clone();
                    self.tree = Some(Arc::new(tree));
                    self.tree_revision = self.tree_revision.wrapping_add(1);
                    self.treemap_root = root_idx;
                    self.treemap_history.clear();
                    self.selected_node = Some(root_idx);
                    self.expanded_dirs.clear();
                    self.expanded_file_groups.clear();
                    self.expanded_dirs.insert(root_idx);
                    self.deleted_overlay.clear();
                    self.pending_tree_deletes.clear();
                    self.insight_checked.clear();
                    self.dup_checked.clear();
                    self.tree_rows_dirty = true;
                    self.treemap.invalidate();
                    self.drives = list_drives();
                    // Immediately pre-populate File View sorted largest-first!
                    self.schedule_search(true);
                    if let Some(msg) = fallback_msg {
                        self.status_banner = Some((msg, false));
                    } else {
                        self.status_banner = None;
                    }
                }
                Err(e) => {
                    self.status_banner = Some((e, true));
                }
            }
        }

        if let Some(search) = &self.active_search
            && let Ok((seq, matches, total)) = search.rx.try_recv()
        {
            if seq == self.search_seq {
                self.search_results = matches;
                self.search_total_matched = total;
            }
            if seq == search.seq {
                self.active_search = None;
            }
        }

        if let Some(dup) = &self.dup_active
            && let Ok(report) = dup.rx.try_recv()
        {
            self.dup_active = None;
            self.dup_checked.clear();
            self.dup_report = Some(report);
        }

        let mut completed = Vec::new();
        let mut i = 0;
        while i < self.bg_jobs.len() {
            if let Ok(res) = self.bg_jobs[i].rx.try_recv() {
                completed.push(res);
                self.bg_jobs.remove(i);
            } else {
                i += 1;
            }
        }

        for res in completed {
            match res {
                BgJobResult::Status { text, is_error } => {
                    self.status_banner = Some((text, is_error));
                }
                BgJobResult::SnapshotDiff(Ok(report)) => {
                    self.diff_report = Some(report);
                    self.status_banner = None;
                }
                BgJobResult::SnapshotDiff(Err(e)) => {
                    self.status_banner = Some((e, true));
                }
                BgJobResult::SubtreeRescanned {
                    tree,
                    target_idx,
                    elapsed_ms,
                    folder_name,
                } => {
                    let root_idx = tree.root_index;
                    let ancestors = tree.ancestor_chain(target_idx);
                    self.tree = Some(tree);
                    self.tree_revision = self.tree_revision.wrapping_add(1);
                    self.treemap_root = root_idx;
                    self.treemap_history.clear();
                    self.selected_node = Some(target_idx);
                    self.expanded_dirs.clear();
                    self.expanded_file_groups.clear();
                    for anc in ancestors {
                        self.expanded_dirs.insert(anc);
                    }
                    self.expanded_dirs.insert(target_idx);
                    self.deleted_overlay.clear();
                    self.pending_tree_deletes.clear();
                    self.insight_checked.clear();
                    self.dup_checked.clear();
                    self.dup_report = None;
                    self.diff_report = None;
                    self.tree_rows_dirty = true;
                    self.pending_scroll = Some(ScrollMode::Center);
                    self.treemap.invalidate();
                    self.schedule_search(true);
                    self.status_banner = Some((
                        format!(
                            "{} '{}' ({:.2}s)",
                            lang.t("Rescanned folder", "Klasör yeniden tarandı"),
                            folder_name,
                            elapsed_ms as f64 / 1000.0
                        ),
                        false,
                    ));
                }
                BgJobResult::BatchDeleted {
                    succeeded,
                    failed,
                    freed_bytes,
                } => {
                    let ok_count = succeeded.len();
                    for idx in succeeded {
                        self.deleted_overlay.insert(idx);
                        self.pending_tree_deletes.push(idx);
                        self.insight_checked.remove(&idx);
                        self.dup_checked.remove(&idx);
                    }
                    if ok_count > 0 {
                        self.tree_rows_dirty = true;
                        self.tree_revision = self.tree_revision.wrapping_add(1);
                        self.treemap.invalidate();
                        self.flush_pending_tree_deletes();
                    }
                    if failed.is_empty() {
                        self.status_banner = Some((
                            format!(
                                "{} {} {} ({})",
                                lang.t("Moved to Recycle Bin:", "Çöp Kutusuna taşındı:"),
                                ok_count,
                                lang.t("item(s)", "öğe"),
                                format_bytes(freed_bytes)
                            ),
                            false,
                        ));
                    } else {
                        self.status_banner = Some((
                            format!(
                                "{} {} ({}), {} {}: {}",
                                lang.t("Moved", "Taşındı"),
                                ok_count,
                                format_bytes(freed_bytes),
                                failed.len(),
                                lang.t("failed", "hatalı"),
                                failed[0]
                            ),
                            true,
                        ));
                    }
                }
            }
        }

        self.flush_pending_tree_deletes();
    }

    fn rebuild_visible_tree_rows(&mut self) {
        self.visible_tree_rows.clear();
        let Some(tree) = &self.tree else {
            self.tree_rows_dirty = false;
            return;
        };

        let sort_col = self.tree_sort_col;
        let sort_asc = self.tree_sort_asc;
        let is_default_order = sort_col == TreeSortCol::Allocated && !sort_asc;
        let group_loose = self.settings.group_loose_files;

        let cmp_nodes = |a: u32, b: u32| -> std::cmp::Ordering {
            let na = &tree.nodes[a as usize];
            let nb = &tree.nodes[b as usize];
            let ord = match sort_col {
                TreeSortCol::Name => {
                    cmp_ascii_case_insensitive(tree.node_name(a), tree.node_name(b))
                }
                TreeSortCol::Allocated => na
                    .allocated_size
                    .cmp(&nb.allocated_size)
                    .then_with(|| na.logical_size.cmp(&nb.logical_size)),
                TreeSortCol::Logical => na
                    .logical_size
                    .cmp(&nb.logical_size)
                    .then_with(|| na.allocated_size.cmp(&nb.allocated_size)),
                TreeSortCol::Items => {
                    let ia = na.file_count.saturating_add(na.dir_count);
                    let ib = nb.file_count.saturating_add(nb.dir_count);
                    ia.cmp(&ib)
                        .then_with(|| na.allocated_size.cmp(&nb.allocated_size))
                }
                TreeSortCol::Files => na
                    .file_count
                    .cmp(&nb.file_count)
                    .then_with(|| na.allocated_size.cmp(&nb.allocated_size)),
                TreeSortCol::Folders => na
                    .dir_count
                    .cmp(&nb.dir_count)
                    .then_with(|| na.allocated_size.cmp(&nb.allocated_size)),
                TreeSortCol::Modified => na
                    .modified_unix
                    .cmp(&nb.modified_unix)
                    .then_with(|| na.allocated_size.cmp(&nb.allocated_size)),
            };
            if sort_asc { ord } else { ord.reverse() }
        };

        enum SiblingRow {
            Dir(u32),
            Group {
                parent_dir: u32,
                file_count: u32,
                allocated: u64,
                logical: u64,
                latest_mtime: i64,
            },
        }

        let mut stack: Vec<VisibleTreeRow> = vec![VisibleTreeRow::Node {
            idx: tree.root_index,
            depth: 0,
        }];
        let mut sorted_children: Vec<u32> = Vec::new();
        let mut subdirs: Vec<u32> = Vec::new();
        let mut loose_files: Vec<u32> = Vec::new();
        let mut siblings: Vec<SiblingRow> = Vec::new();

        while let Some(row) = stack.pop() {
            match row {
                VisibleTreeRow::Node { idx, depth } => {
                    if self.is_node_deleted(tree, idx) {
                        continue;
                    }
                    let node = &tree.nodes[idx as usize];
                    self.visible_tree_rows.push(row);
                    if node.flags.is_dir() && self.expanded_dirs.contains(&idx) {
                        let children = tree.children_of(idx);
                        if group_loose {
                            subdirs.clear();
                            loose_files.clear();
                            for &ch in children {
                                if self.is_node_deleted(tree, ch) {
                                    continue;
                                }
                                if tree.nodes[ch as usize].flags.is_dir() {
                                    subdirs.push(ch);
                                } else {
                                    loose_files.push(ch);
                                }
                            }
                            if !subdirs.is_empty() && loose_files.len() >= 2 {
                                let mut grp_alloc = 0u64;
                                let mut grp_logic = 0u64;
                                let mut grp_mtime = 0i64;
                                for &f in &loose_files {
                                    let fnod = &tree.nodes[f as usize];
                                    grp_alloc = grp_alloc.saturating_add(fnod.allocated_size);
                                    grp_logic = grp_logic.saturating_add(fnod.logical_size);
                                    if fnod.modified_unix > grp_mtime {
                                        grp_mtime = fnod.modified_unix;
                                    }
                                }
                                siblings.clear();
                                siblings.extend(subdirs.iter().copied().map(SiblingRow::Dir));
                                siblings.push(SiblingRow::Group {
                                    parent_dir: idx,
                                    file_count: loose_files.len() as u32,
                                    allocated: grp_alloc,
                                    logical: grp_logic,
                                    latest_mtime: grp_mtime,
                                });
                                siblings.sort_unstable_by(|a, b| {
                                    let metrics =
                                        |s: &SiblingRow| -> (&str, u64, u64, u32, u32, u32, i64) {
                                            match *s {
                                                SiblingRow::Dir(d) => {
                                                    let n = &tree.nodes[d as usize];
                                                    (
                                                        tree.node_name(d),
                                                        n.allocated_size,
                                                        n.logical_size,
                                                        n.file_count.saturating_add(n.dir_count),
                                                        n.file_count,
                                                        n.dir_count,
                                                        n.modified_unix,
                                                    )
                                                }
                                                SiblingRow::Group {
                                                    file_count,
                                                    allocated,
                                                    logical,
                                                    latest_mtime,
                                                    ..
                                                } => (
                                                    "[Files]",
                                                    allocated,
                                                    logical,
                                                    file_count,
                                                    file_count,
                                                    0,
                                                    latest_mtime,
                                                ),
                                            }
                                        };
                                    let (na, aa, la, ia, fa, da, ma) = metrics(a);
                                    let (nb, ab, lb, ib, fb, db, mb) = metrics(b);
                                    let ord = match sort_col {
                                        TreeSortCol::Name => cmp_ascii_case_insensitive(na, nb),
                                        TreeSortCol::Allocated => {
                                            aa.cmp(&ab).then_with(|| la.cmp(&lb))
                                        }
                                        TreeSortCol::Logical => {
                                            la.cmp(&lb).then_with(|| aa.cmp(&ab))
                                        }
                                        TreeSortCol::Items => ia.cmp(&ib).then_with(|| aa.cmp(&ab)),
                                        TreeSortCol::Files => fa.cmp(&fb).then_with(|| aa.cmp(&ab)),
                                        TreeSortCol::Folders => {
                                            da.cmp(&db).then_with(|| aa.cmp(&ab))
                                        }
                                        TreeSortCol::Modified => {
                                            ma.cmp(&mb).then_with(|| aa.cmp(&ab))
                                        }
                                    };
                                    if sort_asc { ord } else { ord.reverse() }
                                });
                                let next_depth = depth.saturating_add(1);
                                for s in siblings.iter().rev() {
                                    match *s {
                                        SiblingRow::Dir(d) => {
                                            stack.push(VisibleTreeRow::Node {
                                                idx: d,
                                                depth: next_depth,
                                            });
                                        }
                                        SiblingRow::Group {
                                            parent_dir,
                                            file_count,
                                            allocated,
                                            logical,
                                            latest_mtime,
                                        } => {
                                            stack.push(VisibleTreeRow::FileGroup {
                                                parent_dir,
                                                depth: next_depth,
                                                file_count,
                                                allocated,
                                                logical,
                                                latest_mtime,
                                            });
                                        }
                                    }
                                }
                                continue;
                            }
                        }

                        sorted_children.clear();
                        sorted_children.extend(
                            children
                                .iter()
                                .copied()
                                .filter(|&ch| !self.is_node_deleted(tree, ch)),
                        );
                        if !is_default_order && sorted_children.len() > 1 {
                            sorted_children.sort_unstable_by(|&a, &b| cmp_nodes(a, b));
                        }
                        let next_depth = depth.saturating_add(1);
                        for &ch in sorted_children.iter().rev() {
                            stack.push(VisibleTreeRow::Node {
                                idx: ch,
                                depth: next_depth,
                            });
                        }
                    }
                }
                VisibleTreeRow::FileGroup {
                    parent_dir, depth, ..
                } => {
                    self.visible_tree_rows.push(row);
                    if self.expanded_file_groups.contains(&parent_dir) {
                        sorted_children.clear();
                        sorted_children.extend(
                            tree.children_of(parent_dir).iter().copied().filter(|&ch| {
                                !tree.nodes[ch as usize].flags.is_dir()
                                    && !self.is_node_deleted(tree, ch)
                            }),
                        );
                        if !is_default_order && sorted_children.len() > 1 {
                            sorted_children.sort_unstable_by(|&a, &b| cmp_nodes(a, b));
                        }
                        let next_depth = depth.saturating_add(1);
                        for &ch in sorted_children.iter().rev() {
                            stack.push(VisibleTreeRow::Node {
                                idx: ch,
                                depth: next_depth,
                            });
                        }
                    }
                }
            }
        }
        self.tree_rows_dirty = false;
    }

    fn toggle_tree_sort(&mut self, col: TreeSortCol) {
        if self.tree_sort_col == col {
            self.tree_sort_asc = !self.tree_sort_asc;
        } else {
            self.tree_sort_col = col;
            self.tree_sort_asc = col == TreeSortCol::Name;
        }
        self.tree_rows_dirty = true;
    }

    fn select_and_reveal_in_tree(&mut self, node_idx: u32, switch_to_tree: bool) {
        self.selected_node = Some(node_idx);
        if let Some(tree) = &self.tree {
            for anc in tree.ancestor_chain(node_idx) {
                if anc != node_idx {
                    self.expanded_dirs.insert(anc);
                }
            }
            // If selecting a loose file inside a grouped directory, also expand its `[N Files]` group!
            if self.settings.group_loose_files && !tree.nodes[node_idx as usize].flags.is_dir() {
                let parent = tree.nodes[node_idx as usize].parent;
                if parent != NO_NODE {
                    self.expanded_file_groups.insert(parent);
                }
            }
            self.tree_rows_dirty = true;
            self.pending_scroll = Some(ScrollMode::Center);
        }
        if switch_to_tree {
            self.active_tab = ActiveTab::Tree;
        }
    }

    fn drill_treemap_into(&mut self, dir_idx: u32) {
        if dir_idx != self.treemap_root {
            self.treemap_history.push(self.treemap_root);
            self.treemap_root = dir_idx;
            self.treemap.invalidate();
            self.select_and_reveal_in_tree(dir_idx, false);
        }
    }

    fn navigate_treemap_back(&mut self) {
        if let Some(prev) = self.treemap_history.pop() {
            self.treemap_root = prev;
            self.treemap.invalidate();
            self.select_and_reveal_in_tree(prev, false);
        } else if let Some(tree) = &self.tree {
            let parent = tree.nodes[self.treemap_root as usize].parent;
            if parent != NO_NODE {
                self.treemap_root = parent;
                self.treemap.invalidate();
                self.select_and_reveal_in_tree(parent, false);
            }
        }
    }

    fn trigger_delete_modal(&mut self, node_idx: u32) {
        self.trigger_batch_delete_modal(&[node_idx]);
    }

    fn trigger_batch_delete_modal(&mut self, indices: &[u32]) {
        let Some(tree) = &self.tree else { return };
        let mut items = Vec::new();
        for &idx in indices {
            if idx == tree.root_index
                || (tree.is_multi_root() && tree.nodes[idx as usize].parent == tree.root_index)
                || self.is_node_deleted(tree, idx)
            {
                continue;
            }
            let n = &tree.nodes[idx as usize];
            items.push(DeleteItem {
                node_idx: idx,
                path: tree.full_path(idx),
                size: tree.node_size(idx, self.settings.size_mode),
                is_dir: n.flags.is_dir(),
            });
        }
        if !items.is_empty() {
            self.pending_delete = Some(DeleteBatchRequest { items });
        }
    }

    fn execute_pending_delete(&mut self, ctx: egui::Context) {
        let Some(req) = self.pending_delete.take() else {
            return;
        };
        let lang = self.lang();
        let count = req.items.len();
        let label = if count == 1 {
            format!(
                "{} {}...",
                lang.t("Moving to Recycle Bin:", "Çöp Kutusuna taşınıyor:"),
                req.items[0]
                    .path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| req.items[0].path.display().to_string())
            )
        } else {
            format!(
                "{} {} {}...",
                lang.t("Moving to Recycle Bin:", "Çöp Kutusuna taşınıyor:"),
                count,
                lang.t("items", "öğe")
            )
        };

        self.spawn_bg_job(label, ctx, move || {
            let mut succeeded = Vec::new();
            let mut failed = Vec::new();
            let mut freed_bytes = 0u64;
            for item in req.items {
                match move_to_trash(&item.path) {
                    Ok(()) => {
                        succeeded.push(item.node_idx);
                        freed_bytes = freed_bytes.saturating_add(item.size);
                    }
                    Err(e) => failed.push(format!("{}: {}", item.path.display(), e)),
                }
            }
            BgJobResult::BatchDeleted {
                succeeded,
                failed,
                freed_bytes,
            }
        });
    }

    fn start_duplicate_scan(&mut self, ctx: egui::Context) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        if let Some(prev) = self.dup_active.take() {
            prev.progress.cancel();
        }
        self.settings.save();
        let min_bytes = parse_size_filter(&self.settings.dup_min_size).unwrap_or(1024 * 1024);
        let progress = Arc::new(DuplicateProgress::new());
        let bg_progress = Arc::clone(&progress);
        let (tx, rx) = mpsc::channel();

        std::thread::spawn(move || {
            let report = find_duplicates(&tree, min_bytes, bg_progress);
            let _ = tx.send(report);
            ctx.request_repaint();
        });

        self.dup_active = Some(ActiveDupScan { progress, rx });
    }

    fn auto_select_duplicates(&mut self, keep_oldest: bool) {
        let Some(tree) = &self.tree else { return };
        let Some(rep) = &self.dup_report else { return };
        self.dup_checked.clear();

        for g in &rep.groups {
            let alive: Vec<u32> = g
                .node_indices
                .iter()
                .copied()
                .filter(|&idx| !self.is_node_deleted(tree, idx))
                .collect();
            if alive.len() < 2 {
                continue;
            }
            let keep_idx = if keep_oldest {
                *alive
                    .iter()
                    .min_by_key(|&&idx| {
                        let ts = tree.nodes[idx as usize].modified_unix;
                        let sort_ts = if ts > 0 { ts } else { i64::MAX };
                        (sort_ts, tree.full_path_string(idx).len())
                    })
                    .unwrap()
            } else {
                *alive
                    .iter()
                    .min_by_key(|&&idx| tree.full_path_string(idx).len())
                    .unwrap()
            };
            for idx in alive {
                if idx != keep_idx {
                    self.dup_checked.insert(idx);
                }
            }
        }
    }

    fn handle_node_context_action(
        &mut self,
        ctx: &egui::Context,
        node_idx: u32,
        action: NodeContextAction,
    ) {
        let lang = self.lang();
        match action {
            NodeContextAction::None => {}
            NodeContextAction::ShowInTree => {
                self.select_and_reveal_in_tree(node_idx, true);
            }
            NodeContextAction::FocusTreemap => {
                self.settings.show_treemap = true;
                self.settings.save();
                self.drill_treemap_into(node_idx);
            }
            NodeContextAction::RescanFolder => {
                self.start_rescan_folder(node_idx, ctx.clone());
            }
            NodeContextAction::Open => {
                if let Some(tree) = &self.tree
                    && !(node_idx == tree.root_index && tree.is_multi_root())
                {
                    let p = tree.full_path(node_idx);
                    if let Err(e) = open_item(&p) {
                        self.status_banner = Some((e, true));
                    }
                }
            }
            NodeContextAction::Reveal => {
                if let Some(tree) = &self.tree
                    && !(node_idx == tree.root_index && tree.is_multi_root())
                {
                    let p = tree.full_path(node_idx);
                    if let Err(e) = reveal_in_file_manager(&p) {
                        self.status_banner = Some((e, true));
                    }
                }
            }
            NodeContextAction::OpenTerminal => {
                if let Some(tree) = &self.tree
                    && !(node_idx == tree.root_index && tree.is_multi_root())
                {
                    let p = tree.full_path(node_idx);
                    if let Err(e) = open_terminal_at(&p) {
                        self.status_banner = Some((e, true));
                    }
                }
            }
            NodeContextAction::CopyPath => {
                if let Some(tree) = &self.tree {
                    let p = tree.full_path_string(node_idx);
                    ctx.copy_text(p.clone());
                    self.status_banner = Some((
                        format!("{} {}", lang.t("Copied path:", "Yol kopyalandı:"), p),
                        false,
                    ));
                }
            }
            NodeContextAction::CopyName => {
                if let Some(tree) = &self.tree {
                    let name = tree.node_name(node_idx).to_string();
                    ctx.copy_text(name.clone());
                    self.status_banner = Some((
                        format!("{} {}", lang.t("Copied name:", "Ad kopyalandı:"), name),
                        false,
                    ));
                }
            }
            NodeContextAction::Properties => {
                if let Some(tree) = &self.tree
                    && !(node_idx == tree.root_index && tree.is_multi_root())
                {
                    let p = tree.full_path(node_idx);
                    if let Err(e) = show_properties(&p) {
                        self.status_banner = Some((e, true));
                    }
                }
            }
            NodeContextAction::Delete => {
                self.trigger_delete_modal(node_idx);
            }
        }
    }

    fn handle_path_context_action(&mut self, ctx: &egui::Context, path: &Path, action: PathAction) {
        let lang = self.lang();
        match action {
            PathAction::None => {}
            PathAction::Open => {
                if let Err(e) = open_item(path) {
                    self.status_banner = Some((e, true));
                }
            }
            PathAction::Reveal => {
                if let Err(e) = reveal_in_file_manager(path) {
                    self.status_banner = Some((e, true));
                }
            }
            PathAction::OpenTerminal => {
                if let Err(e) = open_terminal_at(path) {
                    self.status_banner = Some((e, true));
                }
            }
            PathAction::CopyPath => {
                let s = path.display().to_string();
                ctx.copy_text(s.clone());
                self.status_banner = Some((
                    format!("{} {}", lang.t("Copied path:", "Yol kopyalandı:"), s),
                    false,
                ));
            }
            PathAction::Properties => {
                if let Err(e) = show_properties(path) {
                    self.status_banner = Some((e, true));
                }
            }
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_delete.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.pending_delete = None;
            }
            return;
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && self.tree.is_some() {
            self.active_tab = ActiveTab::FileView;
            self.focus_search_input = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F5)) && self.active_scan.is_none() {
            if self.selected_all_drives && self.drives.len() > 1 {
                self.start_scan_all_drives(ctx.clone());
            } else {
                let target = self.selected_target.clone();
                self.start_scan(target, ctx.clone());
            }
            return;
        }

        if ctx.egui_wants_keyboard_input() || self.tree.is_none() {
            return;
        }

        if ctx.input(|i| {
            i.key_pressed(Key::Backspace) || (i.modifiers.alt && i.key_pressed(Key::ArrowLeft))
        }) {
            self.navigate_treemap_back();
            return;
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::C))
            && let Some(sel) = self.selected_node
        {
            self.handle_node_context_action(ctx, sel, NodeContextAction::CopyPath);
            return;
        }

        if ctx.input(|i| i.key_pressed(Key::Delete))
            && let Some(sel) = self.selected_node
        {
            self.trigger_delete_modal(sel);
            return;
        }

        if self.active_tab != ActiveTab::Tree {
            return;
        }
        if self.tree_rows_dirty {
            self.rebuild_visible_tree_rows();
        }
        if self.visible_tree_rows.is_empty() {
            return;
        }

        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };

        let cur_pos = self
            .selected_node
            .and_then(|sel| {
                self.visible_tree_rows
                    .iter()
                    .position(|r| r.node_idx() == Some(sel))
            })
            .unwrap_or(0);

        let (down, up, pg_down, pg_up, right, left, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::PageDown),
                i.key_pressed(Key::PageUp),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::Enter),
            )
        });

        let find_next_node = |rows: &[VisibleTreeRow], start: usize| -> Option<u32> {
            for r in rows.iter().skip(start) {
                if let Some(id) = r.node_idx() {
                    return Some(id);
                }
            }
            None
        };
        let find_prev_node = |rows: &[VisibleTreeRow], end_incl: usize| -> Option<u32> {
            for i in (0..=end_incl.min(rows.len().saturating_sub(1))).rev() {
                if let Some(id) = rows[i].node_idx() {
                    return Some(id);
                }
            }
            None
        };

        if down {
            if let Some(id) = find_next_node(&self.visible_tree_rows, cur_pos + 1) {
                self.selected_node = Some(id);
                self.pending_scroll = Some(ScrollMode::EnsureVisible);
            }
        } else if up {
            if cur_pos > 0
                && let Some(id) = find_prev_node(&self.visible_tree_rows, cur_pos - 1)
            {
                self.selected_node = Some(id);
                self.pending_scroll = Some(ScrollMode::EnsureVisible);
            }
        } else if pg_down {
            let target = (cur_pos + 20).min(self.visible_tree_rows.len() - 1);
            if let Some(id) = find_next_node(&self.visible_tree_rows, target)
                .or_else(|| find_prev_node(&self.visible_tree_rows, target))
            {
                self.selected_node = Some(id);
                self.pending_scroll = Some(ScrollMode::EnsureVisible);
            }
        } else if pg_up {
            let target = cur_pos.saturating_sub(20);
            if let Some(id) = find_prev_node(&self.visible_tree_rows, target)
                .or_else(|| find_next_node(&self.visible_tree_rows, target))
            {
                self.selected_node = Some(id);
                self.pending_scroll = Some(ScrollMode::EnsureVisible);
            }
        } else if right {
            if let Some(idx) = self.visible_tree_rows[cur_pos].node_idx() {
                let node = &tree.nodes[idx as usize];
                if node.flags.is_dir() && node.children_len > 0 {
                    if !self.expanded_dirs.contains(&idx) {
                        self.expanded_dirs.insert(idx);
                        self.tree_rows_dirty = true;
                    } else if let Some(next_id) =
                        find_next_node(&self.visible_tree_rows, cur_pos + 1)
                    {
                        self.selected_node = Some(next_id);
                        self.pending_scroll = Some(ScrollMode::EnsureVisible);
                    }
                }
            }
        } else if left {
            if let Some(idx) = self.visible_tree_rows[cur_pos].node_idx() {
                let node = &tree.nodes[idx as usize];
                if node.flags.is_dir() && self.expanded_dirs.contains(&idx) {
                    self.expanded_dirs.remove(&idx);
                    self.tree_rows_dirty = true;
                } else if node.parent != NO_NODE {
                    self.selected_node = Some(node.parent);
                    self.pending_scroll = Some(ScrollMode::EnsureVisible);
                }
            }
        } else if enter && let Some(idx) = self.visible_tree_rows[cur_pos].node_idx() {
            let node = &tree.nodes[idx as usize];
            if node.flags.is_dir() {
                self.expanded_dirs.insert(idx);
                self.tree_rows_dirty = true;
                self.drill_treemap_into(idx);
            } else {
                self.handle_node_context_action(ctx, idx, NodeContextAction::Open);
            }
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let lang = self.lang();
        let is_hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if is_hovering {
            let p = self.palette();
            egui::Area::new(egui::Id::NULL.with("drag_drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::ZERO)
                .show(ctx, |ui| {
                    let screen = ctx.content_rect();
                    ui.painter().rect_filled(
                        screen,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(10, 14, 24, 180),
                    );
                    let card = Rect::from_center_size(screen.center(), Vec2::new(410.0, 112.0));
                    ui.painter()
                        .rect_filled(card, CornerRadius::same(12), p.bg_card);
                    ui.painter().rect_stroke(
                        card,
                        CornerRadius::same(12),
                        Stroke::new(2.0, p.accent),
                        StrokeKind::Inside,
                    );
                    ui.painter().text(
                        Pos2::new(card.center().x, card.center().y - 12.0),
                        egui::Align2::CENTER_CENTER,
                        lang.t("Drop Folder to Scan", "Taramak için Klasörü Bırakın"),
                        FontId::proportional(20.0),
                        p.accent,
                    );
                    ui.painter().text(
                        Pos2::new(card.center().x, card.center().y + 18.0),
                        egui::Align2::CENTER_CENTER,
                        lang.t(
                            "Release anywhere inside IronTree to start scanning immediately",
                            "Hemen taramaya başlamak için pencerenin herhangi bir yerine bırakın",
                        ),
                        FontId::proportional(12.5),
                        p.text_muted,
                    );
                });
        }

        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(first_path) = dropped.first().map(|f| f.path().to_path_buf()) {
            let scan_dir = if first_path.is_dir() {
                first_path
            } else {
                first_path
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or(first_path)
            };
            self.start_scan(scan_dir, ctx.clone());
        }
    }

    fn trigger_admin_relaunch(&mut self, ctx: &egui::Context, pass_target: bool) {
        let target = if pass_target && !self.selected_all_drives {
            Some(self.selected_target.as_path())
        } else {
            None
        };
        match relaunch_as_admin_with_path(target) {
            Ok(()) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.status_banner = Some((e, true)),
        }
    }

    fn draw_top_bar(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

            // Mini branded 4-tile treemap emblem + IronTree title
            let (emblem_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            draw_brand_emblem(ui.painter(), emblem_rect);
            ui.label(
                RichText::new("IronTree")
                    .strong()
                    .size(16.0)
                    .color(p.text_primary),
            );
            ui.separator();

            let current_label = if self.selected_all_drives && self.drives.len() > 1 {
                format!(
                    "{} ({})",
                    lang.t("All Local Drives", "Tüm Yerel Diskler"),
                    self.drives.len()
                )
            } else {
                self.drives
                    .iter()
                    .find(|d| d.root == self.selected_target)
                    .map(|d| d.display_name())
                    .unwrap_or_else(|| self.selected_target.to_string_lossy().into_owned())
            };

            let avail_top_w = ui.available_width();
            let combo_w = if avail_top_w < 1050.0 { 145.0 } else { 195.0 };

            egui::ComboBox::from_id_salt("drive_selector")
                .width(combo_w)
                .selected_text(current_label)
                .show_ui(ui, |ui| {
                    if self.drives.len() > 1 {
                        let sum_used: u64 = self.drives.iter().map(|d| d.used_bytes).sum();
                        let sum_total: u64 = self.drives.iter().map(|d| d.total_bytes).sum();
                        let pct = if sum_total > 0 {
                            (sum_used as f64 / sum_total as f64) * 100.0
                        } else {
                            0.0
                        };
                        let all_lbl = format!(
                            "{} ({} {} • {} / {} • {:.0}%)",
                            lang.t("All Local Drives", "Tüm Yerel Diskler"),
                            self.drives.len(),
                            lang.t("drives", "disk"),
                            format_bytes(sum_used),
                            format_bytes(sum_total),
                            pct
                        );
                        if ui
                            .selectable_label(
                                self.selected_all_drives,
                                RichText::new(all_lbl).strong(),
                            )
                            .clicked()
                        {
                            self.selected_all_drives = true;
                        }
                        ui.separator();
                    }
                    for d in &self.drives {
                        let used_pct = d.used_fraction() * 100.0;
                        let label = format!(
                            "{}  ({} / {} • {:.0}%)",
                            d.display_name(),
                            format_bytes(d.used_bytes),
                            format_bytes(d.total_bytes),
                            used_pct
                        );
                        if ui
                            .selectable_label(
                                !self.selected_all_drives && self.selected_target == d.root,
                                label,
                            )
                            .clicked()
                        {
                            self.selected_all_drives = false;
                            self.selected_target = d.root.clone();
                        }
                    }
                });

            if ui
                .button(lang.t("Refresh", "Yenile"))
                .on_hover_text(lang.t("Refresh connected drives", "Bağlı diskleri yenile"))
                .clicked()
            {
                self.drives = list_drives();
            }

            if let Some(active) = &self.active_scan {
                if ui
                    .button(
                        RichText::new(lang.t("Cancel Scan", "İptal Et"))
                            .color(p.red)
                            .strong(),
                    )
                    .clicked()
                {
                    active.progress.cancel();
                }
            } else if ui
                .add(
                    egui::Button::new(
                        RichText::new(lang.t("Scan", "Tara"))
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(Color32::from_rgb(22, 163, 74)),
                )
                .on_hover_text(lang.t(
                    "Scan selected drive or folder (F5)",
                    "Seçili diski veya klasörü tara (F5)",
                ))
                .clicked()
            {
                if self.selected_all_drives && self.drives.len() > 1 {
                    self.start_scan_all_drives(ctx.clone());
                } else {
                    let target = self.selected_target.clone();
                    self.start_scan(target, ctx.clone());
                }
            }

            if ui.button(lang.t("Folder...", "Klasör...")).clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                self.start_scan(folder, ctx.clone());
            }

            if !self.settings.recent_paths.is_empty() {
                let mut picked_recent: Option<PathBuf> = None;
                let mut clear_recent = false;
                ui.menu_button(lang.t("Recent", "Son"), |ui| {
                    for recent in &self.settings.recent_paths {
                        if ui.button(recent.display().to_string()).clicked() {
                            picked_recent = Some(recent.clone());
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui
                        .button(lang.t("Clear Recent History", "Geçmişi Temizle"))
                        .clicked()
                    {
                        clear_recent = true;
                        ui.close();
                    }
                });
                if let Some(rp) = picked_recent {
                    self.start_scan(rp, ctx.clone());
                } else if clear_recent {
                    self.settings.recent_paths.clear();
                    self.settings.save();
                }
            }

            if self.tree.is_some() {
                ui.separator();
                ui.menu_button(lang.t("Export", "Dışa Aktar"), |ui| {
                    if ui
                        .button(lang.t("Export Full CSV...", "Tam CSV Dışa Aktar..."))
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("irontree_export.csv")
                            .add_filter("CSV", &["csv"])
                            .save_file()
                            && let Some(tree) = self.tree.as_ref().map(Arc::clone)
                        {
                            self.spawn_bg_job(
                                format!(
                                    "{} {}...",
                                    lang.t("Exporting CSV to", "CSV aktarılıyor:"),
                                    path.display()
                                ),
                                ctx.clone(),
                                move || match export_csv(&tree, &path) {
                                    Ok(rows) => BgJobResult::Status {
                                        text: format!(
                                            "{} {} -> {}",
                                            lang.t("Exported rows:", "Aktarılan satır:"),
                                            format_count(rows),
                                            path.display()
                                        ),
                                        is_error: false,
                                    },
                                    Err(e) => BgJobResult::Status {
                                        text: e,
                                        is_error: true,
                                    },
                                },
                            );
                        }
                        ui.close();
                    }
                    if ui
                        .button(lang.t("Export JSON Summary...", "JSON Özet Dışa Aktar..."))
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("irontree_summary.json")
                            .add_filter("JSON", &["json"])
                            .save_file()
                            && let Some(tree) = self.tree.as_ref().map(Arc::clone)
                        {
                            self.spawn_bg_job(
                                format!(
                                    "{} {}...",
                                    lang.t("Exporting JSON summary to", "JSON özet aktarılıyor:"),
                                    path.display()
                                ),
                                ctx.clone(),
                                move || match export_json_summary(&tree, &path, 50) {
                                    Ok(()) => BgJobResult::Status {
                                        text: format!(
                                            "{} {}",
                                            lang.t("Saved JSON summary:", "JSON özet kaydedildi:"),
                                            path.display()
                                        ),
                                        is_error: false,
                                    },
                                    Err(e) => BgJobResult::Status {
                                        text: e,
                                        is_error: true,
                                    },
                                },
                            );
                        }
                        ui.close();
                    }
                    if ui
                        .button(lang.t(
                            "Export 3D Treemap (2K PNG)...",
                            "3D Treemap Kaydet (2K PNG)...",
                        ))
                        .clicked()
                    {
                        self.trigger_export_treemap_png(ctx.clone());
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .button(lang.t(
                            "Save Snapshot (.irontree.json)...",
                            "Anlık Görüntü Kaydet (.irontree.json)...",
                        ))
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("baseline.irontree.json")
                            .add_filter("IronTree Snapshot", &["json"])
                            .save_file()
                            && let Some(tree) = self.tree.as_ref().map(Arc::clone)
                        {
                            self.spawn_bg_job(
                                format!(
                                    "{} {}...",
                                    lang.t("Saving snapshot to", "Anlık görüntü kaydediliyor:"),
                                    path.display()
                                ),
                                ctx.clone(),
                                move || match save_snapshot(&tree, &path, 1024 * 1024) {
                                    Ok(n) => BgJobResult::Status {
                                        text: format!(
                                            "{} ({}) -> {}",
                                            lang.t("Saved snapshot", "Anlık görüntü kaydedildi"),
                                            format_count(n as u64),
                                            path.display()
                                        ),
                                        is_error: false,
                                    },
                                    Err(e) => BgJobResult::Status {
                                        text: e,
                                        is_error: true,
                                    },
                                },
                            );
                        }
                        ui.close();
                    }
                });
            }

            // Right-aligned compact utility controls
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut copied_discord = false;
                ui.menu_button("?", |ui| {
                    ui.set_min_width(290.0);
                    ui.strong(lang.t(
                        "Keyboard & Mouse Shortcuts",
                        "Klavye ve Fare Kısayolları",
                    ));
                    ui.separator();
                    ui.small(lang.t(
                        "↑ / ↓ / PgUp / PgDn : Navigate Tree rows",
                        "↑ / ↓ / PgUp / PgDn : Ağaç satırlarında gezin",
                    ));
                    ui.small(lang.t(
                        "→ / ←              : Expand / Collapse or parent",
                        "→ / ←              : Klasörü aç / kapat veya üste çık",
                    ));
                    ui.small(lang.t(
                        "Enter              : Drill into folder / Open file",
                        "Enter              : Klasöre in / Dosyayı aç",
                    ));
                    ui.small(lang.t(
                        "Ctrl+F             : Focus File View search",
                        "Ctrl+F             : Dosya Görünümü aramasına odaklan",
                    ));
                    ui.small(lang.t(
                        "Ctrl+C             : Copy full path",
                        "Ctrl+C             : Tam yolu kopyala",
                    ));
                    ui.small(lang.t(
                        "Delete             : Move to Recycle Bin",
                        "Delete             : Çöp Kutusuna taşı",
                    ));
                    ui.small(lang.t(
                        "Backspace / Mouse4 : Treemap Back",
                        "Backspace / Mouse4 : Treemap Geri",
                    ));
                    ui.small(lang.t(
                        "F5                 : Rescan current target",
                        "F5                 : Yeniden tara",
                    ));
                    ui.separator();
                    ui.label(
                        RichText::new(format!(
                            "IronTree v{}  •  MIT Open Source",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .small()
                        .strong()
                        .color(p.text_primary),
                    );
                    if ui.button("GitHub  (HAYKIR/irontree)").clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(
                            "https://github.com/HAYKIR/irontree",
                        ));
                        ui.close();
                    }
                    if ui
                        .button(
                            RichText::new(lang.t(
                                "Support IronTree  (Buy Me a Coffee)",
                                "IronTree'ye Destek Ol  (Buy Me a Coffee)",
                            ))
                            .color(p.amber),
                        )
                        .clicked()
                    {
                        ctx.open_url(egui::OpenUrl::new_tab(
                            "https://buymeacoffee.com/haykir",
                        ));
                        ui.close();
                    }
                    if ui
                        .button(lang.t(
                            "Discord: @haykir  (Copy)",
                            "Discord: @haykir  (Kopyala)",
                        ))
                        .clicked()
                    {
                        ctx.copy_text("haykir".to_string());
                        copied_discord = true;
                        ui.close();
                    }
                });
                if copied_discord {
                    self.status_banner = Some((
                        lang.t(
                            "Copied Discord handle: haykir",
                            "Discord kullanıcı adı kopyalandı: haykir",
                        )
                        .to_string(),
                        false,
                    ));
                }

                if ui
                    .button(RichText::new(lang.code()).strong())
                    .on_hover_text(lang.t("Switch language to Turkish (TR)", "Dili İngilizce yap (EN)"))
                    .clicked()
                {
                    self.settings.lang = self.settings.lang.toggle();
                    self.settings.save();
                }

                let theme_lbl = if self.settings.dark_mode {
                    lang.t("Light", "Açık")
                } else {
                    lang.t("Dark", "Koyu")
                };
                if ui.button(theme_lbl).clicked() {
                    self.settings.dark_mode = !self.settings.dark_mode;
                    self.settings.save();
                    self.apply_theme(&ctx);
                }

                ui.menu_button(lang.t("Tools", "Araçlar"), |ui| {
                    #[cfg(windows)]
                    {
                        let menu_lbl = if self.explorer_menu_installed {
                            lang.t(
                                "✓ Remove Explorer Context Menu",
                                "✓ Explorer Sağ Tık Menüsünü Kaldır",
                            )
                        } else {
                            lang.t(
                                "Add 'Scan with IronTree' to Explorer Menu",
                                "Explorer Sağ Tık Menüsüne Ekle ('IronTree ile Tara')",
                            )
                        };
                        if ui.button(menu_lbl).clicked() {
                            if self.explorer_menu_installed {
                                match uninstall_explorer_menu() {
                                    Ok(()) => {
                                        self.explorer_menu_installed = false;
                                        self.status_banner = Some((
                                            lang.t(
                                                "Removed IronTree from Windows Explorer context menu.",
                                                "IronTree Windows Explorer sağ tık menüsünden kaldırıldı.",
                                            )
                                            .to_string(),
                                            false,
                                        ));
                                    }
                                    Err(e) => self.status_banner = Some((e, true)),
                                }
                            } else {
                                let label = lang.t("Scan with IronTree", "IronTree ile Tara");
                                match install_explorer_menu(label) {
                                    Ok(()) => {
                                        self.explorer_menu_installed = true;
                                        self.status_banner = Some((
                                            lang.t(
                                                "Added 'Scan with IronTree' to Windows Explorer right-click menu (folders & drives).",
                                                "'IronTree ile Tara' Windows Explorer sağ tık menüsüne eklendi (klasör ve diskler).",
                                            )
                                            .to_string(),
                                            false,
                                        ));
                                    }
                                    Err(e) => self.status_banner = Some((e, true)),
                                }
                            }
                            ui.close();
                        }
                        ui.separator();
                    }

                    if ui
                        .checkbox(
                            &mut self.settings.group_loose_files,
                            lang.t(
                                "Group Loose Files in Tree ([N Files])",
                                "Ağaçta Serbest Dosyaları Grupla ([N Dosya])",
                            ),
                        )
                        .changed()
                    {
                        self.settings.save();
                        self.tree_rows_dirty = true;
                    }
                    if ui
                        .checkbox(
                            &mut self.settings.show_treemap_headers,
                            lang.t(
                                "Show Folder Headers in 3D Treemap",
                                "3D Treemap Klasör Başlıklarını Göster",
                            ),
                        )
                        .changed()
                    {
                        self.settings.save();
                    }
                    if self.tree.is_some() {
                        ui.separator();
                        if ui
                            .button(lang.t(
                                "Export 3D Treemap (2K PNG)...",
                                "3D Treemap Kaydet (2K PNG)...",
                            ))
                            .clicked()
                        {
                            self.trigger_export_treemap_png(ctx.clone());
                            ui.close();
                        }
                    }
                });

                #[cfg(windows)]
                {
                    if self.is_admin {
                        if ui
                            .checkbox(
                                &mut self.settings.mft_for_subdirs,
                                RichText::new(lang.t("MFT Subdirs", "Alt MFT")).small(),
                            )
                            .on_hover_text(lang.t(
                                "Use raw NTFS $MFT + subtree filter even for subdirectories",
                                "Alt klasör taramalarında da ham NTFS $MFT filtresi kullan",
                            ))
                            .changed()
                        {
                            self.settings.save();
                        }
                        ui.label(
                            RichText::new(lang.t("Raw MFT (Admin)", "Ham MFT (Yönetici)"))
                                .color(p.green)
                                .small()
                                .strong(),
                        );
                    } else if ui
                        .button(
                            RichText::new(lang.t("Raw MFT (Admin)", "Ham MFT (Yönetici)"))
                                .color(p.amber)
                                .small()
                                .strong(),
                        )
                        .on_hover_text(lang.t(
                            "Relaunch as Administrator & auto-scan selected drive directly via raw NTFS $MFT (2-5s for full SSDs)",
                            "Yönetici olarak yeniden başlat ve seçili diski doğrudan ham NTFS $MFT üzerinden tara (SSD'de 2-5 sn)",
                        ))
                        .clicked()
                    {
                        self.trigger_admin_relaunch(&ctx, true);
                    }
                }
            });
        });
    }

    fn draw_telemetry_bar(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        if let Some(active) = &self.active_scan {
            let phase = active.progress.current_phase();
            let files = active.progress.files_scanned.load(AtomicOrdering::Relaxed);
            let dirs = active.progress.dirs_scanned.load(AtomicOrdering::Relaxed);
            let bytes = active.progress.bytes_scanned.load(AtomicOrdering::Relaxed);
            let elapsed = active.progress.elapsed().as_secs_f64();
            let rate = if elapsed > 0.05 {
                (files as f64 / elapsed) as u64
            } else {
                0
            };

            ui.horizontal(|ui| {
                ui.spinner();
                ui.strong(lang.scan_phase(phase));
                ui.label(format!(
                    "{}  |  {} {}  |  {} {}  |  {}  |  {} {}/s  |  {:.1}s",
                    active.target.display(),
                    format_count(files),
                    lang.t("files", "dosya"),
                    format_count(dirs),
                    lang.t("dirs", "klasör"),
                    format_bytes(bytes),
                    format_count(rate),
                    lang.t("files", "dosya"),
                    elapsed
                ));
            });

            if let Some(frac) = active.progress.fraction() {
                ui.add(
                    egui::ProgressBar::new(frac)
                        .show_percentage()
                        .desired_height(6.0),
                );
            } else {
                ui.add(
                    egui::ProgressBar::new(0.0)
                        .animate(true)
                        .desired_height(6.0),
                );
            }
            return;
        }

        if let Some(tree) = self.tree.as_ref().map(Arc::clone) {
            let s = &tree.stats;

            // Visual Drive Capacity Gauge Bar (supports both single drive & combined All-Local-Drives!)
            let gauge_info: Option<(String, u64, u64, u64)> = if tree.is_multi_root() {
                let total_b: u64 = self.drives.iter().map(|d| d.total_bytes).sum();
                let used_b: u64 = self.drives.iter().map(|d| d.used_bytes).sum();
                let free_b: u64 = self.drives.iter().map(|d| d.free_bytes).sum();
                if total_b > 0 {
                    Some((
                        format!(
                            "{} ({})",
                            lang.t("All Local Drives", "Tüm Yerel Diskler"),
                            self.drives.len()
                        ),
                        total_b,
                        used_b,
                        free_b,
                    ))
                } else {
                    None
                }
            } else {
                self.matched_drive_for_path(&tree.root_path)
                    .filter(|d| d.total_bytes > 0)
                    .map(|d| (d.display_name(), d.total_bytes, d.used_bytes, d.free_bytes))
            };

            if let Some((gauge_name, total_bytes, used_bytes, free_bytes)) = gauge_info {
                let total = total_bytes as f64;
                let scanned_frac = (s.total_allocated_bytes as f64 / total).clamp(0.0, 1.0) as f32;
                let used_frac = (used_bytes as f64 / total).clamp(0.0, 1.0) as f32;

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new(gauge_name)
                            .small()
                            .strong()
                            .color(p.text_primary),
                    );
                    let gauge_w = (ui.available_width() - 380.0).clamp(110.0, 320.0);
                    let (bar_rect, _) =
                        ui.allocate_exact_size(Vec2::new(gauge_w, 12.0), Sense::hover());
                    ui.painter()
                        .rect_filled(bar_rect, CornerRadius::same(4), p.bar_bg);

                    // Volume Used layer (muted slate-blue)
                    if used_frac > 0.0 {
                        let used_rect = Rect::from_min_max(
                            bar_rect.min,
                            Pos2::new(
                                bar_rect.min.x + bar_rect.width() * used_frac,
                                bar_rect.max.y,
                            ),
                        );
                        ui.painter().rect_filled(
                            used_rect,
                            CornerRadius::same(4),
                            Color32::from_rgba_unmultiplied(100, 116, 139, 150),
                        );
                    }
                    // Scanned Allocated layer (vivid accent)
                    if scanned_frac > 0.0 {
                        let scan_rect = Rect::from_min_max(
                            bar_rect.min,
                            Pos2::new(
                                bar_rect.min.x
                                    + bar_rect.width()
                                        * scanned_frac.min(used_frac.max(scanned_frac)),
                                bar_rect.max.y,
                            ),
                        );
                        let scan_col = if used_frac > 0.90 { p.red } else { p.accent };
                        ui.painter()
                            .rect_filled(scan_rect, CornerRadius::same(4), scan_col);
                    }
                    ui.painter().rect_stroke(
                        bar_rect,
                        CornerRadius::same(4),
                        Stroke::new(0.8, p.border_subtle),
                        StrokeKind::Inside,
                    );

                    ui.label(
                        RichText::new(format!(
                            "{}: {}  •  {}: {} ({:.1}%)  •  {}: {}",
                            lang.t("Total", "Toplam"),
                            format_bytes(total_bytes),
                            lang.t("Used", "Kullanılan"),
                            format_bytes(used_bytes),
                            used_frac * 100.0,
                            lang.t("Free", "Boş"),
                            format_bytes(free_bytes),
                        ))
                        .small()
                        .color(p.text_muted),
                    );
                });
                ui.add_space(3.0);
            }

            // Telemetry pills row
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(7.0, 4.0);

                let engine_col = match tree.engine {
                    EngineKind::NtfsRawMft => p.green,
                    _ => p.accent,
                };
                stat_pill(
                    ui,
                    lang.t("Engine", "Motor"),
                    tree.engine.label(),
                    engine_col,
                    &p,
                );
                stat_pill(
                    ui,
                    lang.t("Time", "Süre"),
                    &format!(
                        "{:.2}s ({}/s)",
                        s.elapsed_ms as f64 / 1000.0,
                        format_count(s.files_per_sec() as u64)
                    ),
                    p.text_primary,
                    &p,
                );
                stat_pill(
                    ui,
                    lang.t("Allocated", "Diskte"),
                    &format_bytes(s.total_allocated_bytes),
                    p.accent,
                    &p,
                );
                stat_pill(
                    ui,
                    lang.t("Logical", "Mantıksal"),
                    &format_bytes(s.total_logical_bytes),
                    p.text_muted,
                    &p,
                );
                stat_pill(
                    ui,
                    lang.t("Items", "Kayıt"),
                    &format!(
                        "{} {} • {} {}",
                        format_count(s.total_files),
                        lang.t("files", "dosya"),
                        format_count(s.total_dirs),
                        lang.t("dirs", "klasör")
                    ),
                    p.text_primary,
                    &p,
                );
                if s.compression_saved_bytes > 0 {
                    stat_pill(
                        ui,
                        lang.t("Compressed", "Sıkıştırma"),
                        &format!("-{}", format_bytes(s.compression_saved_bytes)),
                        p.green,
                        &p,
                    );
                }
                if s.hardlink_deduped_count > 0 {
                    stat_pill(
                        ui,
                        lang.t("Hardlinks", "Hardlink"),
                        &format!(
                            "{} (-{})",
                            format_count(s.hardlink_deduped_count),
                            format_bytes(s.hardlink_saved_bytes)
                        ),
                        p.purple,
                        &p,
                    );
                }
                if s.ads_files_count > 0 {
                    stat_pill(ui, "ADS", &format_count(s.ads_files_count), p.amber, &p);
                }
                if s.cloud_only_count > 0 {
                    stat_pill(
                        ui,
                        lang.t("Cloud", "Bulut"),
                        &format!(
                            "{} ({})",
                            format_count(s.cloud_only_count),
                            format_bytes(s.cloud_only_logical_bytes)
                        ),
                        p.accent,
                        &p,
                    );
                }
                stat_pill(
                    ui,
                    "RAM",
                    &format_bytes(s.arena_memory_bytes),
                    p.text_muted,
                    &p,
                );
            });
        }

        if let Some(job) = self.bg_jobs.first() {
            ui.horizontal(|ui| {
                ui.spinner();
                let extra = if self.bg_jobs.len() > 1 {
                    format!(" (+{})", self.bg_jobs.len() - 1)
                } else {
                    String::new()
                };
                ui.label(
                    RichText::new(format!("{}{}", job.label, extra))
                        .small()
                        .color(p.accent),
                );
            });
        }

        if let Some((msg, is_err)) = &self.status_banner {
            let col = if *is_err { p.red } else { p.amber };
            let mut dismiss = false;
            let mut elevate_now = false;
            let show_elevate = cfg!(windows) && !self.is_admin && !*is_err && msg.contains("MFT");
            let display_msg = if show_elevate && lang == Lang::Tr {
                "Ham NTFS $MFT okumak için Yönetici izni gerekir (şu an hızlı NT Çekirdeği modu aktif)."
            } else {
                msg.as_str()
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(display_msg).color(col).small());
                if show_elevate
                    && ui
                        .small_button(
                            RichText::new(lang.t("Relaunch as Admin", "Yönetici Olarak Başlat"))
                                .color(p.amber)
                                .strong(),
                        )
                        .clicked()
                {
                    elevate_now = true;
                }
                if ui.small_button("×").clicked() {
                    dismiss = true;
                }
            });
            if elevate_now {
                self.trigger_admin_relaunch(&ctx, true);
            } else if dismiss {
                self.status_banner = None;
            }
        }
    }

    fn draw_welcome_screen(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        let avail_w = ui.available_width();
        let avail_h = ui.available_height();
        let content_w = (avail_w - 48.0).clamp(420.0, 920.0);
        let side_pad = ((avail_w - content_w) * 0.5).max(0.0);
        let top_pad = ((avail_h - 490.0) * 0.28).clamp(16.0, 100.0);

        ScrollArea::vertical()
            .id_salt("welcome_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(top_pad);
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);

                        // 1. Centered Hero Brand Header
                        ui.vertical_centered(|ui| {
                            let (logo_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                            draw_brand_emblem(ui.painter(), logo_rect);
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("IronTree")
                                    .size(30.0)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(lang.t(
                                    "Fast, Open-Source Disk Space Analyzer Built in Pure Rust",
                                    "Saf Rust ile Geliştirilen Açık Kaynak, Yüksek Hızlı Disk Analiz Aracı",
                                ))
                                .size(13.5)
                                .color(p.text_muted),
                            );
                        });

                        ui.add_space(16.0);

                        // 2. 3 Equal-Width Architectural Feature Pills (flush left & right with content_w!)
                        let badges = [
                            (
                                p.green,
                                lang.t("Raw NTFS $MFT & NT Kernel", "Ham NTFS $MFT & NT Çekirdeği"),
                            ),
                            (
                                p.accent,
                                lang.t("Van Wijk 3D Cushion Treemap", "Van Wijk 3D Cushion Treemap"),
                            ),
                            (
                                p.purple,
                                lang.t("Hardlink Dedup & BLAKE3", "Hardlink Tekilleştirme & BLAKE3"),
                            ),
                        ];
                        let pill_gap = 10.0;
                        let pill_col_w = (content_w - pill_gap * 2.0) / 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = pill_gap;
                            for (i, (col, txt)) in badges.into_iter().enumerate() {
                                let col_w = if i == 2 {
                                    (content_w - pill_col_w.floor() * 2.0 - pill_gap * 2.0).max(80.0)
                                } else {
                                    pill_col_w.floor()
                                };
                                ui.allocate_ui_with_layout(
                                    Vec2::new(col_w, 28.0),
                                    Layout::top_down_justified(Align::LEFT),
                                    |ui| {
                                        Frame::new()
                                            .fill(p.bg_card)
                                            .stroke(Stroke::new(1.0, p.border_subtle))
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(egui::Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    let (dot_r, _) = ui.allocate_exact_size(
                                                        Vec2::splat(7.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter()
                                                        .circle_filled(dot_r.center(), 3.3, col);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(txt)
                                                                .small()
                                                                .color(p.text_muted),
                                                        )
                                                        .truncate(),
                                                    );
                                                });
                                            });
                                    },
                                );
                            }
                        });

                        ui.add_space(14.0);

                        // 3. Full-Width Symmetrical Admin MFT Callout Banner (Windows non-admin)
                        #[cfg(windows)]
                        if !self.is_admin {
                            ui.allocate_ui_with_layout(
                                Vec2::new(content_w, 58.0),
                                Layout::top_down_justified(Align::LEFT),
                                |ui| {
                                    Frame::new()
                                        .fill(p.bg_card)
                                        .stroke(Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(245, 158, 11, 155),
                                        ))
                                        .corner_radius(CornerRadius::same(8))
                                        .inner_margin(egui::Margin::symmetric(14, 10))
                                        .show(ui, |ui| {
                                            let inner_w = ui.available_width();
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(inner_w, 36.0),
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(lang.t(
                                                                    "Restart as Administrator",
                                                                    "Yönetici Olarak Başlat",
                                                                ))
                                                                .color(Color32::from_rgb(18, 20, 26))
                                                                .strong(),
                                                            )
                                                            .fill(p.amber),
                                                        )
                                                        .clicked()
                                                    {
                                                        self.trigger_admin_relaunch(&ctx, false);
                                                    }
                                                    ui.add_space(8.0);
                                                    ui.with_layout(
                                                        Layout::left_to_right(Align::Center),
                                                        |ui| {
                                                            let (icon_r, _) = ui.allocate_exact_size(
                                                                Vec2::splat(18.0),
                                                                Sense::hover(),
                                                            );
                                                            draw_bolt_icon(
                                                                ui.painter(),
                                                                icon_r.center(),
                                                                p.amber,
                                                            );
                                                            ui.vertical(|ui| {
                                                                ui.spacing_mut().item_spacing.y =
                                                                    1.0;
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(lang.t(
                                                                            "Unlock Maximum Speed with Raw NTFS $MFT",
                                                                            "Ham NTFS $MFT ile Maksimum Hızı Açın",
                                                                        ))
                                                                        .strong()
                                                                        .color(p.text_primary),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(lang.t(
                                                                            "Reads the Master File Table sequentially — scans full SSD drives in ~2–5 seconds.",
                                                                            "Ana Dosya Tablosunu doğrudan sıralı okur — tüm SSD diskleri ~2–5 saniyede tarar.",
                                                                        ))
                                                                        .small()
                                                                        .color(p.text_muted),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            });
                                                        },
                                                    );
                                                },
                                            );
                                        });
                                },
                            );
                            ui.add_space(16.0);
                        }

                        // 4. Drives Section Header (exact content_w width)
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_w, 22.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                if ui.small_button(lang.t("Refresh", "Yenile")).clicked() {
                                    self.drives = list_drives();
                                }
                                if ui
                                    .small_button(lang.t("Browse Folder...", "Klasör Seç..."))
                                    .clicked()
                                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                                {
                                    self.start_scan(folder, ctx.clone());
                                }
                                if self.drives.len() > 1
                                    && ui
                                        .small_button(
                                            RichText::new(lang.t(
                                                "Scan All Drives",
                                                "Tüm Diskleri Tara",
                                            ))
                                            .color(p.accent)
                                            .strong(),
                                        )
                                        .on_hover_text(lang.t(
                                            "Scan all connected drives into one combined Tree, Treemap & BLAKE3 duplicate view",
                                            "Bağlı tüm diskleri tek bir birleşik Ağaç, Treemap ve BLAKE3 kopya görünümünde tara",
                                        ))
                                        .clicked()
                                {
                                    self.start_scan_all_drives(ctx.clone());
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} ({})",
                                            lang.t("Drives & Volumes", "Diskler ve Bölümler"),
                                            self.drives.len()
                                        ))
                                        .strong()
                                        .size(13.5)
                                        .color(p.text_primary),
                                    );
                                });
                            },
                        );
                        ui.add_space(8.0);

                        // 5. Perfectly Symmetrical Multi-Column Drive Card Grid (VERTICAL inside each card!)
                        let drives_clone = self.drives.clone();
                        let include_folder_card = drives_clone.len() == 1;
                        let total_cards =
                            drives_clone.len() + usize::from(include_folder_card);
                        let cols = if content_w < 580.0 {
                            1
                        } else if total_cards <= 2 || total_cards == 4 {
                            2
                        } else {
                            3
                        };
                        let gap = 12.0;
                        let base_col_w = ((content_w - gap * (cols - 1) as f32) / cols as f32).floor();
                        const CARD_OUTER_H: f32 = 132.0;

                        let mut scan_drive_req: Option<PathBuf> = None;
                        let mut pick_folder_req = false;

                        let rows = total_cards.div_ceil(cols);
                        for row_idx in 0..rows {
                            if row_idx > 0 {
                                ui.add_space(gap);
                            }
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for col_idx in 0..cols {
                                    let idx = row_idx * cols + col_idx;
                                    let col_w = if col_idx + 1 == cols {
                                        (content_w
                                            - base_col_w * (cols - 1) as f32
                                            - gap * (cols - 1) as f32)
                                            .max(180.0)
                                    } else {
                                        base_col_w
                                    };

                                    if idx < drives_clone.len() {
                                        let d = &drives_clone[idx];
                                        let frac = d.used_fraction();
                                        let bar_col = if frac > 0.90 {
                                            p.red
                                        } else if frac > 0.75 {
                                            p.amber
                                        } else {
                                            p.accent
                                        };

                                        // Explicit top_down layout so card contents NEVER inherit parent horizontal layout!
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(col_w, CARD_OUTER_H),
                                            Layout::top_down_justified(Align::LEFT),
                                            |ui| {
                                                Frame::new()
                                                    .fill(p.bg_card)
                                                    .stroke(Stroke::new(1.0, p.border_subtle))
                                                    .corner_radius(CornerRadius::same(8))
                                                    .inner_margin(14.0)
                                                    .show(ui, |ui| {
                                                        ui.vertical(|ui| {
                                                            let inner_w = ui.available_width();
                                                            ui.set_min_height(CARD_OUTER_H - 30.0);

                                                            // Row 1: Drive icon + name + % usage
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(inner_w, 20.0),
                                                                Layout::right_to_left(Align::Center),
                                                                |ui| {
                                                                    ui.label(
                                                                        RichText::new(format!(
                                                                            "{:.0}%",
                                                                            frac * 100.0
                                                                        ))
                                                                        .small()
                                                                        .strong()
                                                                        .color(bar_col),
                                                                    );
                                                                    ui.with_layout(
                                                                        Layout::left_to_right(
                                                                            Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            let (ir, _) = ui
                                                                                .allocate_exact_size(
                                                                                    Vec2::new(
                                                                                        18.0, 14.0,
                                                                                    ),
                                                                                    Sense::hover(),
                                                                                );
                                                                            draw_drive_icon(
                                                                                ui.painter(),
                                                                                ir.center(),
                                                                                bar_col,
                                                                                self.settings
                                                                                    .dark_mode,
                                                                            );
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    RichText::new(
                                                                                        d.display_name(),
                                                                                    )
                                                                                    .strong()
                                                                                    .size(14.0)
                                                                                    .color(
                                                                                        p.text_primary,
                                                                                    ),
                                                                                )
                                                                                .truncate(),
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            );

                                                            ui.add_space(9.0);

                                                            // Row 2: Full-width capacity bar
                                                            let (bar_rect, _) = ui
                                                                .allocate_exact_size(
                                                                    Vec2::new(inner_w, 9.0),
                                                                    Sense::hover(),
                                                                );
                                                            ui.painter().rect_filled(
                                                                bar_rect,
                                                                CornerRadius::same(4),
                                                                p.bar_bg,
                                                            );
                                                            let fill_rect = Rect::from_min_max(
                                                                bar_rect.min,
                                                                Pos2::new(
                                                                    bar_rect.min.x
                                                                        + bar_rect.width() * frac,
                                                                    bar_rect.max.y,
                                                                ),
                                                            );
                                                            ui.painter().rect_filled(
                                                                fill_rect,
                                                                CornerRadius::same(4),
                                                                bar_col,
                                                            );

                                                            ui.add_space(7.0);

                                                            // Row 3: Used / Total (left) + Free (right)
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(inner_w, 16.0),
                                                                Layout::right_to_left(Align::Center),
                                                                |ui| {
                                                                    ui.label(
                                                                        RichText::new(format!(
                                                                            "{} {}",
                                                                            format_bytes(
                                                                                d.free_bytes
                                                                            ),
                                                                            lang.t("free", "boş")
                                                                        ))
                                                                        .small()
                                                                        .color(p.green),
                                                                    );
                                                                    ui.with_layout(
                                                                        Layout::left_to_right(
                                                                            Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            ui.label(
                                                                                RichText::new(
                                                                                    format!(
                                                                                        "{} / {}",
                                                                                        format_bytes(
                                                                                            d.used_bytes
                                                                                        ),
                                                                                        format_bytes(
                                                                                            d.total_bytes
                                                                                        )
                                                                                    ),
                                                                                )
                                                                                .small()
                                                                                .color(p.text_muted),
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            );

                                                            ui.add_space(12.0);

                                                            // Row 4: Engine badge (left) + Scan CTA (right)
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(inner_w, 24.0),
                                                                Layout::right_to_left(Align::Center),
                                                                |ui| {
                                                                    if ui
                                                                        .add(
                                                                            egui::Button::new(
                                                                                RichText::new(
                                                                                    lang.t(
                                                                                        "Scan Drive",
                                                                                        "Diski Tara",
                                                                                    ),
                                                                                )
                                                                                .color(Color32::WHITE)
                                                                                .strong(),
                                                                            )
                                                                            .fill(
                                                                                Color32::from_rgb(
                                                                                    22, 163, 74,
                                                                                ),
                                                                            ),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        scan_drive_req =
                                                                            Some(d.root.clone());
                                                                    }
                                                                    ui.with_layout(
                                                                        Layout::left_to_right(
                                                                            Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            let (badge, bcol) =
                                                                                if d.supports_raw_mft
                                                                                {
                                                                                    if self.is_admin
                                                                                    {
                                                                                        (
                                                                                            "NTFS • Raw $MFT",
                                                                                            p.green,
                                                                                        )
                                                                                    } else {
                                                                                        (
                                                                                            "NTFS • NT Kernel",
                                                                                            p.text_muted,
                                                                                        )
                                                                                    }
                                                                                } else {
                                                                                    (
                                                                                        d.filesystem
                                                                                            .as_str(),
                                                                                        p.text_muted,
                                                                                    )
                                                                                };
                                                                            ui.label(
                                                                                RichText::new(badge)
                                                                                    .small()
                                                                                    .color(bcol),
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            );
                                                        });
                                                    });
                                            },
                                        );
                                    } else if include_folder_card && idx == drives_clone.len() {
                                        // Companion card when user has 1 drive -> perfectly balanced 2-column grid!
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(col_w, CARD_OUTER_H),
                                            Layout::top_down_justified(Align::LEFT),
                                            |ui| {
                                                Frame::new()
                                                    .fill(p.bg_card)
                                                    .stroke(Stroke::new(1.0, p.border_subtle))
                                                    .corner_radius(CornerRadius::same(8))
                                                    .inner_margin(14.0)
                                                    .show(ui, |ui| {
                                                        ui.vertical(|ui| {
                                                            let inner_w = ui.available_width();
                                                            ui.set_min_height(CARD_OUTER_H - 30.0);

                                                            ui.horizontal(|ui| {
                                                                let (fr, _) = ui.allocate_exact_size(
                                                                    Vec2::new(18.0, 14.0),
                                                                    Sense::hover(),
                                                                );
                                                                draw_folder_icon(
                                                                    ui.painter(),
                                                                    fr.center(),
                                                                    true,
                                                                    p.folder_gold,
                                                                );
                                                                ui.label(
                                                                    RichText::new(lang.t(
                                                                        "Scan Any Folder",
                                                                        "Herhangi Bir Klasörü Tara",
                                                                    ))
                                                                    .strong()
                                                                    .size(14.0)
                                                                    .color(p.text_primary),
                                                                );
                                                            });
                                                            ui.add_space(9.0);
                                                            ui.label(
                                                                RichText::new(lang.t(
                                                                    "Inspect a project directory, Downloads, or AppData — or drag & drop any folder here.",
                                                                    "Bir proje klasörünü, İndirilenler'i veya AppData'yı analiz edin — ya da klasörü buraya bırakın.",
                                                                ))
                                                                .small()
                                                                .color(p.text_muted),
                                                            );
                                                            ui.add_space(12.0);
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(inner_w, 24.0),
                                                                Layout::right_to_left(Align::Center),
                                                                |ui| {
                                                                    if ui
                                                                        .button(
                                                                            RichText::new(lang.t(
                                                                                "Select Folder...",
                                                                                "Klasör Seç...",
                                                                            ))
                                                                            .strong()
                                                                            .color(p.accent),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        pick_folder_req = true;
                                                                    }
                                                                },
                                                            );
                                                        });
                                                    });
                                            },
                                        );
                                    }
                                }
                            });
                        }

                        if let Some(root) = scan_drive_req {
                            self.start_scan(root, ctx.clone());
                        } else if pick_folder_req
                            && let Some(folder) = rfd::FileDialog::new().pick_folder()
                        {
                            self.start_scan(folder, ctx.clone());
                        }

                        ui.add_space(16.0);

                        // 6. Balanced Full-Width Footer Card (exact content_w width)
                        let mut picked_recent: Option<PathBuf> = None;
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_w, 40.0),
                            Layout::top_down_justified(Align::LEFT),
                            |ui| {
                                Frame::new()
                                    .fill(p.bg_card)
                                    .stroke(Stroke::new(1.0, p.border_subtle))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        if !self.settings.recent_paths.is_empty() {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    Vec2::new(8.0, 6.0);
                                                ui.label(
                                                    RichText::new(lang.t(
                                                        "Recent Scans:",
                                                        "Son Taramalar:",
                                                    ))
                                                    .small()
                                                    .strong()
                                                    .color(p.text_muted),
                                                );
                                                for path in &self.settings.recent_paths {
                                                    if ui
                                                        .small_button(path.display().to_string())
                                                        .clicked()
                                                    {
                                                        picked_recent = Some(path.clone());
                                                    }
                                                }
                                            });
                                            ui.add_space(6.0);
                                            ui.separator();
                                            ui.add_space(4.0);
                                        }
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                RichText::new(lang.t(
                                                    "Tip: Drag & drop any folder anywhere onto this window, or press F5 to scan the selected drive.",
                                                    "İpucu: Herhangi bir klasörü pencereye sürükleyip bırakabilir veya seçili diski taramak için F5'e basabilirsiniz.",
                                                ))
                                                .small()
                                                .color(p.text_muted),
                                            );
                                        });
                                    });
                            },
                        );
                        if let Some(rp) = picked_recent {
                            self.start_scan(rp, ctx.clone());
                        }

                        ui.add_space(10.0);

                        // 7. Subtle Community & Support Footer Strip (flush with content_w)
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_w, 22.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui
                                    .small_button(
                                        RichText::new(lang.t(
                                            "Support (Buy Me a Coffee)",
                                            "Destek Ol (Buy Me a Coffee)",
                                        ))
                                        .color(p.amber),
                                    )
                                    .on_hover_text("https://buymeacoffee.com/haykir")
                                    .clicked()
                                {
                                    ctx.open_url(egui::OpenUrl::new_tab(
                                        "https://buymeacoffee.com/haykir",
                                    ));
                                }
                                if ui
                                    .small_button("Discord: @haykir")
                                    .on_hover_text(lang.t(
                                        "Click to copy Discord username: haykir",
                                        "Discord kullanıcı adını kopyalamak için tıklayın: haykir",
                                    ))
                                    .clicked()
                                {
                                    ctx.copy_text("haykir".to_string());
                                    self.status_banner = Some((
                                        lang.t(
                                            "Copied Discord handle: haykir",
                                            "Discord kullanıcı adı kopyalandı: haykir",
                                        )
                                        .to_string(),
                                        false,
                                    ));
                                }
                                if ui
                                    .small_button("GitHub")
                                    .on_hover_text("https://github.com/HAYKIR/irontree")
                                    .clicked()
                                {
                                    ctx.open_url(egui::OpenUrl::new_tab(
                                        "https://github.com/HAYKIR/irontree",
                                    ));
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "IronTree v{}  •  MIT Open Source",
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .small()
                                        .color(p.text_muted),
                                    );
                                });
                            },
                        );
                    });
                });
                ui.add_space(24.0);
            });
    }

    /// Docked WizTree-style live File Types side panel (Top-Right pane alongside Tree View).
    /// Single-click highlights extension across the 3D Cushion Treemap (~2ms GPU re-shade).
    /// Double-click opens File View filtered to that extension!
    fn draw_file_types_side_panel(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let size_mode = self.settings.size_mode;
        let total = match size_mode {
            SizeMode::Allocated => tree.stats.total_allocated_bytes,
            SizeMode::Logical => tree.stats.total_logical_bytes,
        }
        .max(1) as f64;
        let ext_bytes = |e: &irontree_core::model::ExtStats| -> u64 {
            match size_mode {
                SizeMode::Allocated => e.allocated_size,
                SizeMode::Logical => e.logical_size,
            }
        };

        // Respect active SizeMode ordering (`ext_stats` is pre-sorted by allocated_size)
        let mut order: Vec<usize> = (0..tree.ext_stats.len()).collect();
        if size_mode == SizeMode::Logical {
            order.sort_unstable_by_key(|&i| std::cmp::Reverse(tree.ext_stats[i].logical_size));
        }

        // Panel header bar
        ui.horizontal(|ui| {
            ui.strong(lang.t("File Types", "Dosya Türleri"));
            ui.label(
                RichText::new(format!("({})", format_count(tree.ext_stats.len() as u64)))
                    .small()
                    .color(p.text_muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button("×")
                    .on_hover_text(lang.t("Hide File Types panel", "Dosya Türleri panelini gizle"))
                    .clicked()
                {
                    self.settings.show_file_types_panel = false;
                    self.settings.save();
                }
                if self.highlight_ext_id.is_some()
                    && ui
                        .small_button(
                            RichText::new(lang.t("Clear", "Temizle"))
                                .color(p.amber)
                                .small(),
                        )
                        .clicked()
                {
                    self.highlight_ext_id = None;
                }
            });
        });

        // Stacked visual extension share bar
        let (bar_rect, bar_resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 11.0), Sense::click());
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(3), p.bar_bg);

        let mut cursor_x = bar_rect.min.x;
        let mut hovered_bar_ext: Option<usize> = None;
        for &idx in order.iter().take(24) {
            let ext = &tree.ext_stats[idx];
            let w = ((ext_bytes(ext) as f64 / total) as f32) * bar_rect.width();
            if w >= 1.5 {
                let seg = Rect::from_min_max(
                    Pos2::new(cursor_x, bar_rect.min.y),
                    Pos2::new((cursor_x + w).min(bar_rect.max.x), bar_rect.max.y),
                );
                let is_hov = bar_resp.hover_pos().is_some_and(|pos| seg.contains(pos));
                if is_hov {
                    hovered_bar_ext = Some(idx);
                }
                ui.painter()
                    .rect_filled(seg, CornerRadius::ZERO, color_for_ext(&ext.extension));
                if is_hov {
                    ui.painter().rect_stroke(
                        seg,
                        CornerRadius::ZERO,
                        Stroke::new(1.5, Color32::WHITE),
                        StrokeKind::Inside,
                    );
                }
                cursor_x += w;
            }
        }

        let mut toggle_hl: Option<u16> = None;
        if let Some(idx) = hovered_bar_ext {
            let ext = &tree.ext_stats[idx];
            let sz = ext_bytes(ext);
            let pct = (sz as f64 / total) * 100.0;
            bar_resp.clone().on_hover_ui_at_pointer(|ui| {
                ui.strong(format!(
                    "{} — {}",
                    ext.extension,
                    describe_ext(&ext.extension, lang)
                ));
                ui.label(format!(
                    "{} ({:.2}%)  •  {} {}",
                    format_bytes(sz),
                    pct,
                    format_count(ext.file_count),
                    lang.t("files", "dosya")
                ));
            });
            if bar_resp.clicked() {
                toggle_hl = Some(ext.ext_id);
            }
        }

        ui.add_space(3.0);

        // Strict width math reserving 14px for the vertical scrollbar -> ZERO right-edge cutoff EVER!
        let avail_w = ui.available_width();
        let inner_w = (avail_w - 14.0).max(180.0);
        let show_desc = inner_w >= 285.0;
        let show_both_sizes = inner_w >= 450.0;

        let col_swatch = 11.0;
        let col_pct = 46.0;
        let col_size = 62.0;
        let col_size2 = if show_both_sizes { 62.0 } else { 0.0 };
        let col_files = 50.0;
        let col_ext = if show_desc {
            58.0
        } else {
            (inner_w - col_swatch - col_pct - col_size - col_size2 - col_files - 10.0).max(56.0)
        };
        let col_desc = if show_desc {
            (inner_w - col_swatch - col_ext - col_pct - col_size - col_size2 - col_files - 12.0)
                .max(48.0)
        } else {
            0.0
        };

        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 20.0), Sense::hover());
        ui.painter()
            .rect_filled(hdr_rect, CornerRadius::same(2), p.header_bg);
        ui.painter().line_segment(
            [
                Pos2::new(hdr_rect.min.x, hdr_rect.max.y),
                Pos2::new(hdr_rect.max.x, hdr_rect.max.y),
            ],
            Stroke::new(1.0, p.border_subtle),
        );

        let hcy = hdr_rect.center().y;
        let mut hx = hdr_rect.min.x + col_swatch + 4.0;
        ui.painter().text(
            Pos2::new(hx, hcy),
            egui::Align2::LEFT_CENTER,
            lang.t("Extension", "Uzantı"),
            FontId::proportional(10.5),
            p.text_muted,
        );
        hx += col_ext + 2.0;

        if show_desc {
            ui.painter().text(
                Pos2::new(hx, hcy),
                egui::Align2::LEFT_CENTER,
                lang.t("File Type", "Dosya Türü"),
                FontId::proportional(10.5),
                p.text_muted,
            );
            hx += col_desc + 2.0;
        }

        ui.painter().text(
            Pos2::new(hx + col_pct - 2.0, hcy),
            egui::Align2::RIGHT_CENTER,
            "%",
            FontId::proportional(10.5),
            p.text_muted,
        );
        hx += col_pct + 2.0;

        ui.painter().text(
            Pos2::new(hx + col_size - 2.0, hcy),
            egui::Align2::RIGHT_CENTER,
            if show_both_sizes {
                lang.t("Alloc", "Diskte")
            } else {
                lang.t("Size", "Boyut")
            },
            FontId::proportional(10.5),
            p.text_muted,
        );
        hx += col_size + 2.0;

        if show_both_sizes {
            ui.painter().text(
                Pos2::new(hx + col_size2 - 2.0, hcy),
                egui::Align2::RIGHT_CENTER,
                lang.t("Logic", "Mant."),
                FontId::proportional(10.5),
                p.text_muted,
            );
            hx += col_size2 + 2.0;
        }

        ui.painter().text(
            Pos2::new(hx + col_files - 2.0, hcy),
            egui::Align2::RIGHT_CENTER,
            lang.t("Files", "Dosya"),
            FontId::proportional(10.5),
            p.text_muted,
        );

        const ROW_H: f32 = 20.0;
        let mut filter_ext: Option<String> = None;

        ScrollArea::vertical()
            .id_salt("side_ext_stats_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, order.len(), |ui, range| {
                for row_pos in range {
                    let ext = &tree.ext_stats[order[row_pos]];
                    let sz = ext_bytes(ext);
                    let frac = (sz as f64 / total).clamp(0.0, 1.0) as f32;
                    let is_hl = self.highlight_ext_id == Some(ext.ext_id);
                    let col = color_for_ext(&ext.extension);

                    let (row_rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), ROW_H),
                        Sense::click(),
                    );

                    let bg = if is_hl {
                        p.bg_row_selected
                    } else if resp.hovered() {
                        p.bg_row_hover
                    } else if row_pos % 2 == 1 {
                        p.bg_row_alt
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
                    }

                    let cy = row_rect.center().y;

                    // Crisp tall WizTree-style color swatch strip on left
                    let sw_rect = Rect::from_min_size(
                        Pos2::new(row_rect.min.x + 2.0, row_rect.min.y + 3.0),
                        Vec2::new(7.0, ROW_H - 6.0),
                    );
                    ui.painter()
                        .rect_filled(sw_rect, CornerRadius::same(1), col);

                    let mut rx = row_rect.min.x + col_swatch + 4.0;
                    let ext_rect = Rect::from_min_max(
                        Pos2::new(rx, row_rect.min.y),
                        Pos2::new(rx + col_ext, row_rect.max.y),
                    );
                    ui.painter().with_clip_rect(ext_rect).text(
                        Pos2::new(rx, cy),
                        egui::Align2::LEFT_CENTER,
                        &ext.extension,
                        FontId::monospace(11.0),
                        if is_hl { p.accent } else { p.text_primary },
                    );
                    rx += col_ext + 2.0;

                    if show_desc {
                        let desc_rect = Rect::from_min_max(
                            Pos2::new(rx, row_rect.min.y),
                            Pos2::new(rx + col_desc - 2.0, row_rect.max.y),
                        );
                        ui.painter().with_clip_rect(desc_rect).text(
                            Pos2::new(rx, cy),
                            egui::Align2::LEFT_CENTER,
                            describe_ext(&ext.extension, lang),
                            FontId::proportional(10.5),
                            p.text_muted,
                        );
                        rx += col_desc + 2.0;
                    }

                    // WizTree-style tinted % bar inside the % column!
                    let pct_box = Rect::from_min_size(
                        Pos2::new(rx + 1.0, row_rect.min.y + 3.0),
                        Vec2::new(col_pct - 2.0, ROW_H - 6.0),
                    );
                    ui.painter()
                        .rect_filled(pct_box, CornerRadius::same(2), p.bar_bg);
                    if frac > 0.001 {
                        let fill_r = Rect::from_min_max(
                            pct_box.min,
                            Pos2::new(
                                pct_box.min.x + pct_box.width() * frac.clamp(0.04, 1.0),
                                pct_box.max.y,
                            ),
                        );
                        ui.painter().rect_filled(
                            fill_r,
                            CornerRadius::same(2),
                            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 145),
                        );
                    }
                    ui.painter().text(
                        Pos2::new(rx + col_pct - 3.0, cy),
                        egui::Align2::RIGHT_CENTER,
                        format!("{:.1}%", frac * 100.0),
                        FontId::monospace(10.0),
                        p.text_primary,
                    );
                    rx += col_pct + 2.0;

                    ui.painter().text(
                        Pos2::new(rx + col_size - 2.0, cy),
                        egui::Align2::RIGHT_CENTER,
                        format_bytes(if show_both_sizes {
                            ext.allocated_size
                        } else {
                            sz
                        }),
                        FontId::monospace(10.5),
                        p.text_primary,
                    );
                    rx += col_size + 2.0;

                    if show_both_sizes {
                        ui.painter().text(
                            Pos2::new(rx + col_size2 - 2.0, cy),
                            egui::Align2::RIGHT_CENTER,
                            format_bytes(ext.logical_size),
                            FontId::monospace(10.5),
                            p.text_muted,
                        );
                        rx += col_size2 + 2.0;
                    }

                    ui.painter().text(
                        Pos2::new(rx + col_files - 2.0, cy),
                        egui::Align2::RIGHT_CENTER,
                        format_count(ext.file_count),
                        FontId::monospace(10.2),
                        p.text_muted,
                    );

                    if resp.double_clicked() {
                        filter_ext = Some(ext.extension.clone());
                    } else if resp.clicked() {
                        toggle_hl = Some(ext.ext_id);
                    }
                    resp.on_hover_ui_at_pointer(|ui| {
                        ui.strong(format!(
                            "{} — {}",
                            ext.extension,
                            describe_ext(&ext.extension, lang)
                        ));
                        ui.label(format!(
                            "{}: {}  |  {}: {}  ({:.2}%)",
                            lang.t("Allocated", "Diskte"),
                            format_bytes(ext.allocated_size),
                            lang.t("Logical", "Mantıksal"),
                            format_bytes(ext.logical_size),
                            frac * 100.0
                        ));
                        ui.small(format!(
                            "{} {}  •  {}",
                            format_count(ext.file_count),
                            lang.t("files", "dosya"),
                            lang.t(
                                "Click: highlight in Treemap • Double-click: filter File View",
                                "Tıkla: Treemap'te vurgula • Çift tıkla: Dosya Görünümünde filtrele"
                            )
                        ));
                    });
                }
            });

        if let Some(eid) = toggle_hl {
            self.highlight_ext_id = if self.highlight_ext_id == Some(eid) {
                None
            } else {
                Some(eid)
            };
        }
        if let Some(ext) = filter_ext {
            self.search_query.extension_filter = if ext == "(no ext)" {
                String::new()
            } else {
                ext
            };
            self.search_query.files_only = true;
            self.search_query.dirs_only = false;
            self.active_tab = ActiveTab::FileView;
            self.schedule_search(true);
        }
    }

    fn draw_tree_tab(&mut self, ui: &mut Ui) {
        if self.tree_rows_dirty {
            self.rebuild_visible_tree_rows();
        }
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        ui.horizontal(|ui| {
            if ui.small_button(lang.t("Expand Top", "Üstü Aç")).clicked() {
                self.expanded_dirs.insert(tree.root_index);
                for &ch in tree.children_of(tree.root_index).iter().take(40) {
                    if tree.nodes[ch as usize].flags.is_dir() {
                        self.expanded_dirs.insert(ch);
                    }
                }
                self.tree_rows_dirty = true;
            }
            if ui.small_button(lang.t("Collapse All", "Kapat")).clicked() {
                self.expanded_dirs.clear();
                self.expanded_file_groups.clear();
                self.expanded_dirs.insert(tree.root_index);
                self.tree_rows_dirty = true;
            }
            ui.separator();
            let pct_lbl = if self.settings.pct_of_drive {
                lang.t("% of Total", "% Toplam")
            } else {
                lang.t("% of Parent", "% Üst Klasör")
            };
            if ui
                .small_button(pct_lbl)
                .on_hover_text(lang.t(
                    "Toggle percentage bar denominator between Parent folder and Total scan",
                    "Yüzde çubuğunu Üst Klasör veya Toplam Tarama oranına göre değiştir",
                ))
                .clicked()
            {
                self.settings.pct_of_drive = !self.settings.pct_of_drive;
                self.settings.save();
            }
            if ui
                .selectable_label(
                    self.settings.group_loose_files,
                    RichText::new(lang.t("[N Files]", "[N Dosya]")).small(),
                )
                .on_hover_text(lang.t(
                    "Group loose files inside folders with subfolders into a single expandable [N Files] row",
                    "Alt klasörü olan dizinlerdeki serbest dosyaları tek bir açılabilir [N Dosya] satırında grupla",
                ))
                .clicked()
            {
                self.settings.group_loose_files = !self.settings.group_loose_files;
                self.settings.save();
                self.tree_rows_dirty = true;
            }

            if let Some(sel) = self.selected_node {
                ui.separator();
                ui.add(
                    egui::Label::new(
                        RichText::new(tree.full_path_string(sel))
                            .small()
                            .color(p.text_muted),
                    )
                    .truncate(),
                );
            }
        });
        ui.add_space(3.0);

        let avail_w = ui.available_width();
        let show_logic = avail_w >= 460.0;
        let show_counts = avail_w >= 620.0;
        let show_items = avail_w >= 720.0;
        let show_mod = avail_w >= 820.0;
        let show_flags = avail_w >= 900.0;

        let col_pct = 80.0;
        let col_alloc = 82.0;
        let col_logic = if show_logic { 82.0 } else { 0.0 };
        let col_items = if show_items { 64.0 } else { 0.0 };
        let col_files = if show_counts { 60.0 } else { 0.0 };
        let col_folders = if show_counts { 56.0 } else { 0.0 };
        let col_mod = if show_mod { 114.0 } else { 0.0 };
        let col_flags = if show_flags { 84.0 } else { 0.0 };

        let fixed_w = col_pct
            + col_alloc
            + col_logic
            + col_items
            + col_files
            + col_folders
            + col_mod
            + col_flags
            + 26.0
            + if show_logic { 4.0 } else { 0.0 }
            + if show_items { 4.0 } else { 0.0 }
            + if show_counts { 10.0 } else { 0.0 }
            + if show_mod { 6.0 } else { 0.0 }
            + if show_flags { 4.0 } else { 0.0 };
        // User-resizable Folder/File column width (drag divider on right edge of header cell, double-click resets)
        let max_name_w = (avail_w - fixed_w).max(160.0);
        let col_name = self.settings.tree_name_col_width.clamp(160.0, max_name_w);

        let mut clicked_sort: Option<TreeSortCol> = None;
        let mut toggle_pct_mode = false;

        // Pixel-aligned sticky table header strip matching exact row X positions!
        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 21.0), Sense::hover());
        ui.painter()
            .rect_filled(hdr_rect, CornerRadius::same(2), p.header_bg);
        ui.painter().line_segment(
            [
                Pos2::new(hdr_rect.min.x, hdr_rect.max.y),
                Pos2::new(hdr_rect.max.x, hdr_rect.max.y),
            ],
            Stroke::new(1.0, p.border_subtle),
        );

        let cur = self.tree_sort_col;
        let asc = self.tree_sort_asc;
        let mut hx = hdr_rect.min.x;

        if draw_table_header_cell(
            ui,
            Rect::from_min_size(
                Pos2::new(hx, hdr_rect.min.y),
                Vec2::new((col_name - 4.0).max(80.0), 21.0),
            ),
            "hdr_name",
            lang.t("Folder / File", "Klasör / Dosya"),
            (cur == TreeSortCol::Name).then_some(asc),
            HeaderAlign::Left,
            &p,
        ) {
            clicked_sort = Some(TreeSortCol::Name);
        }

        // Draggable column-width resize divider right beside Folder / File header
        let sep_x = hdr_rect.min.x + col_name + 2.0;
        let resize_rect = Rect::from_min_max(
            Pos2::new(sep_x - 4.0, hdr_rect.min.y),
            Pos2::new(sep_x + 4.0, hdr_rect.max.y),
        );
        let resize_resp = ui
            .interact(
                resize_rect,
                ui.scope_id().with("tree_col_name_resize"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text(lang.t(
                "Drag to resize Folder column • Double-click to reset",
                "Klasör sütununu genişletmek için sürükleyin • Sıfırlamak için çift tıklayın",
            ));
        let sep_col = if resize_resp.dragged() || resize_resp.hovered() {
            p.accent
        } else {
            p.border_subtle
        };
        let sep_w = if resize_resp.dragged() || resize_resp.hovered() {
            2.0
        } else {
            1.0
        };
        ui.painter().line_segment(
            [
                Pos2::new(sep_x, hdr_rect.min.y + 3.0),
                Pos2::new(sep_x, hdr_rect.max.y - 3.0),
            ],
            Stroke::new(sep_w, sep_col),
        );
        if resize_resp.double_clicked() {
            self.settings.tree_name_col_width = 300.0;
            self.settings.save();
        } else if resize_resp.dragged() {
            self.settings.tree_name_col_width =
                (col_name + resize_resp.drag_delta().x).clamp(160.0, max_name_w.max(200.0));
        }
        if resize_resp.drag_stopped() {
            self.settings.save();
        }

        hx += col_name + 6.0;

        let pct_hdr = if self.settings.pct_of_drive {
            lang.t("% Total", "% Toplam")
        } else {
            lang.t("% Parent", "Ana Yüzde")
        };
        if draw_table_header_cell(
            ui,
            Rect::from_min_size(
                Pos2::new(hx, hdr_rect.min.y),
                Vec2::new(col_pct - 6.0, 21.0),
            ),
            "hdr_pct",
            pct_hdr,
            None,
            HeaderAlign::Center,
            &p,
        ) {
            toggle_pct_mode = true;
        }
        hx += col_pct + 4.0;

        if draw_table_header_cell(
            ui,
            Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_alloc, 21.0)),
            "hdr_alloc",
            lang.t("Allocated", "Ayrılan"),
            (cur == TreeSortCol::Allocated).then_some(asc),
            HeaderAlign::Right,
            &p,
        ) {
            clicked_sort = Some(TreeSortCol::Allocated);
        }
        hx += col_alloc + 4.0;

        if show_logic {
            if draw_table_header_cell(
                ui,
                Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_logic, 21.0)),
                "hdr_logic",
                lang.t("Size", "Boyut"),
                (cur == TreeSortCol::Logical).then_some(asc),
                HeaderAlign::Right,
                &p,
            ) {
                clicked_sort = Some(TreeSortCol::Logical);
            }
            hx += col_logic + 4.0;
        }

        if show_items {
            if draw_table_header_cell(
                ui,
                Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_items, 21.0)),
                "hdr_items",
                lang.t("Items", "Öğeler"),
                (cur == TreeSortCol::Items).then_some(asc),
                HeaderAlign::Right,
                &p,
            ) {
                clicked_sort = Some(TreeSortCol::Items);
            }
            hx += col_items + 4.0;
        }

        if show_counts {
            if draw_table_header_cell(
                ui,
                Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_files, 21.0)),
                "hdr_files",
                lang.t("Files", "Dosya"),
                (cur == TreeSortCol::Files).then_some(asc),
                HeaderAlign::Right,
                &p,
            ) {
                clicked_sort = Some(TreeSortCol::Files);
            }
            hx += col_files + 4.0;

            if draw_table_header_cell(
                ui,
                Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_folders, 21.0)),
                "hdr_dirs",
                lang.t("Dirs", "Klasör"),
                (cur == TreeSortCol::Folders).then_some(asc),
                HeaderAlign::Right,
                &p,
            ) {
                clicked_sort = Some(TreeSortCol::Folders);
            }
            hx += col_folders + 6.0;
        }

        if show_mod {
            if draw_table_header_cell(
                ui,
                Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_mod, 21.0)),
                "hdr_mod",
                lang.t("Modified", "Tarih"),
                (cur == TreeSortCol::Modified).then_some(asc),
                HeaderAlign::Left,
                &p,
            ) {
                clicked_sort = Some(TreeSortCol::Modified);
            }
            hx += col_mod + 4.0;
        }

        if show_flags && hx < hdr_rect.max.x - 16.0 {
            ui.painter().text(
                Pos2::new(hx + 2.0, hdr_rect.center().y),
                egui::Align2::LEFT_CENTER,
                lang.t("Attributes", "Öznitelik"),
                FontId::proportional(11.0),
                p.text_muted,
            );
        }

        if let Some(col) = clicked_sort {
            self.toggle_tree_sort(col);
            self.rebuild_visible_tree_rows();
        }
        if toggle_pct_mode {
            self.settings.pct_of_drive = !self.settings.pct_of_drive;
            self.settings.save();
        }

        const ROW_H: f32 = 20.0;
        let total_rows = self.visible_tree_rows.len();
        let viewport_h = ui.available_height().max(100.0);
        self.last_tree_viewport_h = viewport_h;

        let mut forced_scroll_y: Option<f32> = None;
        if let Some(scroll_mode) = self.pending_scroll.take()
            && let Some(sel) = self.selected_node
            && let Some(row_idx) = self
                .visible_tree_rows
                .iter()
                .position(|r| r.node_idx() == Some(sel))
        {
            match scroll_mode {
                ScrollMode::Center => {
                    forced_scroll_y = Some((row_idx as f32 * ROW_H - viewport_h * 0.35).max(0.0));
                }
                ScrollMode::EnsureVisible => {
                    let vis = &self.last_tree_visible_range;
                    if vis.is_empty() || row_idx < vis.start {
                        forced_scroll_y = Some((row_idx as f32 * ROW_H).max(0.0));
                    } else if row_idx + 1 >= vis.end {
                        forced_scroll_y =
                            Some(((row_idx + 2) as f32 * ROW_H - viewport_h).max(0.0));
                    }
                }
            }
        }

        let mut toggle_dir: Option<u32> = None;
        let mut toggle_file_group: Option<u32> = None;
        let mut new_select: Option<u32> = None;
        let mut drill_dir: Option<u32> = None;
        let mut ctx_action: Option<(u32, NodeContextAction)> = None;
        let root_total_sz = tree
            .node_size(tree.root_index, self.settings.size_mode)
            .max(1);

        let mut scroll_area = ScrollArea::vertical()
            .id_salt("virtual_tree_scroll")
            .auto_shrink([false, false]);
        if let Some(y) = forced_scroll_y {
            scroll_area = scroll_area.vertical_scroll_offset(y);
        }

        let mut observed_range = 0..0;
        scroll_area.show_rows(ui, ROW_H, total_rows, |ui, row_range| {
            observed_range = row_range.clone();
            for row_i in row_range {
                match self.visible_tree_rows[row_i] {
                    VisibleTreeRow::FileGroup {
                        parent_dir,
                        depth,
                        file_count,
                        allocated,
                        logical,
                        latest_mtime,
                    } => {
                        let is_expanded = self.expanded_file_groups.contains(&parent_dir);
                        let my_size = match self.settings.size_mode {
                            SizeMode::Allocated => allocated,
                            SizeMode::Logical => logical,
                        };
                        let denom = if self.settings.pct_of_drive {
                            root_total_sz
                        } else {
                            tree.node_size(parent_dir, self.settings.size_mode).max(1)
                        };
                        let frac = (my_size as f64 / denom as f64).clamp(0.0, 1.0) as f32;

                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), ROW_H),
                            Sense::click(),
                        );
                        let bg = if row_resp.hovered() {
                            p.bg_row_hover
                        } else if row_i % 2 == 1 {
                            p.bg_row_alt
                        } else {
                            Color32::TRANSPARENT
                        };
                        if bg != Color32::TRANSPARENT {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
                        }

                        let base_x = row_rect.min.x + 4.0;
                        let cy = row_rect.center().y;
                        let max_indent = col_name * 0.45;
                        let indent = (depth as f32 * 16.0).min(max_indent);

                        for d in 1..=depth {
                            let gx = base_x + ((d - 1) as f32 * 16.0) + 7.5;
                            if gx < row_rect.min.x + max_indent + 10.0 {
                                ui.painter().line_segment(
                                    [Pos2::new(gx, row_rect.min.y), Pos2::new(gx, row_rect.max.y)],
                                    Stroke::new(1.0, p.tree_line),
                                );
                            }
                        }
                        if depth > 0 {
                            let parent_gx = base_x + ((depth - 1) as f32 * 16.0) + 7.5;
                            let target_x = base_x + indent + 2.0;
                            if target_x > parent_gx {
                                ui.painter().line_segment(
                                    [Pos2::new(parent_gx, cy), Pos2::new(target_x, cy)],
                                    Stroke::new(1.0, p.tree_line),
                                );
                            }
                        }

                        let chevron_x = base_x + indent;
                        let chev_rect = Rect::from_min_size(
                            Pos2::new(chevron_x, row_rect.min.y),
                            Vec2::new(15.0, ROW_H),
                        );
                        let chev_resp = ui.interact(
                            chev_rect,
                            ui.scope_id().with(("fgrp_chev", parent_dir)),
                            Sense::click(),
                        );
                        if chev_resp.clicked() {
                            toggle_file_group = Some(parent_dir);
                        }
                        draw_tree_box(
                            ui.painter(),
                            chev_rect.center(),
                            is_expanded,
                            p.tree_line,
                            if chev_resp.hovered() {
                                p.text_primary
                            } else {
                                p.accent
                            },
                        );

                        // Stacked double-file vector icon
                        let icon_cx = chevron_x + 23.0;
                        draw_file_icon(
                            ui.painter(),
                            Pos2::new(icon_cx - 1.5, cy - 1.2),
                            p.text_muted,
                            self.settings.dark_mode,
                        );
                        draw_file_icon(
                            ui.painter(),
                            Pos2::new(icon_cx + 1.5, cy + 1.2),
                            p.accent,
                            self.settings.dark_mode,
                        );

                        let name_rect = Rect::from_min_max(
                            Pos2::new(icon_cx + 10.5, row_rect.min.y),
                            Pos2::new(row_rect.min.x + col_name, row_rect.max.y),
                        );
                        let grp_label = format!(
                            "[{} {} — {}]",
                            format_count(file_count as u64),
                            lang.t("Files", "Dosya"),
                            tree.node_name(parent_dir)
                        );
                        ui.painter().with_clip_rect(name_rect).text(
                            Pos2::new(name_rect.min.x, cy),
                            egui::Align2::LEFT_CENTER,
                            grp_label,
                            FontId::proportional(11.8),
                            p.accent,
                        );

                        let mut x = row_rect.min.x + col_name + 6.0;
                        let bar_rect = Rect::from_min_size(
                            Pos2::new(x, row_rect.min.y + 3.0),
                            Vec2::new(col_pct - 6.0, ROW_H - 6.0),
                        );
                        draw_pct_bar(
                            ui.painter(),
                            bar_rect,
                            frac,
                            p.purple,
                            &p,
                            self.settings.dark_mode,
                        );
                        x += col_pct + 4.0;

                        ui.painter().text(
                            Pos2::new(x + col_alloc - 6.0, cy),
                            egui::Align2::RIGHT_CENTER,
                            format_bytes(allocated),
                            FontId::monospace(11.0),
                            p.text_primary,
                        );
                        x += col_alloc + 4.0;

                        if show_logic {
                            ui.painter().text(
                                Pos2::new(x + col_logic - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_bytes(logical),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_logic + 4.0;
                        }

                        if show_items {
                            ui.painter().text(
                                Pos2::new(x + col_items - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_count(file_count as u64),
                                FontId::monospace(10.5),
                                p.text_muted,
                            );
                            x += col_items + 4.0;
                        }

                        if show_counts {
                            ui.painter().text(
                                Pos2::new(x + col_files - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_count(file_count as u64),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_files + 4.0;

                            ui.painter().text(
                                Pos2::new(x + col_folders - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                "0",
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_folders + 6.0;
                        }

                        if show_mod && latest_mtime > 0 {
                            ui.painter().text(
                                Pos2::new(x + 2.0, cy),
                                egui::Align2::LEFT_CENTER,
                                format_timestamp(latest_mtime),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                        }

                        if row_resp.clicked() || row_resp.double_clicked() {
                            toggle_file_group = Some(parent_dir);
                        }
                        continue;
                    }
                    VisibleTreeRow::Node { idx, depth } => {
                        let node = &tree.nodes[idx as usize];
                        let is_dir = node.flags.is_dir();
                        let is_expanded = is_dir && self.expanded_dirs.contains(&idx);
                        let is_selected = self.selected_node == Some(idx);

                        let denom = if self.settings.pct_of_drive {
                            root_total_sz
                        } else if node.parent != NO_NODE {
                            tree.node_size(node.parent, self.settings.size_mode).max(1)
                        } else {
                            tree.node_size(idx, self.settings.size_mode).max(1)
                        };
                        let my_size = tree.node_size(idx, self.settings.size_mode);
                        let frac = (my_size as f64 / denom as f64).clamp(0.0, 1.0) as f32;

                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), ROW_H),
                            Sense::click(),
                        );

                        let bg = if is_selected {
                            p.bg_row_selected
                        } else if row_resp.hovered() {
                            p.bg_row_hover
                        } else if row_i % 2 == 1 {
                            p.bg_row_alt
                        } else {
                            Color32::TRANSPARENT
                        };
                        if bg != Color32::TRANSPARENT {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
                        }

                        let base_x = row_rect.min.x + 4.0;
                        let cy = row_rect.center().y;
                        let max_indent = col_name * 0.45;
                        let indent = (depth as f32 * 16.0).min(max_indent);

                        // Classic vertical + horizontal L-branch tree guide lines
                        for d in 1..=depth {
                            let gx = base_x + ((d - 1) as f32 * 16.0) + 7.5;
                            if gx < row_rect.min.x + max_indent + 10.0 {
                                ui.painter().line_segment(
                                    [Pos2::new(gx, row_rect.min.y), Pos2::new(gx, row_rect.max.y)],
                                    Stroke::new(1.0, p.tree_line),
                                );
                            }
                        }
                        if depth > 0 {
                            let parent_gx = base_x + ((depth - 1) as f32 * 16.0) + 7.5;
                            let target_x = base_x + indent + 2.0;
                            if target_x > parent_gx {
                                ui.painter().line_segment(
                                    [Pos2::new(parent_gx, cy), Pos2::new(target_x, cy)],
                                    Stroke::new(1.0, p.tree_line),
                                );
                            }
                        }

                        let chevron_x = base_x + indent;
                        if is_dir && node.children_len > 0 {
                            let chev_rect = Rect::from_min_size(
                                Pos2::new(chevron_x, row_rect.min.y),
                                Vec2::new(15.0, ROW_H),
                            );
                            let chev_resp = ui.interact(
                                chev_rect,
                                ui.scope_id().with(("chev", idx)),
                                Sense::click(),
                            );
                            if chev_resp.clicked() {
                                toggle_dir = Some(idx);
                            }
                            let fg = if chev_resp.hovered() {
                                p.text_primary
                            } else {
                                p.text_muted
                            };
                            draw_tree_box(
                                ui.painter(),
                                chev_rect.center(),
                                is_expanded,
                                p.tree_line,
                                fg,
                            );
                        }

                        // Crisp vector Folder / File icon (dimmed slightly for Hidden/System like Explorer & WizTree)
                        let is_hidden_or_sys = node.flags.contains(NodeFlags::IS_HIDDEN)
                            || node.flags.contains(NodeFlags::IS_SYSTEM);
                        let icon_cx = chevron_x + 23.0;
                        let icon_col = if is_dir {
                            if is_hidden_or_sys {
                                Color32::from_rgba_unmultiplied(
                                    p.folder_gold.r(),
                                    p.folder_gold.g(),
                                    p.folder_gold.b(),
                                    135,
                                )
                            } else {
                                p.folder_gold
                            }
                        } else {
                            color_for_ext(tree.node_ext(idx))
                        };
                        if is_dir {
                            draw_folder_icon(
                                ui.painter(),
                                Pos2::new(icon_cx, cy),
                                is_expanded,
                                icon_col,
                            );
                        } else {
                            draw_file_icon(
                                ui.painter(),
                                Pos2::new(icon_cx, cy),
                                icon_col,
                                self.settings.dark_mode,
                            );
                        }

                        let name_rect = Rect::from_min_max(
                            Pos2::new(icon_cx + 10.5, row_rect.min.y),
                            Pos2::new(row_rect.min.x + col_name, row_rect.max.y),
                        );
                        let name_painter = ui.painter().with_clip_rect(name_rect);
                        let name_color = if node.flags.is_cloud_only() {
                            p.accent
                        } else if node.flags.contains(NodeFlags::IS_COMPRESSED) {
                            p.green
                        } else if node.flags.is_hardlink_deduped() {
                            p.purple
                        } else if is_hidden_or_sys {
                            p.text_muted
                        } else {
                            p.text_primary
                        };
                        name_painter.text(
                            Pos2::new(name_rect.min.x, cy),
                            egui::Align2::LEFT_CENTER,
                            tree.node_name(idx),
                            FontId::proportional(12.0),
                            name_color,
                        );

                        let mut x = row_rect.min.x + col_name + 6.0;

                        let bar_rect = Rect::from_min_size(
                            Pos2::new(x, row_rect.min.y + 3.0),
                            Vec2::new(col_pct - 6.0, ROW_H - 6.0),
                        );
                        draw_pct_bar(
                            ui.painter(),
                            bar_rect,
                            frac,
                            if is_dir { p.accent } else { icon_col },
                            &p,
                            self.settings.dark_mode,
                        );
                        x += col_pct + 4.0;

                        ui.painter().text(
                            Pos2::new(x + col_alloc - 6.0, cy),
                            egui::Align2::RIGHT_CENTER,
                            format_bytes(node.allocated_size),
                            FontId::monospace(11.0),
                            p.text_primary,
                        );
                        x += col_alloc + 4.0;

                        if show_logic {
                            ui.painter().text(
                                Pos2::new(x + col_logic - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_bytes(node.logical_size),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_logic + 4.0;
                        }

                        if show_items {
                            let items_total = node.file_count.saturating_add(node.dir_count);
                            ui.painter().text(
                                Pos2::new(x + col_items - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_count(items_total as u64),
                                FontId::monospace(10.5),
                                p.text_muted,
                            );
                            x += col_items + 4.0;
                        }

                        if show_counts {
                            ui.painter().text(
                                Pos2::new(x + col_files - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_count(node.file_count as u64),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_files + 4.0;

                            ui.painter().text(
                                Pos2::new(x + col_folders - 6.0, cy),
                                egui::Align2::RIGHT_CENTER,
                                format_count(node.dir_count as u64),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_folders + 6.0;
                        }

                        if show_mod {
                            ui.painter().text(
                                Pos2::new(x + 2.0, cy),
                                egui::Align2::LEFT_CENTER,
                                format_timestamp(node.modified_unix),
                                FontId::monospace(11.0),
                                p.text_muted,
                            );
                            x += col_mod + 4.0;
                        }

                        if show_flags {
                            let badge_str =
                                format_node_badges(node.flags, node.hardlink_count, node.ads_count);
                            if !badge_str.is_empty() && x < row_rect.max.x - 4.0 {
                                let badge_rect = Rect::from_min_max(
                                    Pos2::new(x, row_rect.min.y),
                                    Pos2::new(row_rect.max.x - 4.0, row_rect.max.y),
                                );
                                ui.painter().with_clip_rect(badge_rect).text(
                                    Pos2::new(x + 2.0, cy),
                                    egui::Align2::LEFT_CENTER,
                                    badge_str,
                                    FontId::monospace(10.0),
                                    p.amber,
                                );
                            }
                        }

                        if row_resp.double_clicked() {
                            if is_dir {
                                toggle_dir = Some(idx);
                                drill_dir = Some(idx);
                            } else {
                                ctx_action = Some((idx, NodeContextAction::Open));
                            }
                        } else if row_resp.clicked() {
                            new_select = Some(idx);
                        }

                        row_resp.context_menu(|ui| {
                            let act = draw_node_context_menu(ui, &tree, idx, false, lang);
                            if !matches!(act, NodeContextAction::None) {
                                ctx_action = Some((idx, act));
                            }
                        });
                    }
                }
            }
        });
        self.last_tree_visible_range = observed_range;

        if let Some(d) = toggle_dir {
            if !self.expanded_dirs.remove(&d) {
                self.expanded_dirs.insert(d);
            }
            self.tree_rows_dirty = true;
        }
        if let Some(fg_dir) = toggle_file_group {
            if !self.expanded_file_groups.remove(&fg_dir) {
                self.expanded_file_groups.insert(fg_dir);
            }
            self.tree_rows_dirty = true;
        }
        if let Some(sel) = new_select {
            self.selected_node = Some(sel);
        }
        if let Some(d) = drill_dir {
            self.drill_treemap_into(d);
        }
        if let Some((idx, act)) = ctx_action {
            self.handle_node_context_action(&ctx, idx, act);
        }
    }

    /// WizTree-style instant flat File View — pre-populated immediately after scan with the largest
    /// files on the entire drive + instant Everything-style wildcard/extension/size/flag filters.
    fn draw_file_view_tab(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("Filter:", "Filtre:"));
            let query_resp = ui.add(
                egui::TextEdit::singleline(&mut self.search_query.text)
                    .hint_text(lang.t("name, *.mp4, *cache*...", "ad, *.mp4, *cache*..."))
                    .desired_width(210.0),
            );
            if self.focus_search_input {
                query_resp.request_focus();
                self.focus_search_input = false;
            }
            if query_resp.changed() {
                self.schedule_search(false);
            }
            if ui
                .checkbox(
                    &mut self.search_query.match_full_path,
                    lang.t("Full Path", "Tam Yol"),
                )
                .changed()
            {
                self.schedule_search(true);
            }
            ui.label(lang.t("Ext:", "Uzantı:"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.search_query.extension_filter)
                        .hint_text("mp4")
                        .desired_width(58.0),
                )
                .changed()
            {
                self.schedule_search(false);
            }
            ui.label(lang.t("Min:", "Min:"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.search_query.min_size_text)
                        .hint_text("50MB")
                        .desired_width(64.0),
                )
                .changed()
            {
                self.schedule_search(false);
            }

            if ui
                .checkbox(&mut self.search_query.files_only, lang.t("Files", "Dosya"))
                .changed()
            {
                if self.search_query.files_only {
                    self.search_query.dirs_only = false;
                }
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.dirs_only, lang.t("Dirs", "Klasör"))
                .changed()
            {
                if self.search_query.dirs_only {
                    self.search_query.files_only = false;
                }
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.only_compressed, "CMP")
                .changed()
            {
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.only_sparse, "SPR")
                .changed()
            {
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.only_hardlinks, "Hardlink")
                .changed()
            {
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.only_ads, "ADS")
                .changed()
            {
                self.schedule_search(true);
            }
            if ui
                .checkbox(&mut self.search_query.only_cloud, lang.t("Cloud", "Bulut"))
                .changed()
            {
                self.schedule_search(true);
            }

            if ui.small_button(lang.t("Reset", "Sıfırla")).clicked() {
                self.search_query = SearchQuery {
                    files_only: true,
                    max_results: 30_000,
                    ..Default::default()
                };
                self.search_sort = SearchSort::AllocatedDesc;
                self.schedule_search(true);
            }

            if self.active_search.is_some() || self.search_debounce_until.is_some() {
                ui.spinner();
            }

            ui.label(
                RichText::new(format!(
                    "{} {}{}",
                    format_count(self.search_total_matched as u64),
                    lang.t("items", "öğe"),
                    if self.search_total_matched > self.search_results.len() {
                        format!(
                            " ({} {})",
                            lang.t("top", "ilk"),
                            format_count(self.search_results.len() as u64)
                        )
                    } else {
                        String::new()
                    }
                ))
                .small()
                .color(p.text_muted),
            );
        });
        ui.add_space(3.0);

        let avail_w = ui.available_width();
        let col_pct = 74.0;
        let col_alloc = 92.0;
        let col_logic = 92.0;
        let col_mod = 120.0;
        let col_path = (avail_w - col_pct - col_alloc - col_logic - col_mod - 24.0).max(180.0);

        // Aligned clickable sticky table header
        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 22.0), Sense::hover());
        ui.painter()
            .rect_filled(hdr_rect, CornerRadius::same(2), p.header_bg);
        ui.painter().line_segment(
            [
                Pos2::new(hdr_rect.min.x, hdr_rect.max.y),
                Pos2::new(hdr_rect.max.x, hdr_rect.max.y),
            ],
            Stroke::new(1.0, p.border_subtle),
        );

        let mut new_sort: Option<SearchSort> = None;
        let mut hx = hdr_rect.min.x;
        if draw_table_header_cell(
            ui,
            Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_path, 22.0)),
            "fv_hdr_path",
            lang.t("Full Path", "Tam Yol"),
            (self.search_sort == SearchSort::NameAsc).then_some(true),
            HeaderAlign::Left,
            &p,
        ) {
            new_sort = Some(SearchSort::NameAsc);
        }
        hx += col_path + 4.0;

        ui.painter().text(
            Pos2::new(hx + col_pct * 0.5, hdr_rect.center().y),
            egui::Align2::CENTER_CENTER,
            lang.t("% Drive", "% Disk"),
            FontId::proportional(11.0),
            p.text_muted,
        );
        hx += col_pct + 4.0;

        if draw_table_header_cell(
            ui,
            Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_alloc, 22.0)),
            "fv_hdr_alloc",
            lang.t("Allocated", "Diskte"),
            (self.search_sort == SearchSort::AllocatedDesc).then_some(false),
            HeaderAlign::Right,
            &p,
        ) {
            new_sort = Some(SearchSort::AllocatedDesc);
        }
        hx += col_alloc + 4.0;

        if draw_table_header_cell(
            ui,
            Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_logic, 22.0)),
            "fv_hdr_logic",
            lang.t("Logical", "Mantıksal"),
            (self.search_sort == SearchSort::LogicalDesc).then_some(false),
            HeaderAlign::Right,
            &p,
        ) {
            new_sort = Some(SearchSort::LogicalDesc);
        }
        hx += col_logic + 6.0;

        if draw_table_header_cell(
            ui,
            Rect::from_min_size(Pos2::new(hx, hdr_rect.min.y), Vec2::new(col_mod, 22.0)),
            "fv_hdr_mod",
            lang.t("Modified", "Tarih"),
            (self.search_sort == SearchSort::ModifiedDesc).then_some(false),
            HeaderAlign::Left,
            &p,
        ) {
            new_sort = Some(SearchSort::ModifiedDesc);
        }

        if let Some(s) = new_sort
            && s != self.search_sort
        {
            self.search_sort = s;
            self.schedule_search(true);
        }

        let mut ctx_action: Option<(u32, NodeContextAction)> = None;
        let mut jump_node: Option<u32> = None;
        let mut jump_to_tree: Option<u32> = None;
        let root_total_sz = tree
            .node_size(tree.root_index, self.settings.size_mode)
            .max(1) as f64;
        const ROW_H: f32 = 23.0;

        ScrollArea::vertical()
            .id_salt("search_results_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, self.search_results.len(), |ui, range| {
                for r in range {
                    let idx = self.search_results[r];
                    if self.is_node_deleted(&tree, idx) {
                        continue;
                    }
                    let node = &tree.nodes[idx as usize];
                    let is_dir = node.flags.is_dir();
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), ROW_H),
                        Sense::click(),
                    );
                    let bg = if self.selected_node == Some(idx) {
                        p.bg_row_selected
                    } else if resp.hovered() {
                        p.bg_row_hover
                    } else if r % 2 == 1 {
                        p.bg_row_alt
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
                    }

                    let cy = rect.center().y;
                    let col = if is_dir {
                        p.folder_gold
                    } else {
                        color_for_ext(tree.node_ext(idx))
                    };
                    if is_dir {
                        draw_folder_icon(
                            ui.painter(),
                            Pos2::new(rect.min.x + 12.0, cy),
                            false,
                            col,
                        );
                    } else {
                        draw_file_icon(
                            ui.painter(),
                            Pos2::new(rect.min.x + 12.0, cy),
                            col,
                            self.settings.dark_mode,
                        );
                    }

                    let path_rect = Rect::from_min_max(
                        Pos2::new(rect.min.x + 24.0, rect.min.y),
                        Pos2::new(rect.min.x + col_path, rect.max.y),
                    );
                    ui.painter().with_clip_rect(path_rect).text(
                        Pos2::new(path_rect.min.x, cy),
                        egui::Align2::LEFT_CENTER,
                        tree.full_path_string(idx),
                        FontId::proportional(12.0),
                        p.text_primary,
                    );

                    let mut x = rect.min.x + col_path + 4.0;
                    let frac = (tree.node_size(idx, self.settings.size_mode) as f64 / root_total_sz)
                        .clamp(0.0, 1.0) as f32;
                    let bar_rect = Rect::from_min_size(
                        Pos2::new(x, rect.min.y + 4.5),
                        Vec2::new(col_pct - 4.0, ROW_H - 9.0),
                    );
                    draw_pct_bar(
                        ui.painter(),
                        bar_rect,
                        frac,
                        col,
                        &p,
                        self.settings.dark_mode,
                    );
                    x += col_pct + 4.0;

                    ui.painter().text(
                        Pos2::new(x + col_alloc - 6.0, cy),
                        egui::Align2::RIGHT_CENTER,
                        format_bytes(node.allocated_size),
                        FontId::monospace(11.5),
                        p.text_primary,
                    );
                    x += col_alloc + 4.0;
                    ui.painter().text(
                        Pos2::new(x + col_logic - 6.0, cy),
                        egui::Align2::RIGHT_CENTER,
                        format_bytes(node.logical_size),
                        FontId::monospace(11.0),
                        p.text_muted,
                    );
                    x += col_logic + 6.0;
                    ui.painter().text(
                        Pos2::new(x + 2.0, cy),
                        egui::Align2::LEFT_CENTER,
                        format_timestamp(node.modified_unix),
                        FontId::monospace(10.5),
                        p.text_muted,
                    );

                    if resp.double_clicked() {
                        jump_to_tree = Some(idx);
                    } else if resp.clicked() {
                        jump_node = Some(idx);
                    }
                    resp.context_menu(|ui| {
                        let act = draw_node_context_menu(ui, &tree, idx, true, lang);
                        if !matches!(act, NodeContextAction::None) {
                            ctx_action = Some((idx, act));
                        }
                    });
                }
            });

        if let Some(idx) = jump_node {
            self.selected_node = Some(idx);
        }
        if let Some(idx) = jump_to_tree {
            self.select_and_reveal_in_tree(idx, true);
        }
        if let Some((idx, act)) = ctx_action {
            self.handle_node_context_action(&ctx, idx, act);
        }
    }

    fn draw_insights_tab(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();
        let ins = &tree.insights;

        // Reclaimable Space Summary Dashboard Card (beyond WizTree!)
        let dev_bytes = ins.dev_bloat_total_bytes;
        let cache_bytes = ins.cache_total_bytes;
        let dup_bytes = self
            .dup_report
            .as_ref()
            .map(|r| r.total_wasted_bytes)
            .unwrap_or(0);
        let reclaimable_total = dev_bytes
            .saturating_add(cache_bytes)
            .saturating_add(dup_bytes);
        let total_disk = tree.stats.total_allocated_bytes.max(1);
        let reclaim_pct = (reclaimable_total as f64 / total_disk as f64 * 100.0).clamp(0.0, 100.0);
        let mut launch_dup_scan = false;

        Frame::new()
            .fill(p.bg_card)
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(34, 197, 94, 120),
            ))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(12.0, 6.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(lang.t(
                                "Estimated Reclaimable Space",
                                "Tahmini Geri Kazanılabilir Alan",
                            ))
                            .small()
                            .color(p.text_muted),
                        );
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format_bytes(reclaimable_total))
                                    .size(18.0)
                                    .strong()
                                    .color(p.green),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "({:.1}% {})",
                                    reclaim_pct,
                                    lang.t("of scanned space", "taranan alanın")
                                ))
                                .small()
                                .color(p.text_muted),
                            );
                        });
                    });

                    ui.separator();

                    if ui
                        .button(
                            RichText::new(format!(
                                "{}: {}",
                                lang.t("Dev Artifacts", "Geliştirici"),
                                format_bytes(dev_bytes)
                            ))
                            .small()
                            .color(p.amber),
                        )
                        .clicked()
                    {
                        self.insights_subtab = InsightsSubTab::DevBloat;
                    }
                    if ui
                        .button(
                            RichText::new(format!(
                                "{}: {}",
                                lang.t("Caches & Logs", "Önbellek"),
                                format_bytes(cache_bytes)
                            ))
                            .small()
                            .color(p.accent),
                        )
                        .clicked()
                    {
                        self.insights_subtab = InsightsSubTab::Caches;
                    }
                    if self.dup_report.is_some() {
                        if ui
                            .button(
                                RichText::new(format!(
                                    "{}: {}",
                                    lang.t("Duplicates", "Kopyalar"),
                                    format_bytes(dup_bytes)
                                ))
                                .small()
                                .color(p.purple),
                            )
                            .clicked()
                        {
                            self.active_tab = ActiveTab::Duplicates;
                        }
                    } else if ui
                        .button(
                            RichText::new(lang.t(
                                "+ Scan BLAKE3 Duplicates →",
                                "+ BLAKE3 Kopya Tara →",
                            ))
                            .small()
                            .strong()
                            .color(p.purple),
                        )
                        .on_hover_text(lang.t(
                            "Run 3-stage BLAKE3 duplicate scan to include wasted duplicate space",
                            "Gereksiz kopya boyutunu hesaplamak için 3 aşamalı BLAKE3 taramasını başlat",
                        ))
                        .clicked()
                    {
                        launch_dup_scan = true;
                    }

                    let ntfs_saved = tree
                        .stats
                        .compression_saved_bytes
                        .saturating_add(tree.stats.hardlink_saved_bytes);
                    if ntfs_saved > 0 {
                        stat_pill(
                            ui,
                            lang.t("Saved by NTFS/HL", "NTFS/HL Tasarrufu"),
                            &format_bytes(ntfs_saved),
                            p.green,
                            &p,
                        );
                    }
                });
            });
        ui.add_space(6.0);

        if launch_dup_scan {
            self.active_tab = ActiveTab::Duplicates;
            self.start_duplicate_scan(ctx.clone());
        }

        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.insights_subtab,
                InsightsSubTab::DevBloat,
                format!(
                    "{} ({} • {})",
                    lang.t("Dev Artifacts", "Geliştirici Kalıntıları"),
                    ins.dev_bloat.len(),
                    format_bytes(ins.dev_bloat_total_bytes)
                ),
            );
            ui.selectable_value(
                &mut self.insights_subtab,
                InsightsSubTab::Caches,
                format!(
                    "{} ({} • {})",
                    lang.t("Caches & Logs", "Önbellek ve Loglar"),
                    ins.cache_and_temp.len(),
                    format_bytes(ins.cache_total_bytes)
                ),
            );
            ui.selectable_value(
                &mut self.insights_subtab,
                InsightsSubTab::LargestFiles,
                format!(
                    "{} ({})",
                    lang.t("Largest Files", "En Büyük Dosyalar"),
                    ins.largest_files.len()
                ),
            );
            ui.selectable_value(
                &mut self.insights_subtab,
                InsightsSubTab::Ads,
                format!(
                    "{} ({})",
                    lang.t("Alternate Data Streams", "Alternatif Veri Akışları (ADS)"),
                    ins.top_ads_files.len()
                ),
            );
        });

        let list = match self.insights_subtab {
            InsightsSubTab::DevBloat => &ins.dev_bloat,
            InsightsSubTab::Caches => &ins.cache_and_temp,
            InsightsSubTab::LargestFiles => &ins.largest_files,
            InsightsSubTab::Ads => &ins.top_ads_files,
        };

        let checked_bytes: u64 = self
            .insight_checked
            .iter()
            .filter(|&&idx| !self.is_node_deleted(&tree, idx))
            .map(|&idx| tree.node_size(idx, self.settings.size_mode))
            .sum();
        let checked_count = self
            .insight_checked
            .iter()
            .filter(|&&idx| !self.is_node_deleted(&tree, idx))
            .count();

        ui.horizontal_wrapped(|ui| {
            if !list.is_empty()
                && ui
                    .small_button(lang.t("Select All", "Tümünü Seç"))
                    .clicked()
            {
                for item in list {
                    if !self.is_node_deleted(&tree, item.node_idx) {
                        self.insight_checked.insert(item.node_idx);
                    }
                }
            }
            if checked_count > 0 {
                if ui.small_button(lang.t("Clear", "Temizle")).clicked() {
                    self.insight_checked.clear();
                }
                if ui
                    .small_button(
                        RichText::new(format!(
                            "{} ({} • {})",
                            lang.t("Trash Selected", "Seçilenleri Çöpe At"),
                            checked_count,
                            format_bytes(checked_bytes)
                        ))
                        .color(p.red)
                        .strong(),
                    )
                    .clicked()
                {
                    let targets: Vec<u32> = self.insight_checked.iter().copied().collect();
                    self.trigger_batch_delete_modal(&targets);
                }
            }
        });
        ui.separator();

        if list.is_empty() {
            ui.add_space(20.0);
            ui.label(
                RichText::new(lang.t(
                    "No items detected in this category for the current scan.",
                    "Mevcut taramada bu kategoride öğe bulunamadı.",
                ))
                .color(p.text_muted),
            );
            return;
        }

        let mut action: Option<(u32, NodeContextAction)> = None;
        ScrollArea::vertical()
            .id_salt("insights_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in list {
                    if self.is_node_deleted(&tree, item.node_idx) {
                        continue;
                    }
                    let full_path = tree.full_path_string(item.node_idx);
                    let is_dir = tree.nodes[item.node_idx as usize].flags.is_dir();

                    Frame::new()
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button(
                                        RichText::new(lang.t("Trash", "Sil")).color(p.red),
                                    )
                                    .clicked()
                                {
                                    action = Some((item.node_idx, NodeContextAction::Delete));
                                }
                                if ui.small_button(lang.t("Reveal", "Göster")).clicked() {
                                    action = Some((item.node_idx, NodeContextAction::Reveal));
                                }
                                if ui.small_button(lang.t("Tree", "Ağaç")).clicked() {
                                    action = Some((item.node_idx, NodeContextAction::ShowInTree));
                                }
                                if is_dir && ui.small_button("Treemap").clicked() {
                                    action = Some((item.node_idx, NodeContextAction::FocusTreemap));
                                }

                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let mut is_sel = self.insight_checked.contains(&item.node_idx);
                                    if ui.checkbox(&mut is_sel, "").changed() {
                                        if is_sel {
                                            self.insight_checked.insert(item.node_idx);
                                        } else {
                                            self.insight_checked.remove(&item.node_idx);
                                        }
                                    }
                                    ui.add_sized(
                                        [82.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(format_bytes(item.allocated_size))
                                                .monospace()
                                                .strong()
                                                .color(p.accent),
                                        ),
                                    );
                                    ui.label(
                                        RichText::new(format!("[{}]", item.tag))
                                            .small()
                                            .color(p.amber),
                                    );
                                    let resp = ui
                                        .add(
                                            egui::Label::new(&full_path)
                                                .truncate()
                                                .sense(Sense::click()),
                                        )
                                        .on_hover_text(&full_path);
                                    resp.context_menu(|ui| {
                                        let act = draw_node_context_menu(
                                            ui,
                                            &tree,
                                            item.node_idx,
                                            true,
                                            lang,
                                        );
                                        if !matches!(act, NodeContextAction::None) {
                                            action = Some((item.node_idx, act));
                                        }
                                    });
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            });

        if let Some((idx, act)) = action {
            self.handle_node_context_action(&ctx, idx, act);
        }
    }

    fn draw_duplicates_tab(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("Min File Size:", "Min. Boyut:"));
            ui.add(egui::TextEdit::singleline(&mut self.settings.dup_min_size).desired_width(76.0));
            if let Some(active) = &self.dup_active {
                if ui
                    .button(RichText::new(lang.t("Cancel", "İptal")).color(p.red))
                    .clicked()
                {
                    active.progress.cancel();
                }
                ui.spinner();
                ui.label(
                    RichText::new(lang.dup_stage(active.progress.current_stage()))
                        .small()
                        .color(p.accent),
                );
                ui.add(
                    egui::ProgressBar::new(active.progress.fraction())
                        .show_percentage()
                        .desired_width(180.0),
                );
            } else if ui
                .button(
                    RichText::new(lang.t("Find Duplicates (BLAKE3)", "Kopyaları Bul (BLAKE3)"))
                        .strong()
                        .color(p.green),
                )
                .clicked()
            {
                self.start_duplicate_scan(ctx.clone());
            }

            if let Some(rep) = &self.dup_report {
                ui.separator();
                let hl_note = if rep.hardlinks_skipped > 0 {
                    format!(
                        "  |  {} {}",
                        format_count(rep.hardlinks_skipped),
                        lang.t("hardlinks excluded", "hardlink hariç")
                    )
                } else {
                    String::new()
                };
                ui.label(
                    RichText::new(format!(
                        "{} {}  |  {} {}  |  {} {}{}  ({:.2}s)",
                        format_count(rep.groups.len() as u64),
                        lang.t("groups", "grup"),
                        format_count(rep.total_duplicate_files),
                        lang.t("copies", "fazla kopya"),
                        format_bytes(rep.total_wasted_bytes),
                        lang.t("wasted", "israf"),
                        hl_note,
                        rep.elapsed_ms as f64 / 1000.0
                    ))
                    .color(p.amber)
                    .strong(),
                );
            }
        });

        if self
            .dup_report
            .as_ref()
            .is_some_and(|r| !r.groups.is_empty())
        {
            let checked_bytes: u64 = self
                .dup_checked
                .iter()
                .filter(|&&idx| !self.is_node_deleted(&tree, idx))
                .map(|&idx| tree.nodes[idx as usize].logical_size)
                .sum();
            let checked_count = self
                .dup_checked
                .iter()
                .filter(|&&idx| !self.is_node_deleted(&tree, idx))
                .count();

            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button(lang.t(
                        "Auto-Select Copies (Keep Shortest Path)",
                        "Otomatik Seç (En Kısa Yolu Koru)",
                    ))
                    .clicked()
                {
                    self.auto_select_duplicates(false);
                }
                if ui
                    .small_button(lang.t(
                        "Auto-Select Copies (Keep Oldest)",
                        "Otomatik Seç (En Eskiyi Koru)",
                    ))
                    .clicked()
                {
                    self.auto_select_duplicates(true);
                }
                if checked_count > 0 {
                    if ui.small_button(lang.t("Clear", "Temizle")).clicked() {
                        self.dup_checked.clear();
                    }
                    if ui
                        .small_button(
                            RichText::new(format!(
                                "{} ({} • {})",
                                lang.t("Trash Selected", "Seçilenleri Çöpe At"),
                                checked_count,
                                format_bytes(checked_bytes)
                            ))
                            .color(p.red)
                            .strong(),
                        )
                        .clicked()
                    {
                        let targets: Vec<u32> = self.dup_checked.iter().copied().collect();
                        self.trigger_batch_delete_modal(&targets);
                    }
                }
            });
        }
        ui.separator();

        let Some(rep) = self.dup_report.clone() else {
            ui.add_space(16.0);
            ui.label(
                RichText::new(lang.t(
                    "3-stage pipeline: exact size grouping → parallel 4KB head+tail BLAKE3 (+ physical hardlink guard) → full SIMD BLAKE3.",
                    "3 aşamalı motor: kesin boyut gruplama → paralel 4KB baş+son BLAKE3 (+ fiziksel hardlink koruması) → tam SIMD BLAKE3.",
                ))
                .color(p.text_muted),
            );
            return;
        };

        let mut action: Option<(u32, NodeContextAction)> = None;
        ScrollArea::vertical()
            .id_salt("dups_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for g in rep.groups.iter().take(250) {
                    Frame::new()
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.strong(format!(
                                    "{} × {}  ({}: {})",
                                    g.node_indices.len(),
                                    format_bytes(g.file_size),
                                    lang.t("Wasted", "İsraf"),
                                    format_bytes(g.wasted_bytes)
                                ));
                                ui.label(
                                    RichText::new(format!(
                                        "blake3:{}...",
                                        &g.blake3_hex[..16.min(g.blake3_hex.len())]
                                    ))
                                    .monospace()
                                    .small()
                                    .color(p.text_muted),
                                );
                            });
                            ui.add_space(4.0);
                            for &idx in &g.node_indices {
                                if self.is_node_deleted(&tree, idx) {
                                    continue;
                                }
                                let full_path = tree.full_path_string(idx);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button(
                                            RichText::new(lang.t("Trash", "Sil")).color(p.red),
                                        )
                                        .clicked()
                                    {
                                        action = Some((idx, NodeContextAction::Delete));
                                    }
                                    if ui.small_button(lang.t("Reveal", "Göster")).clicked() {
                                        action = Some((idx, NodeContextAction::Reveal));
                                    }
                                    if ui.small_button(lang.t("Tree", "Ağaç")).clicked() {
                                        action = Some((idx, NodeContextAction::ShowInTree));
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let mut is_sel = self.dup_checked.contains(&idx);
                                        if ui.checkbox(&mut is_sel, "").changed() {
                                            if is_sel {
                                                self.dup_checked.insert(idx);
                                            } else {
                                                self.dup_checked.remove(&idx);
                                            }
                                        }
                                        let resp = ui
                                            .add(
                                                egui::Label::new(RichText::new(&full_path).small())
                                                    .truncate()
                                                    .sense(Sense::click()),
                                            )
                                            .on_hover_text(&full_path);
                                        resp.context_menu(|ui| {
                                            let act =
                                                draw_node_context_menu(ui, &tree, idx, true, lang);
                                            if !matches!(act, NodeContextAction::None) {
                                                action = Some((idx, act));
                                            }
                                        });
                                    });
                                });
                            }
                        });
                    ui.add_space(4.0);
                }
            });

        if let Some((idx, act)) = action {
            self.handle_node_context_action(&ctx, idx, act);
        }
    }

    fn draw_snapshot_diff_tab(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        ui.horizontal_wrapped(|ui| {
            if ui
                .button(lang.t("Save Current Snapshot...", "Mevcut Görüntüyü Kaydet..."))
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_file_name("baseline.irontree.json")
                    .add_filter("IronTree Snapshot", &["json"])
                    .save_file()
            {
                let bg_tree = Arc::clone(&tree);
                self.spawn_bg_job(
                    format!(
                        "{} {}...",
                        lang.t("Saving snapshot to", "Anlık görüntü kaydediliyor:"),
                        path.display()
                    ),
                    ctx.clone(),
                    move || match save_snapshot(&bg_tree, &path, 1024 * 1024) {
                        Ok(n) => BgJobResult::Status {
                            text: format!(
                                "{} ({}) -> {}",
                                lang.t("Saved snapshot", "Anlık görüntü kaydedildi"),
                                format_count(n as u64),
                                path.display()
                            ),
                            is_error: false,
                        },
                        Err(e) => BgJobResult::Status {
                            text: e,
                            is_error: true,
                        },
                    },
                );
            }

            ui.label(lang.t("Min Delta:", "Min. Fark:"));
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.diff_min_delta).desired_width(70.0),
            );

            if ui
                .button(
                    RichText::new(lang.t(
                        "Compare Against Baseline Snapshot...",
                        "Önceki Görüntü ile Karşılaştır...",
                    ))
                    .strong()
                    .color(p.accent),
                )
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("IronTree Snapshot", &["json"])
                    .pick_file()
            {
                self.settings.save();
                let min_delta =
                    parse_size_filter(&self.settings.diff_min_delta).unwrap_or(1024 * 1024);
                let bg_tree = Arc::clone(&tree);
                self.spawn_bg_job(
                    format!(
                        "{} {}...",
                        lang.t("Computing snapshot diff vs", "Fark hesaplanıyor:"),
                        path.display()
                    ),
                    ctx.clone(),
                    move || {
                        let res = load_snapshot(&path)
                            .map(|base| diff_snapshot_against_tree(&base, &bg_tree, min_delta));
                        BgJobResult::SnapshotDiff(res)
                    },
                );
            }
        });
        ui.separator();

        let Some(diff) = self.diff_report.clone() else {
            ui.add_space(16.0);
            ui.label(
                RichText::new(lang.t(
                    "Save a snapshot today, then compare against it later to see exactly which folders and files grew or shrank.",
                    "Bugün bir anlık görüntü kaydedin, daha sonra karşılaştırarak hangi klasör ve dosyaların büyüdüğünü anında görün.",
                ))
                .color(p.text_muted),
            );
            return;
        };

        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{}: {} ({})",
                lang.t("Baseline", "Referans"),
                diff.baseline_root,
                format_timestamp(diff.baseline_created_unix)
            ));
            ui.separator();
            let net_col = if diff.net_delta_allocated > 0 {
                p.red
            } else {
                p.green
            };
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    lang.t("Net Change", "Net Değişim"),
                    format_signed_bytes(diff.net_delta_allocated)
                ))
                .strong()
                .color(net_col),
            );
            ui.separator();
            ui.selectable_value(
                &mut self.diff_filter,
                DiffFilterMode::All,
                lang.t("All", "Tümü"),
            );
            ui.selectable_value(
                &mut self.diff_filter,
                DiffFilterMode::GrewOrAdded,
                lang.t("Grew & New", "Büyüyen & Yeni"),
            );
            ui.selectable_value(
                &mut self.diff_filter,
                DiffFilterMode::ShrankOrRemoved,
                lang.t("Shrank & Deleted", "Küçülen & Silinen"),
            );
            ui.selectable_value(
                &mut self.diff_filter,
                DiffFilterMode::DirsOnly,
                lang.t("Dirs", "Klasör"),
            );
            ui.selectable_value(
                &mut self.diff_filter,
                DiffFilterMode::FilesOnly,
                lang.t("Files", "Dosya"),
            );
        });
        ui.separator();

        let filtered: Vec<usize> = diff
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| match self.diff_filter {
                DiffFilterMode::All => true,
                DiffFilterMode::GrewOrAdded => {
                    matches!(it.kind, DiffKind::Grew | DiffKind::Added)
                }
                DiffFilterMode::ShrankOrRemoved => {
                    matches!(it.kind, DiffKind::Shrank | DiffKind::Removed)
                }
                DiffFilterMode::DirsOnly => it.is_dir,
                DiffFilterMode::FilesOnly => !it.is_dir,
            })
            .map(|(i, _)| i)
            .collect();

        let mut path_action: Option<(PathBuf, PathAction)> = None;
        const ROW_H: f32 = 22.0;
        ScrollArea::vertical()
            .id_salt("diff_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, filtered.len(), |ui, range| {
                for r in range {
                    let item = &diff.items[filtered[r]];
                    let badge_col = match item.kind {
                        DiffKind::Added => p.amber,
                        DiffKind::Grew => p.red,
                        DiffKind::Shrank => p.green,
                        DiffKind::Removed => p.purple,
                    };
                    ui.horizontal(|ui| {
                        ui.set_height(ROW_H);
                        ui.label(
                            RichText::new(format!("[{:<7}]", item.kind.label()))
                                .monospace()
                                .strong()
                                .color(badge_col),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{:>11}",
                                format_signed_bytes(item.delta_allocated)
                            ))
                            .monospace()
                            .color(badge_col),
                        );
                        ui.label(
                            RichText::new(format!(
                                "({} → {})",
                                format_bytes(item.old_allocated),
                                format_bytes(item.new_allocated)
                            ))
                            .small()
                            .color(p.text_muted),
                        );
                        let resp = ui
                            .add(
                                egui::Label::new(&item.path)
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(&item.path);
                        resp.context_menu(|ui| {
                            let act = draw_path_context_menu(ui, &item.path, lang);
                            if !matches!(act, PathAction::None) {
                                path_action = Some((PathBuf::from(&item.path), act));
                            }
                        });
                    });
                }
            });

        if let Some((path, act)) = path_action {
            self.handle_path_context_action(&ctx, &path, act);
        }
    }

    fn draw_treemap_panel(&mut self, ui: &mut Ui) {
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let ctx = ui.ctx().clone();

        // Top Treemap bar: navigation + breadcrumbs + highlight chip / live hover path
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.treemap_history.is_empty(),
                    egui::Button::new(lang.t("← Back", "← Geri")).small(),
                )
                .clicked()
            {
                self.navigate_treemap_back();
            }
            let parent = tree.nodes[self.treemap_root as usize].parent;
            if ui
                .add_enabled(
                    parent != NO_NODE,
                    egui::Button::new(lang.t("↑ Up", "↑ Yukarı")).small(),
                )
                .clicked()
            {
                self.drill_treemap_into(parent);
            }
            if ui
                .add_enabled(
                    self.treemap_root != tree.root_index,
                    egui::Button::new(lang.t("Root", "Kök")).small(),
                )
                .clicked()
            {
                self.treemap_history.push(self.treemap_root);
                self.treemap_root = tree.root_index;
                self.treemap.invalidate();
            }

            ui.separator();

            if ui
                .selectable_label(
                    self.settings.show_treemap_headers,
                    RichText::new(lang.t("Folder Headers", "Klasör Başlıkları")).small(),
                )
                .on_hover_text(lang.t(
                    "Show interactive folder frames & header bars inside the 3D Treemap",
                    "3D Treemap içinde etkileşimli klasör çerçevelerini ve başlık çubuklarını göster",
                ))
                .clicked()
            {
                self.settings.show_treemap_headers = !self.settings.show_treemap_headers;
                self.settings.save();
            }

            if ui
                .small_button("PNG")
                .on_hover_text(lang.t(
                    "Export current 3D Treemap as crisp 2K (2560×1440) PNG image",
                    "Mevcut 3D Treemap görünümünü 2K (2560×1440) PNG görsel olarak kaydet",
                ))
                .clicked()
            {
                self.trigger_export_treemap_png(ctx.clone());
            }

            ui.separator();

            let chain = tree.ancestor_chain(self.treemap_root);
            for (i, anc) in chain.iter().enumerate() {
                if i > 0 {
                    ui.label(RichText::new(">").small().color(p.text_muted));
                }
                let lbl = tree.node_name(*anc);
                if ui.small_button(lbl).clicked() && *anc != self.treemap_root {
                    self.drill_treemap_into(*anc);
                }
            }

            // Active extension highlight pill
            if let Some(hl_id) = self.highlight_ext_id
                && let Some(ext_info) = tree.ext_stats.iter().find(|e| e.ext_id == hl_id)
            {
                ui.separator();
                let col = color_for_ext(&ext_info.extension);
                let (sw, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                draw_color_swatch(ui.painter(), sw.center(), 9.0, col);
                ui.label(
                    RichText::new(format!(
                        "{} ({})",
                        ext_info.extension,
                        format_bytes(ext_info.allocated_size)
                    ))
                    .small()
                    .strong()
                    .color(p.accent),
                );
                if ui.small_button("×").clicked() {
                    self.highlight_ext_id = None;
                }
            }

            // Right side: live hover status OR compact category legend (when File Types panel is hidden)
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(hover) = self.treemap.hover_info(&tree, self.settings.size_mode) {
                    match hover {
                        HoverInfo::Node { full_path, size } => {
                            ui.label(
                                RichText::new(format_bytes(size))
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(p.accent),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(full_path).small().color(p.text_muted),
                                )
                                .truncate(),
                            );
                        }
                        HoverInfo::OtherBucket {
                            parent_path,
                            item_count,
                            total_bytes,
                        } => {
                            ui.label(
                                RichText::new(format_bytes(total_bytes))
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(p.amber),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "+{} {} — {}",
                                        format_count(item_count as u64),
                                        lang.t("items", "öğe"),
                                        parent_path
                                    ))
                                    .small()
                                    .color(p.text_muted),
                                )
                                .truncate(),
                            );
                        }
                    }
                } else if !self.settings.show_file_types_panel || self.active_tab != ActiveTab::Tree
                {
                    for cat in all_categories().into_iter().rev() {
                        ui.label(RichText::new(cat.label()).small().color(p.text_muted));
                        let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(2), cat.color());
                    }
                } else {
                    ui.label(
                        RichText::new(lang.t(
                            "Hover cushion for path • Click to select • Double-click to zoom",
                            "Yol için üzerine gelin • Seçmek için tıklayın • Yakınlaşmak için çift tıklayın",
                        ))
                        .small()
                        .color(p.text_muted),
                    );
                }
            });
        });

        let ev = self.treemap.show(
            ui,
            &tree,
            self.treemap_root,
            self.selected_node,
            self.settings.size_mode,
            self.tree_revision,
            self.highlight_ext_id,
            self.settings.show_treemap_headers,
            &self.deleted_overlay,
            &p,
            self.settings.dark_mode,
            lang,
        );

        match ev {
            TreemapEvent::None => {}
            TreemapEvent::Select(idx) => {
                self.select_and_reveal_in_tree(idx, false);
            }
            TreemapEvent::DrillInto(dir) => {
                self.drill_treemap_into(dir);
            }
            TreemapEvent::NavigateBack => {
                self.navigate_treemap_back();
            }
            TreemapEvent::Open(idx) => {
                self.handle_node_context_action(&ctx, idx, NodeContextAction::Open);
            }
            TreemapEvent::Reveal(idx) => {
                self.handle_node_context_action(&ctx, idx, NodeContextAction::Reveal);
            }
            TreemapEvent::OpenTerminal(idx) => {
                self.handle_node_context_action(&ctx, idx, NodeContextAction::OpenTerminal);
            }
            TreemapEvent::CopyPath(idx) => {
                self.handle_node_context_action(&ctx, idx, NodeContextAction::CopyPath);
            }
            TreemapEvent::Properties(idx) => {
                self.handle_node_context_action(&ctx, idx, NodeContextAction::Properties);
            }
            TreemapEvent::RescanFolder(idx) => {
                self.start_rescan_folder(idx, ctx.clone());
            }
            TreemapEvent::RequestDelete(idx) => {
                self.trigger_delete_modal(idx);
            }
        }
    }

    fn draw_delete_modal(&mut self, ctx: &egui::Context) {
        let Some(req) = &self.pending_delete else {
            return;
        };
        let p = self.palette();
        let lang = self.lang();
        let count = req.items.len();
        let total_sz = format_bytes(req.total_bytes());

        let mut confirm = false;
        let mut cancel = false;

        egui::Window::new(lang.t("Confirm Move to Recycle Bin", "Çöp Kutusuna Taşıma Onayı"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                if count == 1 {
                    let item = &req.items[0];
                    let kind_str = if item.is_dir {
                        lang.t("folder", "klasörü")
                    } else {
                        lang.t("file", "dosyayı")
                    };
                    ui.label(format!(
                        "{} {} {}",
                        lang.t("Are you sure you want to move this", "Bu"),
                        kind_str,
                        lang.t(
                            "to the Recycle Bin?",
                            "Çöp Kutusuna taşımak istiyor musunuz?"
                        )
                    ));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(item.path.display().to_string())
                            .monospace()
                            .strong(),
                    );
                } else {
                    ui.label(format!(
                        "{} {} {}",
                        lang.t("Move", "Seçili"),
                        count,
                        lang.t(
                            "selected items to the Recycle Bin?",
                            "öğeyi Çöp Kutusuna taşımak istiyor musunuz?"
                        )
                    ));
                    ui.add_space(6.0);
                    for item in req.items.iter().take(6) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "• {} ({})",
                                    item.path.display(),
                                    format_bytes(item.size)
                                ))
                                .monospace()
                                .small(),
                            )
                            .truncate(),
                        );
                    }
                    if count > 6 {
                        ui.small(format!(
                            "... +{} {}",
                            count - 6,
                            lang.t("more items", "öğe daha")
                        ));
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        lang.t("Total Size", "Toplam Boyut"),
                        total_sz
                    ))
                    .color(p.amber)
                    .strong(),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(
                            RichText::new(lang.t("Move to Recycle Bin", "Çöp Kutusuna Taşı"))
                                .color(p.red)
                                .strong(),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button(lang.t("Cancel (Esc)", "İptal (Esc)")).clicked() {
                        cancel = true;
                    }
                });
            });

        if confirm {
            self.execute_pending_delete(ctx.clone());
        } else if cancel {
            self.pending_delete = None;
        }
    }
}

impl eframe::App for IronTreeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background_tasks();
        self.pump_async_search(&ctx);
        self.handle_keyboard_shortcuts(&ctx);

        if self.active_scan.is_some()
            || self.dup_active.is_some()
            || self.active_search.is_some()
            || !self.bg_jobs.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if let Some(due) = self.search_debounce_until {
            let wait = due.saturating_duration_since(Instant::now());
            ctx.request_repaint_after(wait.max(Duration::from_millis(16)));
        }

        let lang = self.lang();
        let p = self.palette();

        // 1. Compact Top Command Toolbar + Drive Capacity & Telemetry Bar
        egui::Panel::top("top_panel")
            .frame(
                Frame::new()
                    .fill(p.bg_card)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .stroke(Stroke::new(1.0, p.border_subtle)),
            )
            .show(ui, |ui| {
                self.draw_top_bar(ui);
                if self.active_scan.is_some()
                    || self.tree.is_some()
                    || !self.bg_jobs.is_empty()
                    || self.status_banner.is_some()
                {
                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(2.0);
                    self.draw_telemetry_bar(ui);
                }
            });

        // 2. Bottom Full-Width Resizable 3D Cushion Treemap (capped safely on small windows!)
        let screen_rect = ctx.content_rect();
        if self.tree.is_some() && self.settings.show_treemap {
            let max_tm_h = (screen_rect.height() * 0.56).max(150.0);
            let prev_h = self.settings.treemap_height;
            egui::Panel::bottom("treemap_panel")
                .resizable(true)
                .default_size(self.settings.treemap_height.clamp(120.0, max_tm_h))
                .min_size(120.0)
                .max_size(max_tm_h)
                .frame(
                    Frame::new()
                        .fill(p.bg_panel)
                        .inner_margin(egui::Margin::symmetric(6, 4))
                        .stroke(Stroke::new(1.0, p.border_subtle)),
                )
                .show(ui, |ui| {
                    let cur_h = ui.available_height();
                    if (cur_h - prev_h).abs() > 8.0 {
                        self.settings.treemap_height = cur_h;
                    }
                    self.draw_treemap_panel(ui);
                });
        }

        // 3. Top-Right Docked Live File Types Side Panel (wide enough for Description + % + Size + Files!)
        if self.tree.is_some()
            && self.active_tab == ActiveTab::Tree
            && self.settings.show_file_types_panel
        {
            let max_ft_w = (screen_rect.width() * 0.44).clamp(240.0, 580.0);
            let prev_w = self.settings.file_types_width;
            egui::Panel::right("file_types_side_panel")
                .resizable(true)
                .default_size(self.settings.file_types_width.clamp(240.0, max_ft_w))
                .min_size(240.0)
                .max_size(max_ft_w)
                .frame(
                    Frame::new()
                        .fill(p.bg_panel)
                        .inner_margin(egui::Margin::symmetric(6, 5))
                        .stroke(Stroke::new(1.0, p.border_subtle)),
                )
                .show(ui, |ui| {
                    let cur_w = ui.available_width();
                    if (cur_w - prev_w).abs() > 8.0 {
                        self.settings.file_types_width = cur_w;
                    }
                    self.draw_file_types_side_panel(ui);
                });
        }

        // 4. Main Workspace (Top-Left Tree View, Instant File View, Insights, Duplicates, Snapshot Diff)
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.bg_panel)
                    .inner_margin(egui::Margin::symmetric(10, 7)),
            )
            .show(ui, |ui| {
                if self.tree.is_none() {
                    self.draw_welcome_screen(ui);
                    return;
                }

                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::Tree,
                        RichText::new(lang.t("Tree View", "Ağaç Görünümü")).strong(),
                    );
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::FileView,
                        RichText::new(lang.t("File View", "Dosya Görünümü")).strong(),
                    );
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::Insights,
                        lang.t("Smart Insights", "Akıllı Analiz"),
                    );
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::Duplicates,
                        lang.t("Duplicates (BLAKE3)", "Kopyalar (BLAKE3)"),
                    );
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::SnapshotDiff,
                        lang.t("Snapshot Diff", "Zaman Farkı"),
                    );

                    ui.separator();

                    let prev_mode = self.settings.size_mode;
                    ui.selectable_value(
                        &mut self.settings.size_mode,
                        SizeMode::Allocated,
                        RichText::new(lang.t("Allocated", "Diskte")).small(),
                    );
                    ui.selectable_value(
                        &mut self.settings.size_mode,
                        SizeMode::Logical,
                        RichText::new(lang.t("Logical", "Mantıksal")).small(),
                    );
                    if prev_mode != self.settings.size_mode {
                        self.tree_sort_col = match self.settings.size_mode {
                            SizeMode::Allocated => TreeSortCol::Allocated,
                            SizeMode::Logical => TreeSortCol::Logical,
                        };
                        self.tree_sort_asc = false;
                        self.settings.save();
                        self.tree_rows_dirty = true;
                        self.treemap.invalidate();
                        self.schedule_search(true);
                    }

                    ui.separator();

                    if ui
                        .selectable_label(
                            self.settings.show_file_types_panel,
                            RichText::new(lang.t("Types", "Türler")).small(),
                        )
                        .on_hover_text(lang.t(
                            "Toggle live File Types side panel",
                            "Canlı Dosya Türleri yan panelini aç/kapat",
                        ))
                        .clicked()
                    {
                        self.settings.show_file_types_panel = !self.settings.show_file_types_panel;
                        self.settings.save();
                    }
                    if ui
                        .selectable_label(
                            self.settings.show_treemap,
                            RichText::new("Treemap").small(),
                        )
                        .on_hover_text(lang.t(
                            "Toggle 3D Cushion Treemap panel",
                            "3D Cushion Treemap panelini aç/kapat",
                        ))
                        .clicked()
                    {
                        self.settings.show_treemap = !self.settings.show_treemap;
                        self.settings.save();
                    }
                });
                ui.separator();

                match self.active_tab {
                    ActiveTab::Tree => self.draw_tree_tab(ui),
                    ActiveTab::FileView => self.draw_file_view_tab(ui),
                    ActiveTab::Insights => self.draw_insights_tab(ui),
                    ActiveTab::Duplicates => self.draw_duplicates_tab(ui),
                    ActiveTab::SnapshotDiff => self.draw_snapshot_diff_tab(ui),
                }
            });

        self.draw_delete_modal(&ctx);
        self.handle_drag_and_drop(&ctx);
    }

    fn on_exit(&mut self) {
        self.settings.save();
    }
}

#[derive(Copy, Clone)]
enum HeaderAlign {
    Left,
    Center,
    Right,
}

/// Draws a pixel-aligned clickable column header cell that matches exact row cell alignment.
fn draw_table_header_cell(
    ui: &mut Ui,
    rect: Rect,
    id_salt: &str,
    label: &str,
    sort_asc: Option<bool>,
    align: HeaderAlign,
    palette: &Palette,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), palette.bg_row_hover);
    }
    let text = match sort_asc {
        Some(true) => format!("{} ▲", label),
        Some(false) => format!("{} ▼", label),
        None => label.to_string(),
    };
    let text_col = if sort_asc.is_some() {
        palette.accent
    } else if resp.hovered() {
        palette.text_primary
    } else {
        palette.text_muted
    };
    let (pos, anchor) = match align {
        HeaderAlign::Left => (
            Pos2::new(rect.min.x + 6.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
        ),
        HeaderAlign::Center => (rect.center(), egui::Align2::CENTER_CENTER),
        HeaderAlign::Right => (
            Pos2::new(rect.max.x - 6.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
        ),
    };
    ui.painter()
        .with_clip_rect(rect)
        .text(pos, anchor, text, FontId::proportional(11.0), text_col);
    resp.clicked()
}

/// Draws the 4-tile stylized squarified cushion emblem representing IronTree.
fn draw_brand_emblem(painter: &egui::Painter, rect: Rect) {
    let bg = Color32::from_rgb(16, 20, 30);
    painter.rect_filled(rect, CornerRadius::same(4), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, Color32::from_rgb(56, 189, 248)),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(2.5);
    let w = inner.width();
    let h = inner.height();
    let gap = (w * 0.08).max(1.0);
    let lw = w * 0.54;
    let rw = w - lw - gap;
    let th = h * 0.58;
    let bh = h - th - gap;

    let tiles = [
        (
            Rect::from_min_size(inner.min, Vec2::new(lw, th)),
            Color32::from_rgb(24, 158, 232),
        ),
        (
            Rect::from_min_size(
                Pos2::new(inner.min.x + lw + gap, inner.min.y),
                Vec2::new(rw, h * 0.42),
            ),
            Color32::from_rgb(232, 62, 108),
        ),
        (
            Rect::from_min_size(
                Pos2::new(inner.min.x + lw + gap, inner.min.y + h * 0.42 + gap),
                Vec2::new(rw, h - h * 0.42 - gap),
            ),
            Color32::from_rgb(146, 84, 242),
        ),
        (
            Rect::from_min_size(
                Pos2::new(inner.min.x, inner.min.y + th + gap),
                Vec2::new(lw, bh),
            ),
            Color32::from_rgb(24, 184, 120),
        ),
    ];
    for (r, c) in tiles {
        painter.rect_filled(r, CornerRadius::same(1), c);
    }
}

#[derive(Copy, Clone)]
enum NodeContextAction {
    None,
    ShowInTree,
    FocusTreemap,
    RescanFolder,
    Open,
    Reveal,
    OpenTerminal,
    CopyPath,
    CopyName,
    Properties,
    Delete,
}

#[derive(Copy, Clone)]
enum PathAction {
    None,
    Open,
    Reveal,
    OpenTerminal,
    CopyPath,
    Properties,
}

fn draw_node_context_menu(
    ui: &mut Ui,
    tree: &ScanTree,
    idx: u32,
    include_show_in_tree: bool,
    lang: Lang,
) -> NodeContextAction {
    let mut act = NodeContextAction::None;
    let is_dir = tree.nodes[idx as usize].flags.is_dir();
    let is_virtual_root = idx == tree.root_index && tree.is_multi_root();
    let is_multi_drive_root =
        tree.is_multi_root() && tree.nodes[idx as usize].parent == tree.root_index;

    ui.label(RichText::new(tree.node_name(idx)).strong());
    ui.separator();
    if include_show_in_tree
        && ui
            .button(lang.t("Show in Tree View", "Ağaç Görünümünde Göster"))
            .clicked()
    {
        act = NodeContextAction::ShowInTree;
        ui.close();
    }
    if is_dir
        && ui
            .button(lang.t("Focus in Treemap", "Treemap'te Odaklan"))
            .clicked()
    {
        act = NodeContextAction::FocusTreemap;
        ui.close();
    }
    if is_dir
        && !is_virtual_root
        && ui
            .button(lang.t("Rescan This Folder", "Bu Klasörü Yeniden Tara"))
            .clicked()
    {
        act = NodeContextAction::RescanFolder;
        ui.close();
    }
    if !is_virtual_root {
        if ui.button(lang.t("Open", "Aç")).clicked() {
            act = NodeContextAction::Open;
            ui.close();
        }
        if ui
            .button(lang.t("Reveal in File Manager", "Klasörde Göster"))
            .clicked()
        {
            act = NodeContextAction::Reveal;
            ui.close();
        }
        if ui
            .button(lang.t("Open Terminal Here", "Burada Terminal Aç"))
            .clicked()
        {
            act = NodeContextAction::OpenTerminal;
            ui.close();
        }
        ui.separator();
        if ui
            .button(lang.t("Copy Full Path  (Ctrl+C)", "Tam Yolu Kopyala  (Ctrl+C)"))
            .clicked()
        {
            act = NodeContextAction::CopyPath;
            ui.close();
        }
    }
    if ui
        .button(lang.t("Copy Filename", "Dosya Adını Kopyala"))
        .clicked()
    {
        act = NodeContextAction::CopyName;
        ui.close();
    }
    if !is_virtual_root && ui.button(lang.t("Properties", "Özellikler")).clicked() {
        act = NodeContextAction::Properties;
        ui.close();
    }
    if idx != tree.root_index && !is_multi_drive_root {
        ui.separator();
        if ui
            .button(lang.t(
                "Move to Recycle Bin...  (Del)",
                "Çöp Kutusuna Taşı...  (Del)",
            ))
            .clicked()
        {
            act = NodeContextAction::Delete;
            ui.close();
        }
    }
    act
}

fn draw_path_context_menu(ui: &mut Ui, path: &str, lang: Lang) -> PathAction {
    let mut act = PathAction::None;
    if ui.button(lang.t("Open", "Aç")).clicked() {
        act = PathAction::Open;
        ui.close();
    }
    if ui
        .button(lang.t("Reveal in File Manager", "Klasörde Göster"))
        .clicked()
    {
        act = PathAction::Reveal;
        ui.close();
    }
    if ui
        .button(lang.t("Open Terminal Here", "Burada Terminal Aç"))
        .clicked()
    {
        act = PathAction::OpenTerminal;
        ui.close();
    }
    if ui
        .button(lang.t("Copy Full Path", "Tam Yolu Kopyala"))
        .clicked()
    {
        act = PathAction::CopyPath;
        ui.close();
    }
    if ui.button(lang.t("Properties", "Özellikler")).clicked() {
        act = PathAction::Properties;
        ui.close();
    }
    let _ = path;
    act
}

/// Draws a percentage bar with crisp readable text in BOTH Dark and Light themes.
fn draw_pct_bar(
    painter: &egui::Painter,
    bar_rect: Rect,
    frac: f32,
    fill_color: Color32,
    palette: &Palette,
    dark_mode: bool,
) {
    painter.rect_filled(bar_rect, CornerRadius::same(3), palette.bar_bg);
    if frac > 0.0 {
        let fill_rect = Rect::from_min_max(
            bar_rect.min,
            Pos2::new(bar_rect.min.x + bar_rect.width() * frac, bar_rect.max.y),
        );
        painter.rect_filled(fill_rect, CornerRadius::same(3), fill_color);
    }

    let label = format!("{:.1}%", frac * 100.0);
    let font = FontId::proportional(10.0);
    if dark_mode || frac >= 0.55 {
        painter.text(
            Pos2::new(bar_rect.center().x + 0.75, bar_rect.center().y + 0.75),
            egui::Align2::CENTER_CENTER,
            &label,
            font.clone(),
            Color32::from_rgba_unmultiplied(0, 0, 0, 155),
        );
        painter.text(
            bar_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font,
            Color32::WHITE,
        );
    } else {
        painter.text(
            bar_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font,
            palette.text_primary,
        );
    }
}

fn stat_pill(ui: &mut Ui, label: &str, value: &str, color: Color32, palette: &Palette) {
    Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0, palette.border_subtle))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(format!("{}:", label))
                        .small()
                        .color(palette.text_muted),
                );
                ui.label(RichText::new(value).small().strong().color(color));
            });
        });
}

fn format_node_badges(flags: NodeFlags, hardlink_count: u16, ads_count: u16) -> String {
    let mut attrs = String::new();
    if flags.contains(NodeFlags::IS_READONLY) {
        attrs.push('R');
    }
    if flags.contains(NodeFlags::IS_HIDDEN) {
        attrs.push('H');
    }
    if flags.contains(NodeFlags::IS_SYSTEM) {
        attrs.push('S');
    }
    if flags.contains(NodeFlags::IS_ENCRYPTED) {
        attrs.push('E');
    }
    if flags.contains(NodeFlags::IS_REPARSE_POINT) {
        attrs.push('L');
    }

    let mut out = attrs;
    if !out.is_empty() {
        out.push(' ');
    }
    if flags.contains(NodeFlags::IS_COMPRESSED) {
        out.push_str("CMP ");
    }
    if flags.contains(NodeFlags::IS_SPARSE) {
        out.push_str("SPR ");
    }
    if hardlink_count > 1 {
        if flags.is_hardlink_deduped() {
            out.push_str(&format!("HL×{}* ", hardlink_count));
        } else {
            out.push_str(&format!("HL×{} ", hardlink_count));
        }
    }
    if ads_count > 0 || flags.contains(NodeFlags::HAS_ADS) {
        out.push_str("ADS ");
    }
    if flags.is_cloud_only() {
        out.push_str("CLOUD ");
    }
    out.trim_end().to_string()
}
