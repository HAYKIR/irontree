#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod cli;
mod colors;
mod i18n;
mod icons;
mod settings;
mod treemap;

use crate::app::IronTreeApp;
use crate::cli::{CliArgs, run_cli};
use clap::Parser;

#[cfg(windows)]
fn attach_parent_console_if_cli() {
    // When launched via release `windows_subsystem = "windows"`, double-clicking the `.exe`
    // opens NO black CMD window. When invoked with CLI args:
    // - If stdout is already redirected to a pipe/file (e.g. `irontree --scan . > out.txt`),
    //   leave the inherited handle untouched so output is never lost!
    // - Otherwise, attach to the parent interactive console so `--scan` / `--help` prints cleanly.
    if std::env::args_os().len() > 1 {
        // SAFETY: `GetStdHandle`, `GetFileType`, and `AttachConsole(ATTACH_PARENT_PROCESS)` are
        // process-wide Win32 console APIs invoked once at startup on the main thread before spawning
        // any threads; `GetFileType` is only called after verifying `stdout` is neither null nor
        // `INVALID_HANDLE_VALUE`.
        unsafe {
            use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
            use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
            use windows_sys::Win32::System::Console::{
                ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
            };
            let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
            let has_valid_stdout = !stdout.is_null()
                && stdout != INVALID_HANDLE_VALUE
                && GetFileType(stdout) != FILE_TYPE_UNKNOWN;
            if !has_valid_stdout {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

/// Generates a crisp 32x32 RGBA branded treemap emblem icon for the window & taskbar.
fn build_app_icon() -> egui::IconData {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let set_px = |buf: &mut [u8], x: usize, y: usize, r: u8, g: u8, b: u8, a: u8| {
        if x < SIZE && y < SIZE {
            let idx = (y * SIZE + x) * 4;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            // Rounded square dark slate card
            let dx = if x < 5 {
                5 - x
            } else if x >= SIZE - 5 {
                x - (SIZE - 6)
            } else {
                0
            };
            let dy = if y < 5 {
                5 - y
            } else if y >= SIZE - 5 {
                y - (SIZE - 6)
            } else {
                0
            };
            if dx * dx + dy * dy > 25 {
                continue;
            }
            // Border & background
            let is_border = x <= 1 || y <= 1 || x >= SIZE - 2 || y >= SIZE - 2;
            if is_border {
                set_px(&mut rgba, x, y, 56, 189, 248, 255);
            } else {
                set_px(&mut rgba, x, y, 18, 22, 32, 255);
            }
        }
    }

    // Draw 4 stylized squarified treemap tiles inside the icon
    let fill_rect = |buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, col: [u8; 3]| {
        for y in y0..y1 {
            for x in x0..x1 {
                let top_hi = y == y0;
                let r = if top_hi {
                    col[0].saturating_add(28)
                } else {
                    col[0]
                };
                let g = if top_hi {
                    col[1].saturating_add(28)
                } else {
                    col[1]
                };
                let b = if top_hi {
                    col[2].saturating_add(28)
                } else {
                    col[2]
                };
                set_px(buf, x, y, r, g, b, 255);
            }
        }
    };

    fill_rect(&mut rgba, 4, 4, 18, 19, [14, 165, 233]); // Large Sky Blue tile
    fill_rect(&mut rgba, 20, 4, 28, 14, [236, 72, 118]); // Rose tile
    fill_rect(&mut rgba, 20, 16, 28, 28, [139, 92, 246]); // Violet tile
    fill_rect(&mut rgba, 4, 21, 18, 28, [16, 185, 129]); // Emerald tile

    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console_if_cli();

    let args = CliArgs::parse();

    if args.should_run_headless() {
        if let Err(e) = run_cli(&args) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("IronTree — Fast Rust Disk Space Analyzer")
            .with_icon(build_app_icon())
            .with_inner_size([1340.0, 860.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };

    let initial_path = args.path;
    if let Err(e) = eframe::run_native(
        "IronTree",
        native_options,
        Box::new(move |cc| Ok(Box::new(IronTreeApp::new(cc, initial_path)))),
    ) {
        eprintln!("Failed to launch IronTree GUI: {}", e);
        std::process::exit(1);
    }
}
