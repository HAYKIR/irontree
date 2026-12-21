use crate::colors::{Palette, color_for_ext};
use crate::i18n::Lang;
use egui::{
    Color32, ColorImage, CornerRadius, FontId, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use irontree_core::format::{format_bytes, format_count, format_timestamp};
use irontree_core::model::{NO_NODE, NodeFlags, ScanTree, SizeMode};
use rayon::prelude::*;
use std::collections::HashSet;
use std::path::Path;

const NO_LEAF: u32 = u32::MAX;

#[derive(Clone, Debug)]
pub enum TileKind {
    Node(u32),
    OtherBucket {
        parent_dir: u32,
        item_count: usize,
        total_bytes: u64,
    },
}

/// Quadratic cushion surface coefficients (Van Wijk & van de Wetering, 1999):
/// `z(x, y) = ax * x^2 + bx * x + ay * y^2 + by * y + c`
/// Partial derivatives: `dz/dx = 2*ax*x + bx`, `dz/dy = 2*ay*y + by`.
#[derive(Copy, Clone, Debug, Default)]
struct CushionSurface {
    ax: f32,
    bx: f32,
    ay: f32,
    by: f32,
}

impl CushionSurface {
    /// Adds a scale-invariant parabolic ridge over `[x0, x1] × [y0, y1]` with height `h`.
    #[inline]
    fn with_ridge(self, x0: f32, x1: f32, y0: f32, y1: f32, h: f32) -> Self {
        let w = (x1 - x0).max(1.0);
        let hh = (y1 - y0).max(1.0);
        let fx = 4.0 * h / w;
        let fy = 4.0 * h / hh;
        Self {
            ax: self.ax - fx,
            bx: self.bx + fx * (x0 + x1),
            ay: self.ay - fy,
            by: self.by + fy * (y0 + y1),
        }
    }
}

#[derive(Clone, Debug)]
struct CushionLeaf {
    kind: TileKind,
    /// Pixel coordinates inside the rasterized texture `[px0..px1) × [py0..py1)`.
    px0: u32,
    py0: u32,
    px1: u32,
    py1: u32,
    surface: CushionSurface,
    base_color: Color32,
    /// Extension ID (`u16::MAX` for folders / buckets).
    ext_id: u16,
    is_file: bool,
    /// Immediate enclosing directory `(dir_idx, [px0, py0, px1, py1], has_header)` for hover context.
    enclosing_dir: Option<(u32, [u32; 4], bool)>,
}

#[derive(Clone, Debug)]
struct DirOutline {
    dir_idx: u32,
    px0: u32,
    py0: u32,
    px1: u32,
    py1: u32,
    depth: u8,
    /// Height in texture pixels of the interactive folder header strip (`0` = no header).
    header_px: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LayoutKey {
    root_idx: u32,
    tex_w: usize,
    tex_h: usize,
    ppp_centi: u16,
    show_headers: bool,
    size_mode: SizeMode,
    tree_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShadeKey {
    layout: LayoutKey,
    highlight_ext_id: Option<u16>,
    dark_mode: bool,
}

/// Live summary of whatever tile or folder header the user's cursor is currently resting on.
#[derive(Clone, Debug)]
pub enum HoverInfo {
    Node {
        full_path: String,
        size: u64,
    },
    OtherBucket {
        parent_path: String,
        item_count: usize,
        total_bytes: u64,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum HoverTarget {
    DirHeader(usize),
    Leaf(usize),
}

#[derive(Default)]
pub struct TreemapWidget {
    layout_key: Option<LayoutKey>,
    shade_key: Option<ShadeKey>,
    leaves: Vec<CushionLeaf>,
    dir_outlines: Vec<DirOutline>,
    hit_map: Vec<u32>,
    tex_w: usize,
    tex_h: usize,
    texture: Option<TextureHandle>,
    pub hovered_node: Option<u32>,
    hovered_target: Option<HoverTarget>,
    /// Persists the right-clicked node while the pointer moves over the popup context menu!
    context_menu_node: Option<u32>,
}

pub enum TreemapEvent {
    None,
    Select(u32),
    DrillInto(u32),
    RescanFolder(u32),
    NavigateBack,
    Open(u32),
    Reveal(u32),
    OpenTerminal(u32),
    CopyPath(u32),
    Properties(u32),
    RequestDelete(u32),
}

impl TreemapWidget {
    pub fn invalidate(&mut self) {
        self.layout_key = None;
        self.shade_key = None;
        self.context_menu_node = None;
    }

    pub fn hover_info(&self, tree: &ScanTree, size_mode: SizeMode) -> Option<HoverInfo> {
        match self.hovered_target? {
            HoverTarget::DirHeader(di) => {
                let d = self.dir_outlines.get(di)?;
                Some(HoverInfo::Node {
                    full_path: tree.full_path_string(d.dir_idx),
                    size: tree.node_size(d.dir_idx, size_mode),
                })
            }
            HoverTarget::Leaf(li) => {
                let leaf = self.leaves.get(li)?;
                match leaf.kind {
                    TileKind::Node(node_idx) => Some(HoverInfo::Node {
                        full_path: tree.full_path_string(node_idx),
                        size: tree.node_size(node_idx, size_mode),
                    }),
                    TileKind::OtherBucket {
                        parent_dir,
                        item_count,
                        total_bytes,
                    } => Some(HoverInfo::OtherBucket {
                        parent_path: tree.full_path_string(parent_dir),
                        item_count,
                        total_bytes,
                    }),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        tree: &ScanTree,
        treemap_root: u32,
        selected_node: Option<u32>,
        size_mode: SizeMode,
        tree_revision: u64,
        highlight_ext_id: Option<u16>,
        show_headers: bool,
        deleted_overlay: &HashSet<u32>,
        palette: &Palette,
        dark_mode: bool,
        lang: Lang,
    ) -> TreemapEvent {
        let avail = ui.available_size();
        let size = Vec2::new(avail.x.max(120.0), avail.y.max(80.0));
        let (response, painter) = ui.allocate_painter(size, Sense::click_and_drag());
        let canvas = response.rect;

        // Crisp background frame
        painter.rect_filled(canvas, CornerRadius::same(3), palette.bg_panel);

        // Support Mouse4 (Back button) when hovering over the Treemap canvas
        if response.hovered() && ui.input(|i| i.pointer.button_clicked(PointerButton::Extra1)) {
            return TreemapEvent::NavigateBack;
        }

        // Rasterize at native HiDPI pixel resolution (capped at 2.0x / 3840x2160) for razor-sharp 3D cushions
        let ppp = ui.ctx().pixels_per_point().clamp(1.0, 2.0);
        let tex_w = (canvas.width() * ppp).round().clamp(16.0, 3840.0) as usize;
        let tex_h = (canvas.height() * ppp).round().clamp(16.0, 2160.0) as usize;

        let wanted_layout = LayoutKey {
            root_idx: treemap_root,
            tex_w,
            tex_h,
            ppp_centi: (ppp * 100.0).round() as u16,
            show_headers,
            size_mode,
            tree_revision,
        };

        let layout_changed = self.layout_key.as_ref() != Some(&wanted_layout);
        if layout_changed {
            self.leaves.clear();
            self.dir_outlines.clear();
            let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(tex_w as f32, tex_h as f32));
            layout_recursive(
                tree,
                treemap_root,
                bounds,
                size_mode,
                0,
                CushionSurface::default(),
                0.24,
                ppp,
                show_headers,
                None,
                deleted_overlay,
                &mut self.leaves,
                &mut self.dir_outlines,
            );
            self.tex_w = tex_w;
            self.tex_h = tex_h;
            self.layout_key = Some(wanted_layout.clone());
            self.shade_key = None;
        }

        let wanted_shade = ShadeKey {
            layout: wanted_layout,
            highlight_ext_id,
            dark_mode,
        };

        if self.shade_key.as_ref() != Some(&wanted_shade) {
            let bg = if dark_mode {
                Color32::from_rgb(13, 17, 24)
            } else {
                Color32::from_rgb(226, 232, 240)
            };
            let (pixels, hit_map) =
                rasterize_cushions(&self.leaves, tex_w, tex_h, highlight_ext_id, bg);
            self.hit_map = hit_map;
            let image = ColorImage::new([tex_w, tex_h], pixels);
            match &mut self.texture {
                Some(handle) => handle.set(image, TextureOptions::NEAREST),
                None => {
                    self.texture = Some(ui.ctx().load_texture(
                        "irontree_cushion_treemap",
                        image,
                        TextureOptions::NEAREST,
                    ));
                }
            }
            self.shade_key = Some(wanted_shade);
        }

        // Paint the GPU-cached 3D Van Wijk cushion texture in a single textured quad!
        if let Some(tex) = &self.texture {
            painter.image(
                tex.id(),
                canvas,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // Conversion helper: texture pixels -> logical screen coordinates
        let sx = canvas.width() / (self.tex_w.max(1) as f32);
        let sy = canvas.height() / (self.tex_h.max(1) as f32);
        let px_to_screen = |px0: u32, py0: u32, px1: u32, py1: u32| -> Rect {
            Rect::from_min_max(
                Pos2::new(
                    canvas.min.x + px0 as f32 * sx,
                    canvas.min.y + py0 as f32 * sy,
                ),
                Pos2::new(
                    canvas.min.x + px1 as f32 * sx,
                    canvas.min.y + py1 as f32 * sy,
                ),
            )
        };

        // Hit-test FIRST (innermost interactive folder headers first, then O(1) pixel hit_map)
        let hovered_target = response
            .hover_pos()
            .and_then(|pos| self.hit_test_target(canvas, pos, sx, sy));

        self.hovered_target = hovered_target;
        self.hovered_node = hovered_target.map(|t| match t {
            HoverTarget::DirHeader(di) => self.dir_outlines[di].dir_idx,
            HoverTarget::Leaf(li) => match self.leaves[li].kind {
                TileKind::Node(idx) => idx,
                TileKind::OtherBucket { parent_dir, .. } => parent_dir,
            },
        });

        // Paint crisp file labels on all readable tiles (`>= 44×18 pt`)
        for leaf in &self.leaves {
            let rect = px_to_screen(leaf.px0, leaf.py0, leaf.px1, leaf.py1);
            let w = rect.width();
            let h = rect.height();
            if w < 44.0 || h < 18.0 {
                continue;
            }
            let dimmed = highlight_ext_id.is_some_and(|hl| !leaf.is_file || leaf.ext_id != hl);
            if dimmed {
                continue;
            }
            let text_rect = rect.shrink2(Vec2::new(3.0, 2.0));
            if text_rect.width() <= 6.0 || text_rect.height() <= 8.0 {
                continue;
            }
            let clipped = painter.with_clip_rect(text_rect);
            let font_sz = if w >= 80.0 && h >= 32.0 { 11.0 } else { 10.0 };
            let char_w = if font_sz > 10.5 { 6.2 } else { 5.7 };
            let max_chars = ((text_rect.width() / char_w).floor() as usize).max(4);
            let label = match leaf.kind {
                TileKind::Node(idx) => {
                    let name = truncate_label(tree.node_name(idx), max_chars);
                    if h >= 30.0 {
                        format!("{}\n{}", name, format_bytes(tree.node_size(idx, size_mode)))
                    } else {
                        name
                    }
                }
                TileKind::OtherBucket {
                    item_count,
                    total_bytes,
                    ..
                } => {
                    if h >= 30.0 {
                        format!(
                            "+{} {}\n{}",
                            format_count(item_count as u64),
                            lang.t("items", "öğe"),
                            format_bytes(total_bytes)
                        )
                    } else {
                        format!("+{}", format_count(item_count as u64))
                    }
                }
            };
            let font = FontId::proportional(font_sz);
            clipped.text(
                Pos2::new(text_rect.min.x + 1.0, text_rect.min.y + 1.0),
                egui::Align2::LEFT_TOP,
                &label,
                font.clone(),
                Color32::from_rgba_unmultiplied(0, 0, 0, 220),
            );
            clipped.text(
                text_rect.min,
                egui::Align2::LEFT_TOP,
                &label,
                font,
                Color32::from_rgb(248, 250, 252),
            );
        }

        // Paint crisp directory frames & interactive header strips (SpaceSniffer / WizTree clarity!)
        for (i, d) in self.dir_outlines.iter().enumerate() {
            let drect = px_to_screen(d.px0, d.py0, d.px1, d.py1);
            let is_sel = selected_node == Some(d.dir_idx);
            let is_hov = hovered_target == Some(HoverTarget::DirHeader(i));

            if d.header_px > 0 {
                let hrect = px_to_screen(d.px0, d.py0, d.px1, d.py0 + d.header_px);
                let header_bg = if is_hov {
                    Color32::from_rgb(37, 99, 235)
                } else if is_sel {
                    Color32::from_rgb(30, 64, 175)
                } else if dark_mode {
                    match d.depth {
                        0 => Color32::from_rgb(24, 32, 46),
                        1 => Color32::from_rgb(20, 27, 40),
                        _ => Color32::from_rgb(17, 23, 35),
                    }
                } else {
                    match d.depth {
                        0 => Color32::from_rgb(220, 229, 240),
                        1 => Color32::from_rgb(232, 238, 246),
                        _ => Color32::from_rgb(240, 244, 249),
                    }
                };
                painter.rect_filled(hrect, CornerRadius::ZERO, header_bg);

                // Crisp divider line below header bar
                let div_col = if dark_mode {
                    Color32::from_rgba_unmultiplied(148, 163, 184, 75)
                } else {
                    Color32::from_rgba_unmultiplied(100, 116, 139, 95)
                };
                painter.line_segment(
                    [
                        Pos2::new(hrect.min.x, hrect.max.y),
                        Pos2::new(hrect.max.x, hrect.max.y),
                    ],
                    Stroke::new(0.8, div_col),
                );

                // Mini golden folder badge inside header
                let cy = hrect.center().y;
                let badge_col = if is_hov || is_sel {
                    Color32::from_rgb(253, 224, 71)
                } else {
                    palette.folder_gold
                };
                draw_mini_folder(&painter, Pos2::new(hrect.min.x + 7.5, cy), badge_col);

                // Folder name + size text
                let text_rect = Rect::from_min_max(
                    Pos2::new(hrect.min.x + 15.0, hrect.min.y),
                    Pos2::new((hrect.max.x - 3.0).max(hrect.min.x + 16.0), hrect.max.y),
                );
                let name = tree.node_name(d.dir_idx);
                let sz_str = format_bytes(tree.node_size(d.dir_idx, size_mode));
                let full_lbl = if text_rect.width() >= 92.0 {
                    format!("{}  ({})", name, sz_str)
                } else {
                    name.to_string()
                };
                let font_sz = match d.depth {
                    0 => 11.0,
                    1 => 10.2,
                    _ => 9.8,
                };
                let max_ch = ((text_rect.width() / (font_sz * 0.56)).floor() as usize).max(4);
                let text_col = if is_hov || is_sel || dark_mode {
                    Color32::from_rgb(241, 245, 249)
                } else {
                    Color32::from_rgb(15, 23, 42)
                };
                painter.with_clip_rect(text_rect).text(
                    Pos2::new(text_rect.min.x, cy),
                    egui::Align2::LEFT_CENTER,
                    truncate_label(&full_lbl, max_ch),
                    FontId::proportional(font_sz),
                    text_col,
                );
            }

            // Crisp folder boundary stroke separating macro clusters unmistakably
            let border_stroke = if is_hov {
                Stroke::new(2.0, Color32::from_rgb(250, 204, 21))
            } else if is_sel {
                Stroke::new(2.2, Color32::WHITE)
            } else if d.header_px > 0 {
                match d.depth {
                    0 => Stroke::new(
                        1.5,
                        if dark_mode {
                            Color32::from_rgba_unmultiplied(148, 163, 184, 155)
                        } else {
                            Color32::from_rgba_unmultiplied(71, 85, 105, 175)
                        },
                    ),
                    1 => Stroke::new(
                        1.0,
                        if dark_mode {
                            Color32::from_rgba_unmultiplied(120, 138, 165, 115)
                        } else {
                            Color32::from_rgba_unmultiplied(100, 116, 139, 130)
                        },
                    ),
                    _ => Stroke::new(0.8, Color32::from_rgba_unmultiplied(100, 116, 139, 90)),
                }
            } else if d.depth == 0 {
                Stroke::new(1.2, Color32::from_rgba_unmultiplied(148, 163, 184, 110))
            } else if d.depth == 1 {
                Stroke::new(0.8, Color32::from_rgba_unmultiplied(0, 0, 0, 120))
            } else {
                Stroke::NONE
            };

            if border_stroke != Stroke::NONE {
                painter.rect_stroke(drect, CornerRadius::ZERO, border_stroke, StrokeKind::Inside);
            }
        }

        // Highlight selected leaf tile (if selected_node wasn't one of the dir_outlines)
        if let Some(sel) = selected_node
            && !self.dir_outlines.iter().any(|d| d.dir_idx == sel)
        {
            for leaf in &self.leaves {
                if let TileKind::Node(idx) = leaf.kind
                    && idx == sel
                {
                    let r = px_to_screen(leaf.px0, leaf.py0, leaf.px1, leaf.py1);
                    painter.rect_stroke(
                        r,
                        CornerRadius::ZERO,
                        Stroke::new(2.2, Color32::WHITE),
                        StrokeKind::Inside,
                    );
                    break;
                }
            }
        }

        // Hover outlines, floating enclosing-folder pill, & tooltip (suppressed while right-click menu is open!)
        let menu_open = response.context_menu_opened();
        let root_sz = tree.node_size(treemap_root, size_mode).max(1);
        match hovered_target {
            Some(HoverTarget::DirHeader(di)) => {
                let d = &self.dir_outlines[di];
                let drect = px_to_screen(d.px0, d.py0, d.px1, d.py1);
                painter.rect_stroke(
                    drect,
                    CornerRadius::ZERO,
                    Stroke::new(2.0, Color32::from_rgb(250, 204, 21)),
                    StrokeKind::Inside,
                );
                if !menu_open {
                    show_node_tooltip(&response, tree, d.dir_idx, root_sz, size_mode, lang);
                }
            }
            Some(HoverTarget::Leaf(li)) => {
                let leaf = &self.leaves[li];
                if let Some((enc_dir_idx, [dx0, dy0, dx1, dy1], has_hdr)) = leaf.enclosing_dir {
                    let drect = px_to_screen(dx0, dy0, dx1, dy1);
                    painter.rect_stroke(
                        drect,
                        CornerRadius::ZERO,
                        Stroke::new(1.5, Color32::from_rgba_unmultiplied(125, 211, 252, 215)),
                        StrokeKind::Inside,
                    );
                    // Floating mini folder badge when hovering inside an unheaded deep folder!
                    if !has_hdr && drect.width() >= 48.0 && drect.height() >= 20.0 {
                        let dname = tree.node_name(enc_dir_idx);
                        let badge_txt = format!(
                            "{} ({})",
                            truncate_label(dname, 22),
                            format_bytes(tree.node_size(enc_dir_idx, size_mode))
                        );
                        let pill_w = ((badge_txt.len() as f32) * 5.8 + 12.0).min(drect.width());
                        let pill = Rect::from_min_size(drect.min, Vec2::new(pill_w, 15.0));
                        painter.rect_filled(
                            pill,
                            CornerRadius::same(2),
                            Color32::from_rgba_unmultiplied(15, 23, 42, 225),
                        );
                        painter.rect_stroke(
                            pill,
                            CornerRadius::same(2),
                            Stroke::new(0.8, Color32::from_rgb(56, 189, 248)),
                            StrokeKind::Inside,
                        );
                        painter
                            .with_clip_rect(pill.shrink2(Vec2::new(4.0, 0.0)))
                            .text(
                                Pos2::new(pill.min.x + 4.0, pill.center().y),
                                egui::Align2::LEFT_CENTER,
                                badge_txt,
                                FontId::proportional(9.8),
                                Color32::from_rgb(224, 242, 254),
                            );
                    }
                }
                let lrect = px_to_screen(leaf.px0, leaf.py0, leaf.px1, leaf.py1);
                painter.rect_stroke(
                    lrect,
                    CornerRadius::ZERO,
                    Stroke::new(2.0, Color32::from_rgb(250, 204, 21)),
                    StrokeKind::Inside,
                );

                if !menu_open {
                    match leaf.kind {
                        TileKind::Node(node_idx) => {
                            show_node_tooltip(&response, tree, node_idx, root_sz, size_mode, lang);
                        }
                        TileKind::OtherBucket {
                            parent_dir,
                            item_count,
                            total_bytes,
                        } => {
                            let pct = (total_bytes as f64 / root_sz as f64) * 100.0;
                            let parent_path = tree.full_path_string(parent_dir);
                            response.clone().on_hover_ui_at_pointer(|ui| {
                                ui.set_max_width(440.0);
                                ui.strong(format!(
                                    "{} {} {}",
                                    format_count(item_count as u64),
                                    lang.t("smaller items in", "küçük öğe —"),
                                    tree.node_name(parent_dir)
                                ));
                                ui.small(parent_path);
                                ui.separator();
                                ui.label(format!(
                                    "{}: {} ({:.2}% {})",
                                    lang.t("Combined size", "Toplam boyut"),
                                    format_bytes(total_bytes),
                                    pct,
                                    lang.t("of view", "görünüm")
                                ));
                                ui.small(lang.t(
                                    "Double-click to zoom into parent folder.",
                                    "Üst klasöre yakınlaşmak için çift tıklayın.",
                                ));
                            });
                        }
                    }
                }
            }
            None => {}
        }

        // Subtle outer border around the entire treemap canvas
        painter.rect_stroke(
            canvas,
            CornerRadius::ZERO,
            Stroke::new(1.0, palette.border_subtle),
            StrokeKind::Inside,
        );

        // Mouse interactions (Click -> Select & reveal in Tree, Double-click -> Drill into folder, Right-click -> Context menu)
        let mut event = TreemapEvent::None;
        let active_node: Option<(u32, bool)> = hovered_target.map(|t| match t {
            HoverTarget::DirHeader(di) => (self.dir_outlines[di].dir_idx, false),
            HoverTarget::Leaf(li) => match self.leaves[li].kind {
                TileKind::Node(idx) => (idx, false),
                TileKind::OtherBucket { parent_dir, .. } => (parent_dir, true),
            },
        });

        // Capture the exact right-clicked node BEFORE the popup overlays the canvas!
        if response.secondary_clicked() {
            let click_target = response
                .interact_pointer_pos()
                .and_then(|pos| self.hit_test_target(canvas, pos, sx, sy))
                .or(hovered_target);
            self.context_menu_node = click_target.map(|t| match t {
                HoverTarget::DirHeader(di) => self.dir_outlines[di].dir_idx,
                HoverTarget::Leaf(li) => match self.leaves[li].kind {
                    TileKind::Node(idx) => idx,
                    TileKind::OtherBucket { parent_dir, .. } => parent_dir,
                },
            });
        }

        if let Some((node_idx, is_bucket)) = active_node {
            if response.double_clicked() {
                let target = if is_bucket || tree.nodes[node_idx as usize].flags.is_dir() {
                    node_idx
                } else {
                    tree.nodes[node_idx as usize].parent
                };
                if target != NO_NODE {
                    event = TreemapEvent::DrillInto(target);
                }
            } else if response.clicked() {
                event = TreemapEvent::Select(node_idx);
            }
        }

        // Unconditionally attach context menu so clicks inside the popup remain active
        // even after the cursor leaves the underlying Treemap canvas!
        if let Some(node_idx) = self.context_menu_node
            && (node_idx as usize) < tree.nodes.len()
        {
            response.context_menu(|ui| {
                ui.label(egui::RichText::new(tree.node_name(node_idx)).strong());
                ui.separator();
                let is_dir = tree.nodes[node_idx as usize].flags.is_dir();
                if is_dir
                    && ui
                        .button(lang.t("Drill into folder", "Klasöre İn"))
                        .clicked()
                {
                    event = TreemapEvent::DrillInto(node_idx);
                    ui.close();
                } else if !is_dir {
                    let parent = tree.nodes[node_idx as usize].parent;
                    if parent != NO_NODE
                        && parent != treemap_root
                        && ui
                            .button(lang.t("Drill into parent folder", "Üst Klasöre İn"))
                            .clicked()
                    {
                        event = TreemapEvent::DrillInto(parent);
                        ui.close();
                    }
                }
                if is_dir
                    && !(node_idx == tree.root_index && tree.is_multi_root())
                    && ui
                        .button(lang.t("Rescan This Folder", "Bu Klasörü Yeniden Tara"))
                        .clicked()
                {
                    event = TreemapEvent::RescanFolder(node_idx);
                    ui.close();
                }
                let is_virtual_root = node_idx == tree.root_index && tree.is_multi_root();
                let is_multi_drive_root =
                    tree.is_multi_root() && tree.nodes[node_idx as usize].parent == tree.root_index;
                if !is_virtual_root {
                    if ui.button(lang.t("Open", "Aç")).clicked() {
                        event = TreemapEvent::Open(node_idx);
                        ui.close();
                    }
                    if ui
                        .button(lang.t("Reveal in File Manager", "Klasörde Göster"))
                        .clicked()
                    {
                        event = TreemapEvent::Reveal(node_idx);
                        ui.close();
                    }
                    if ui
                        .button(lang.t("Open Terminal Here", "Burada Terminal Aç"))
                        .clicked()
                    {
                        event = TreemapEvent::OpenTerminal(node_idx);
                        ui.close();
                    }
                    if ui
                        .button(lang.t("Copy Full Path", "Tam Yolu Kopyala"))
                        .clicked()
                    {
                        event = TreemapEvent::CopyPath(node_idx);
                        ui.close();
                    }
                    if ui.button(lang.t("Properties", "Özellikler")).clicked() {
                        event = TreemapEvent::Properties(node_idx);
                        ui.close();
                    }
                }
                if node_idx != tree.root_index && !is_multi_drive_root {
                    ui.separator();
                    if ui
                        .button(lang.t("Move to Recycle Bin...", "Çöp Kutusuna Taşı..."))
                        .clicked()
                    {
                        event = TreemapEvent::RequestDelete(node_idx);
                        ui.close();
                    }
                }
            });
        }

        event
    }

    #[inline]
    fn hit_test_target(&self, canvas: Rect, pos: Pos2, sx: f32, sy: f32) -> Option<HoverTarget> {
        if !canvas.contains(pos) || self.tex_w == 0 || self.tex_h == 0 {
            return None;
        }
        // Check innermost folder headers first
        for (i, d) in self.dir_outlines.iter().enumerate().rev() {
            if d.header_px == 0 {
                continue;
            }
            let hrect = Rect::from_min_max(
                Pos2::new(
                    canvas.min.x + d.px0 as f32 * sx,
                    canvas.min.y + d.py0 as f32 * sy,
                ),
                Pos2::new(
                    canvas.min.x + d.px1 as f32 * sx,
                    canvas.min.y + (d.py0 + d.header_px) as f32 * sy,
                ),
            );
            if hrect.contains(pos) {
                return Some(HoverTarget::DirHeader(i));
            }
        }
        // O(1) pixel hit-map lookup for cushion leaves
        let rel_x = ((pos.x - canvas.min.x) / canvas.width()).clamp(0.0, 0.99999);
        let rel_y = ((pos.y - canvas.min.y) / canvas.height()).clamp(0.0, 0.99999);
        let px = (rel_x * self.tex_w as f32) as usize;
        let py = (rel_y * self.tex_h as f32) as usize;
        let flat = py * self.tex_w + px;
        let lid = *self.hit_map.get(flat)?;
        if lid != NO_LEAF && (lid as usize) < self.leaves.len() {
            Some(HoverTarget::Leaf(lid as usize))
        } else {
            None
        }
    }
}

/// Draws a tiny crisp folder glyph inside Treemap directory headers.
fn draw_mini_folder(painter: &egui::Painter, center: Pos2, color: Color32) {
    let left = center.x - 4.5;
    let top = center.y - 3.5;
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, top), Vec2::new(4.2, 2.0)),
        CornerRadius {
            nw: 1,
            ne: 1,
            sw: 0,
            se: 0,
        },
        color,
    );
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, top + 1.5), Vec2::new(9.0, 5.5)),
        CornerRadius::same(1),
        color,
    );
}

/// Parallel Rayon pixel rasterizer for Van Wijk & van de Wetering (1999) 3D Cushion Treemaps.
/// Uses authentic luminous Lambertian shading while simultaneously populating an `O(1)` hit-map.
fn rasterize_cushions(
    leaves: &[CushionLeaf],
    width: usize,
    height: usize,
    highlight_ext_id: Option<u16>,
    bg: Color32,
) -> (Vec<Color32>, Vec<u32>) {
    let total_px = width * height;
    let mut pixels = vec![bg; total_px];
    let mut hit_map = vec![NO_LEAF; total_px];

    if leaves.is_empty() || width == 0 || height == 0 {
        return (pixels, hit_map);
    }

    // Balanced frontal-upper-left Van Wijk studio light (keeps every cushion vibrant & legible)
    let (lx_raw, ly_raw, lz_raw) = (-0.26_f32, -0.30_f32, 0.92_f32);
    let l_len = (lx_raw * lx_raw + ly_raw * ly_raw + lz_raw * lz_raw).sqrt();
    let lx = lx_raw / l_len;
    let ly = ly_raw / l_len;
    let lz = lz_raw / l_len;

    const IA: f32 = 0.28;
    const IS: f32 = 0.74;
    const STRIPE_H: usize = 32;
    let stripe_px = STRIPE_H * width;

    pixels
        .par_chunks_mut(stripe_px)
        .zip(hit_map.par_chunks_mut(stripe_px))
        .enumerate()
        .for_each(|(stripe_idx, (px_stripe, hit_stripe))| {
            let sy0 = (stripe_idx * STRIPE_H) as u32;
            let stripe_rows = (px_stripe.len() / width) as u32;
            let sy1 = sy0 + stripe_rows;

            for (leaf_idx, leaf) in leaves.iter().enumerate() {
                if leaf.py1 <= sy0 || leaf.py0 >= sy1 {
                    continue;
                }
                let y_start = leaf.py0.max(sy0);
                let y_end = leaf.py1.min(sy1);
                let x_start = leaf.px0.min(width as u32);
                let x_end = leaf.px1.min(width as u32);
                if x_start >= x_end || y_start >= y_end {
                    continue;
                }

                let tile_w = leaf.px1.saturating_sub(leaf.px0);
                let tile_h = leaf.py1.saturating_sub(leaf.py0);
                let draw_seam = tile_w >= 3 && tile_h >= 3;

                let (base_r, base_g, base_b, lift) = match highlight_ext_id {
                    Some(hl) => {
                        if leaf.is_file && leaf.ext_id == hl {
                            (
                                (leaf.base_color.r() as f32 * 1.14).min(255.0),
                                (leaf.base_color.g() as f32 * 1.14).min(255.0),
                                (leaf.base_color.b() as f32 * 1.14).min(255.0),
                                18.0_f32,
                            )
                        } else {
                            let lum = leaf.base_color.r() as f32 * 0.299
                                + leaf.base_color.g() as f32 * 0.587
                                + leaf.base_color.b() as f32 * 0.114;
                            let muted = (lum * 0.24 + 14.0).min(78.0);
                            (muted * 0.94, muted * 0.97, muted * 1.06, 0.0_f32)
                        }
                    }
                    None => (
                        leaf.base_color.r() as f32,
                        leaf.base_color.g() as f32,
                        leaf.base_color.b() as f32,
                        10.0_f32,
                    ),
                };

                let surf = leaf.surface;
                let lid = leaf_idx as u32;
                let last_x = leaf.px1.saturating_sub(1);
                let last_y = leaf.py1.saturating_sub(1);

                for y in y_start..y_end {
                    let yf = y as f32 + 0.5;
                    let ny = -(2.0 * surf.ay * yf + surf.by);
                    let ny_sq_plus_1 = ny * ny + 1.0;
                    let ny_ly_plus_lz = ny * ly + lz;
                    let is_bottom_seam = draw_seam && y == last_y;

                    let row_off = (y - sy0) as usize * width;
                    for x in x_start..x_end {
                        let xf = x as f32 + 0.5;
                        let nx = -(2.0 * surf.ax * xf + surf.bx);
                        let inv_len = 1.0 / (nx * nx + ny_sq_plus_1).sqrt();

                        let ndotl = ((nx * lx + ny_ly_plus_lz) * inv_len).max(0.0);
                        let mut intensity = (IA + IS * ndotl).clamp(0.24, 1.08);

                        if is_bottom_seam || (draw_seam && x == last_x) {
                            intensity *= 0.70;
                        }

                        let satin = ndotl * ndotl * ndotl * lift;

                        let r = (base_r * intensity + satin).clamp(0.0, 255.0) as u8;
                        let g = (base_g * intensity + satin).clamp(0.0, 255.0) as u8;
                        let b = (base_b * intensity + satin).clamp(0.0, 255.0) as u8;

                        let idx = row_off + x as usize;
                        px_stripe[idx] = Color32::from_rgb(r, g, b);
                        hit_stripe[idx] = lid;
                    }
                }
            }
        });

    (pixels, hit_map)
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let prefix: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        let trimmed: String = prefix.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", trimmed)
    } else {
        prefix
    }
}

fn show_node_tooltip(
    response: &egui::Response,
    tree: &ScanTree,
    node_idx: u32,
    root_sz: u64,
    size_mode: SizeMode,
    lang: Lang,
) {
    let node = &tree.nodes[node_idx as usize];
    let pct = (tree.node_size(node_idx, size_mode) as f64 / root_sz as f64) * 100.0;
    let full_path = tree.full_path_string(node_idx);

    response.clone().on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(480.0);
        ui.strong(tree.node_name(node_idx));
        ui.small(full_path);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(format!(
                "{}: {}",
                lang.t("Allocated", "Diskte"),
                format_bytes(node.allocated_size)
            ));
            ui.separator();
            ui.label(format!(
                "{}: {}",
                lang.t("Logical", "Mantıksal"),
                format_bytes(node.logical_size)
            ));
            ui.separator();
            ui.label(format!("{:.2}% {}", pct, lang.t("of view", "görünüm")));
        });
        if node.flags.is_dir() {
            ui.small(format!(
                "{} {}, {} {}  |  {}: {}",
                format_count(node.file_count as u64),
                lang.t("files", "dosya"),
                format_count(node.dir_count as u64),
                lang.t("folders", "klasör"),
                lang.t("Modified", "Değiştirilme"),
                format_timestamp(node.modified_unix)
            ));
        } else {
            let mut badges = Vec::new();
            if node.flags.contains(NodeFlags::IS_COMPRESSED) {
                badges.push(lang.t("Compressed", "Sıkıştırılmış"));
            }
            if node.flags.contains(NodeFlags::IS_SPARSE) {
                badges.push(lang.t("Sparse", "Seyrek"));
            }
            if node.hardlink_count > 1 {
                badges.push("Hardlink");
            }
            if node.flags.contains(NodeFlags::HAS_ADS) {
                badges.push("ADS");
            }
            if node.flags.is_cloud_only() {
                badges.push(lang.t("Cloud-Only", "Bulut"));
            }
            let extra = if badges.is_empty() {
                String::new()
            } else {
                format!("  |  [{}]", badges.join(", "))
            };
            ui.small(format!(
                "{}: {}{}",
                lang.t("Modified", "Değiştirilme"),
                format_timestamp(node.modified_unix),
                extra
            ));
        }
    });
}

/// Deep recursive Squarified Cushion Treemap layout down to individual files (`MAX_DEPTH = 10`).
/// When `show_headers` is enabled, major directories (`depth 0..=2` when spacious) reserve crisp
/// non-overlapping top header bars so macro folder boundaries (`Users`, `Windows`, `System32`,
/// `Program Files`, etc.) are immediately legible at a glance.
#[allow(clippy::too_many_arguments)]
fn layout_recursive(
    tree: &ScanTree,
    dir_idx: u32,
    bounds: Rect,
    mode: SizeMode,
    depth: u8,
    surface: CushionSurface,
    height: f32,
    ppp: f32,
    show_headers: bool,
    enclosing_dir: Option<(u32, [u32; 4], bool)>,
    deleted_overlay: &HashSet<u32>,
    out_leaves: &mut Vec<CushionLeaf>,
    out_dirs: &mut Vec<DirOutline>,
) {
    const MAX_DEPTH: u8 = 10;
    const SCALE_FACTOR: f32 = 0.72;
    const MAX_CHILDREN_PER_LEVEL: usize = 8000;

    if bounds.width() < 1.5 || bounds.height() < 1.5 {
        return;
    }

    let children = tree.children_of(dir_idx);
    if children.is_empty() {
        return;
    }

    let mut ranked: Vec<(u32, u64)> = Vec::with_capacity(children.len());
    let mut total_bytes = 0u64;
    for &ch in children {
        let n = &tree.nodes[ch as usize];
        if n.flags.is_deleted() || deleted_overlay.contains(&ch) {
            continue;
        }
        let sz = tree.node_size(ch, mode);
        if sz > 0 {
            ranked.push((ch, sz));
            total_bytes = total_bytes.saturating_add(sz);
        }
    }

    if ranked.is_empty() || total_bytes == 0 {
        return;
    }

    if mode != SizeMode::Allocated {
        ranked.sort_unstable_by_key(|&(_, sz)| std::cmp::Reverse(sz));
    }

    let total_px_area = (bounds.width() as f64) * (bounds.height() as f64);
    let min_item_bytes = ((total_bytes as f64) * (1.8 / total_px_area.max(1.0))) as u64;

    let mut items: Vec<(u32, f64)> =
        Vec::with_capacity(ranked.len().min(MAX_CHILDREN_PER_LEVEL + 1));
    let mut tail_bytes = 0u64;
    let mut tail_count = 0usize;
    let mut tail_sample_node: Option<u32> = None;

    for (i, &(ch, sz)) in ranked.iter().enumerate() {
        if i < MAX_CHILDREN_PER_LEVEL && (sz >= min_item_bytes || i < 4) {
            items.push((ch, sz as f64));
        } else {
            if tail_sample_node.is_none() {
                tail_sample_node = Some(ch);
            }
            tail_bytes = tail_bytes.saturating_add(sz);
            tail_count += 1;
        }
    }

    if tail_count > 0 && tail_bytes > 0 {
        items.push((NO_NODE, tail_bytes as f64));
    }

    let laid_out = squarify(&items, bounds);

    for (child_idx, rect) in laid_out {
        let px0 = rect.min.x.round().max(0.0) as u32;
        let py0 = rect.min.y.round().max(0.0) as u32;
        let px1 = rect.max.x.round().max(0.0) as u32;
        let py1 = rect.max.y.round().max(0.0) as u32;
        if px1 <= px0 || py1 <= py0 {
            continue;
        }

        let child_surface =
            surface.with_ridge(rect.min.x, rect.max.x, rect.min.y, rect.max.y, height);

        if child_idx == NO_NODE {
            let bucket_col = tail_sample_node
                .map(|sidx| {
                    let c = if tree.nodes[sidx as usize].flags.is_dir() {
                        Color32::from_rgb(92, 118, 156)
                    } else {
                        color_for_ext(tree.node_ext(sidx))
                    };
                    Color32::from_rgb(
                        ((c.r() as f32) * 0.74).clamp(48.0, 210.0) as u8,
                        ((c.g() as f32) * 0.74).clamp(48.0, 210.0) as u8,
                        ((c.b() as f32) * 0.74).clamp(56.0, 220.0) as u8,
                    )
                })
                .unwrap_or(Color32::from_rgb(94, 114, 146));
            out_leaves.push(CushionLeaf {
                kind: TileKind::OtherBucket {
                    parent_dir: dir_idx,
                    item_count: tail_count,
                    total_bytes: tail_bytes,
                },
                px0,
                py0,
                px1,
                py1,
                surface: child_surface,
                base_color: bucket_col,
                ext_id: u16::MAX,
                is_file: false,
                enclosing_dir,
            });
            continue;
        }

        let node = &tree.nodes[child_idx as usize];
        let pw = px1 - px0;
        let ph = py1 - py0;

        if node.flags.is_dir() && depth < MAX_DEPTH && pw >= 3 && ph >= 3 && node.children_len > 0 {
            let w_pt = rect.width() / ppp;
            let h_pt = rect.height() / ppp;

            let (header_pt, pad_pt) = if show_headers {
                match depth {
                    0 if w_pt >= 68.0 && h_pt >= 38.0 => (17.0, 1.5),
                    1 if w_pt >= 96.0 && h_pt >= 54.0 => (14.5, 1.0),
                    2 if w_pt >= 135.0 && h_pt >= 74.0 => (13.5, 1.0),
                    _ => (0.0, 0.0),
                }
            } else {
                (0.0, 0.0)
            };

            let header_px = (header_pt * ppp).round() as u32;
            let pad_px = (pad_pt * ppp).round();
            let has_header = header_px > 0 && ph > header_px + 4;

            if has_header || (depth <= 3 && pw >= 14 && ph >= 14) {
                out_dirs.push(DirOutline {
                    dir_idx: child_idx,
                    px0,
                    py0,
                    px1,
                    py1,
                    depth,
                    header_px: if has_header { header_px } else { 0 },
                });
            }

            let inner_rect = if has_header {
                Rect::from_min_max(
                    Pos2::new(
                        (rect.min.x + pad_px).min(rect.max.x - 1.0),
                        (rect.min.y + header_px as f32).min(rect.max.y - 1.0),
                    ),
                    Pos2::new(
                        (rect.max.x - pad_px).max(rect.min.x + 1.0),
                        (rect.max.y - pad_px).max(rect.min.y + 1.0),
                    ),
                )
            } else {
                rect
            };

            // Reset cushion ridge cleanly inside headed folder boxes so each framed folder
            // has crisp local 3D pillow relief without dark outer-parent slope distortion!
            let inner_surface = if has_header {
                CushionSurface::default().with_ridge(
                    inner_rect.min.x,
                    inner_rect.max.x,
                    inner_rect.min.y,
                    inner_rect.max.y,
                    height * 0.85,
                )
            } else {
                child_surface
            };

            let next_enclosing = Some((child_idx, [px0, py0, px1, py1], has_header));
            let before = out_leaves.len();
            layout_recursive(
                tree,
                child_idx,
                inner_rect,
                mode,
                depth + 1,
                inner_surface,
                height * SCALE_FACTOR,
                ppp,
                show_headers,
                next_enclosing,
                deleted_overlay,
                out_leaves,
                out_dirs,
            );
            if out_leaves.len() == before {
                out_leaves.push(CushionLeaf {
                    kind: TileKind::Node(child_idx),
                    px0,
                    py0,
                    px1,
                    py1,
                    surface: child_surface,
                    base_color: Color32::from_rgb(92, 108, 132),
                    ext_id: u16::MAX,
                    is_file: false,
                    enclosing_dir,
                });
            }
        } else {
            let is_dir = node.flags.is_dir();
            let base_color = if is_dir {
                Color32::from_rgb(92, 108, 132)
            } else {
                color_for_ext(tree.node_ext(child_idx))
            };
            out_leaves.push(CushionLeaf {
                kind: TileKind::Node(child_idx),
                px0,
                py0,
                px1,
                py1,
                surface: child_surface,
                base_color,
                ext_id: if is_dir { u16::MAX } else { node.ext_id },
                is_file: !is_dir,
                enclosing_dir,
            });
        }
    }
}

/// Bruls–Huizing–van Wijk Squarified Treemap layout algorithm.
fn squarify(items: &[(u32, f64)], bounds: Rect) -> Vec<(u32, Rect)> {
    let mut result = Vec::with_capacity(items.len());
    let total_val: f64 = items.iter().map(|(_, v)| *v).sum();
    if total_val <= 0.0 {
        return result;
    }

    let total_area = (bounds.width() as f64) * (bounds.height() as f64);
    let scale = total_area / total_val;
    let areas: Vec<(u32, f64)> = items.iter().map(|&(id, v)| (id, v * scale)).collect();

    let mut rem = bounds;
    let mut idx = 0usize;

    while idx < areas.len() && rem.width() > 0.5 && rem.height() > 0.5 {
        let short_side = (rem.width().min(rem.height()) as f64).max(1.0);
        let mut row: Vec<(u32, f64)> = Vec::new();
        let mut row_sum = 0.0f64;

        row.push(areas[idx]);
        row_sum += areas[idx].1;
        idx += 1;

        while idx < areas.len() {
            let next = areas[idx];
            let cur_worst = worst_aspect(&row, row_sum, short_side);
            row.push(next);
            let new_sum = row_sum + next.1;
            let new_worst = worst_aspect(&row, new_sum, short_side);
            if new_worst <= cur_worst {
                row_sum = new_sum;
                idx += 1;
            } else {
                row.pop();
                break;
            }
        }

        let horizontal = rem.width() >= rem.height();
        if horizontal {
            let strip_w = ((row_sum / (rem.height() as f64)) as f32).min(rem.width());
            let mut y = rem.min.y;
            for (id, a) in row {
                let h = if strip_w > 0.0 {
                    ((a / (strip_w as f64)) as f32).min(rem.max.y - y)
                } else {
                    0.0
                };
                if h > 0.2 && strip_w > 0.2 {
                    result.push((
                        id,
                        Rect::from_min_max(
                            Pos2::new(rem.min.x, y),
                            Pos2::new(rem.min.x + strip_w, y + h),
                        ),
                    ));
                }
                y += h;
            }
            rem.min.x += strip_w;
        } else {
            let strip_h = ((row_sum / (rem.width() as f64)) as f32).min(rem.height());
            let mut x = rem.min.x;
            for (id, a) in row {
                let w = if strip_h > 0.0 {
                    ((a / (strip_h as f64)) as f32).min(rem.max.x - x)
                } else {
                    0.0
                };
                if w > 0.2 && strip_h > 0.2 {
                    result.push((
                        id,
                        Rect::from_min_max(
                            Pos2::new(x, rem.min.y),
                            Pos2::new(x + w, rem.min.y + strip_h),
                        ),
                    ));
                }
                x += w;
            }
            rem.min.y += strip_h;
        }
    }

    result
}

#[inline]
fn worst_aspect(row: &[(u32, f64)], sum: f64, short_side: f64) -> f64 {
    if row.is_empty() || sum <= 0.0 || short_side <= 0.0 {
        return f64::INFINITY;
    }
    let mut min_a = f64::INFINITY;
    let mut max_a = 0.0f64;
    for &(_, a) in row {
        if a > 0.0 {
            if a < min_a {
                min_a = a;
            }
            if a > max_a {
                max_a = a;
            }
        }
    }
    if min_a <= 0.0 || !min_a.is_finite() {
        return f64::INFINITY;
    }
    let s2 = sum * sum;
    let w2 = short_side * short_side;
    ((w2 * max_a) / s2).max(s2 / (w2 * min_a))
}

/// Renders a high-resolution (e.g. `2560 × 1440`) 3D Van Wijk Cushion Treemap directly to a PNG
/// file on a background thread using Rayon + the `png` encoder.
#[allow(clippy::too_many_arguments)]
pub fn export_treemap_png(
    tree: &ScanTree,
    root_idx: u32,
    size_mode: SizeMode,
    highlight_ext_id: Option<u16>,
    dark_mode: bool,
    width: usize,
    height: usize,
    out_path: &Path,
) -> Result<(), String> {
    let mut leaves = Vec::new();
    let mut dirs = Vec::new();
    let empty_del = HashSet::new();
    let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(width as f32, height as f32));

    layout_recursive(
        tree,
        root_idx,
        bounds,
        size_mode,
        0,
        CushionSurface::default(),
        0.24,
        1.0,
        false,
        None,
        &empty_del,
        &mut leaves,
        &mut dirs,
    );

    let bg = if dark_mode {
        Color32::from_rgb(13, 17, 24)
    } else {
        Color32::from_rgb(226, 232, 240)
    };
    let (mut pixels, _) = rasterize_cushions(&leaves, width, height, highlight_ext_id, bg);

    // Paint subtle crisp 2px borders around top-level directories directly into the PNG raster
    let border_col = Color32::from_rgb(18, 24, 36);
    for d in &dirs {
        if d.depth > 1 {
            continue;
        }
        let x0 = (d.px0 as usize).min(width.saturating_sub(1));
        let x1 = (d.px1 as usize).min(width.saturating_sub(1));
        let y0 = (d.py0 as usize).min(height.saturating_sub(1));
        let y1 = (d.py1 as usize).min(height.saturating_sub(1));
        for x in x0..=x1 {
            pixels[y0 * width + x] = border_col;
            pixels[y1 * width + x] = border_col;
        }
        for y in y0..=y1 {
            pixels[y * width + x0] = border_col;
            pixels[y * width + x1] = border_col;
        }
    }

    let mut rgba = Vec::with_capacity(width * height * 4);
    for px in pixels {
        rgba.push(px.r());
        rgba.push(px.g());
        rgba.push(px.b());
        rgba.push(255);
    }

    let file = std::fs::File::create(out_path)
        .map_err(|e| format!("Failed to create PNG {}: {}", out_path.display(), e))?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("PNG header error: {}", e))?;
    writer
        .write_image_data(&rgba)
        .map_err(|e| format!("PNG write error: {}", e))?;
    Ok(())
}
