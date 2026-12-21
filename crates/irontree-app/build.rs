#[cfg(windows)]
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico_path = out_dir.join("irontree.ico");
    let ico_bytes = generate_irontree_ico();
    std::fs::write(&ico_path, &ico_bytes).expect("write irontree.ico");

    // Also mirror into repo `assets/irontree.ico` for GitHub / packaging convenience
    let repo_assets = std::path::Path::new("../../assets");
    if std::fs::create_dir_all(repo_assets).is_ok() {
        let repo_ico = repo_assets.join("irontree.ico");
        if !repo_ico.exists() {
            let _ = std::fs::write(&repo_ico, &ico_bytes);
        }
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico_path.to_str().unwrap());
    res.set("ProductName", "IronTree");
    res.set(
        "FileDescription",
        "IronTree — Fast Open-Source Rust Disk Space Analyzer",
    );
    res.set("OriginalFilename", "irontree.exe");
    res.set("InternalName", "irontree");
    res.set("LegalCopyright", "MIT License — Open Source");
    res.compile()
        .expect("Failed to compile Windows PE icon & version resource");
}

#[cfg(not(windows))]
fn main() {}

/// Generates a crisp multi-resolution (16, 32, 48, 64, 128 px) 32-bit BGRA Windows `.ico`
/// featuring the IronTree 4-tile 3D cushion treemap emblem — zero external image tools required!
#[cfg(windows)]
fn generate_irontree_ico() -> Vec<u8> {
    let sizes: &[usize] = &[16, 32, 48, 64, 128];
    let mut frames: Vec<(usize, Vec<u8>)> = Vec::with_capacity(sizes.len());

    for &sz in sizes {
        frames.push((sz, encode_bmp_icon_frame(sz)));
    }

    let count = frames.len() as u16;
    let mut out = Vec::new();
    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // Type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes()); // Image count

    let header_end = 6 + (frames.len() * 16);
    let mut offset = header_end as u32;

    // ICONDIRENTRY table (16 bytes each)
    for (sz, data) in &frames {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim); // Width
        out.push(dim); // Height
        out.push(0); // Palette colors
        out.push(0); // Reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // Color planes
        out.extend_from_slice(&32u16.to_le_bytes()); // Bits per pixel
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // Byte size
        out.extend_from_slice(&offset.to_le_bytes()); // Offset
        offset += data.len() as u32;
    }

    for (_, data) in frames {
        out.extend_from_slice(&data);
    }
    out
}

#[cfg(windows)]
fn encode_bmp_icon_frame(size: usize) -> Vec<u8> {
    let rgba = render_emblem_rgba(size);
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_size = and_row_bytes * size;
    let xor_size = size * size * 4;

    let mut bmp = Vec::with_capacity(40 + xor_size + and_size);
    // BITMAPINFOHEADER (40 bytes) — biHeight is 2*size for XOR + AND masks in ICO format!
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(size as i32).to_le_bytes());
    bmp.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes()); // Planes
    bmp.extend_from_slice(&32u16.to_le_bytes()); // BitCount
    bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    bmp.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes());
    bmp.extend_from_slice(&0i32.to_le_bytes());
    bmp.extend_from_slice(&0i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());

    // XOR mask: bottom-up BGRA pixels
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = (y * size + x) * 4;
            bmp.push(rgba[idx + 2]); // B
            bmp.push(rgba[idx + 1]); // G
            bmp.push(rgba[idx]); // R
            bmp.push(rgba[idx + 3]); // A
        }
    }

    // AND mask (1-bit transparency fallback; alpha channel drives transparency on modern Windows)
    for y in (0..size).rev() {
        for byte_i in 0..and_row_bytes {
            let mut bits = 0u8;
            for bit in 0..8 {
                let x = byte_i * 8 + bit;
                if x < size {
                    let a = rgba[(y * size + x) * 4 + 3];
                    if a < 128 {
                        bits |= 1 << (7 - bit);
                    }
                }
            }
            bmp.push(bits);
        }
    }
    bmp
}

/// Renders the IronTree 4-tile 3D cushioned treemap emblem into RGBA at arbitrary `size × size`.
#[cfg(windows)]
fn render_emblem_rgba(size: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; size * size * 4];
    let s = size as f32;
    let rad = s * 0.18;
    let border = (s * 0.055).max(1.0);

    // 1. Rounded dark slate card + crisp sky-blue frame
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = (rad - fx).max(0.0).max(fx - (s - rad));
            let dy = (rad - fy).max(0.0).max(fy - (s - rad));
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > rad {
                continue;
            }
            let edge_dist = (rad - dist).min(fx).min(s - fx).min(fy).min(s - fy);
            let idx = (y * size + x) * 4;
            if edge_dist <= border {
                rgba[idx] = 56;
                rgba[idx + 1] = 189;
                rgba[idx + 2] = 248;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 15;
                rgba[idx + 1] = 20;
                rgba[idx + 2] = 30;
                rgba[idx + 3] = 255;
            }
        }
    }

    // 2. Four 3D cushioned jewel treemap tiles inside
    let pad = s * 0.13;
    let gap = (s * 0.055).max(1.0);
    let inner = s - pad * 2.0;
    let lw = inner * 0.54;
    let rw = inner - lw - gap;
    let th_l = inner * 0.58;
    let bh_l = inner - th_l - gap;
    let th_r = inner * 0.42;
    let bh_r = inner - th_r - gap;

    let tiles: [([f32; 4], [f32; 3]); 4] = [
        // Top-Left: Warm Amber-Orange (matching .dll cushion!)
        ([pad, pad, pad + lw, pad + th_l], [245.0, 148.0, 32.0]),
        // Top-Right: Vivid Rose-Magenta
        (
            [pad + lw + gap, pad, pad + lw + gap + rw, pad + th_r],
            [236.0, 66.0, 134.0],
        ),
        // Bottom-Right: Royal Violet
        (
            [
                pad + lw + gap,
                pad + th_r + gap,
                pad + lw + gap + rw,
                pad + th_r + gap + bh_r,
            ],
            [156.0, 86.0, 244.0],
        ),
        // Bottom-Left: Crisp Emerald Green
        (
            [pad, pad + th_l + gap, pad + lw, pad + th_l + gap + bh_l],
            [32.0, 196.0, 114.0],
        ),
    ];

    for ([x0, y0, x1, y1], [cr, cg, cb]) in tiles {
        let px0 = x0.round().max(0.0) as usize;
        let py0 = y0.round().max(0.0) as usize;
        let px1 = (x1.round() as usize).min(size);
        let py1 = (y1.round() as usize).min(size);
        let tw = (x1 - x0).max(1.0);
        let th = (y1 - y0).max(1.0);
        for y in py0..py1 {
            let ny = ((y as f32 + 0.5 - y0) / th) * 2.0 - 1.0;
            for x in px0..px1 {
                let nx = ((x as f32 + 0.5 - x0) / tw) * 2.0 - 1.0;
                // Smooth Van Wijk pillow illumination
                let sx = nx * 0.72;
                let sy = ny * 0.72;
                let inv_l = 1.0 / (sx * sx + sy * sy + 1.0).sqrt();
                let ndotl = ((-sx * 0.30 - sy * 0.34 + 0.89) * inv_l).max(0.0);
                let lum = (0.34 + 0.72 * ndotl).clamp(0.32, 1.08);
                let idx = (y * size + x) * 4;
                rgba[idx] = (cr * lum).clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (cg * lum).clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (cb * lum).clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = 255;
            }
        }
    }

    rgba
}
