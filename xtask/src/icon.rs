//! `cargo xtask icon`: render the app icon and build the macOS `AppIcon.icns`.
//!
//! The icon is a 32x32 pixel-art grid (a stepped-corner "screen" with an amber "Ñ" and an
//! underscore cursor), rendered to any size with a box filter. Every size is rendered straight
//! from the grid, never downscaled from another PNG. Scanlines (the background darkened on
//! alternate bands) are added only at 256 px and above, where they are visible.
//!
//! Outputs (both committed): `AppIcon.icns` and `icon-1024.png`, written to `--out` (default
//! `crates/app/assets/icon`). The output is deterministic. Failure invariants: every file is
//! written to a hidden temp path and renamed into place, and the iconset staging directory is
//! removed on every exit, so an error leaves the previous outputs untouched.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Args;
use flate2::Compression;
use flate2::write::ZlibEncoder;

const OUT_REL: &str = "crates/app/assets/icon";
const ICNS_NAME: &str = "AppIcon.icns";
const PNG_NAME: &str = "icon-1024.png";

/// Grid side length in cells.
const G: usize = 32;
type Rgb = [u8; 3];
type Grid = [[Option<Rgb>; G]; G];

const BG: Rgb = [0x14, 0x11, 0x0D];
const BORDER: Rgb = [0x6B, 0x54, 0x2A];
const TEXT: Rgb = [0xF0, 0xB5, 0x4A];
const ACCENT: Rgb = [0xFF, 0xD2, 0x7A];

/// Scanlines are drawn only from this size up.
const SCANLINE_MIN_SIZE: usize = 256;
/// Factor applied to the background on the dark scanline bands.
const SCANLINE_DARKEN: f64 = 0.82;

/// (iconset file name, pixel size) for a macOS `.iconset`.
const ICONSET: [(&str, usize); 10] = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
];

#[derive(Args)]
pub struct IconArgs {
    /// Directory for AppIcon.icns and icon-1024.png (default: crates/app/assets/icon).
    #[arg(long)]
    out: Option<PathBuf>,
}

pub fn run(root: &Path, args: &IconArgs) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`xtask icon` needs macOS (iconutil)");
    }
    let out = args.out.clone().unwrap_or_else(|| root.join(OUT_REL));
    fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let staging = out.join(".AppIcon-staging.iconset");
    let _ = fs::remove_dir_all(&staging);
    let result = build(&out, &staging);
    let _ = fs::remove_dir_all(&staging);
    result
}

fn build(out: &Path, staging: &Path) -> Result<()> {
    let grid = build_grid();
    fs::create_dir_all(staging).with_context(|| format!("creating {}", staging.display()))?;
    let mut png_1024 = None;
    for (name, size) in ICONSET {
        let png = encode_png(size, size, &render(&grid, size));
        fs::write(staging.join(name), &png).with_context(|| format!("writing {name}"))?;
        if size == 1024 {
            png_1024 = Some(png);
        }
    }
    let png_1024 = png_1024.expect("the iconset has a 1024 px entry");

    let tmp_icns = out.join(".AppIcon.tmp.icns");
    let _ = fs::remove_file(&tmp_icns);
    let status = Command::new("iconutil")
        .args(["-c", "icns", "-o"])
        .arg(&tmp_icns)
        .arg(staging)
        .status()
        .context("running iconutil")?;
    if !status.success() {
        let _ = fs::remove_file(&tmp_icns);
        bail!("iconutil -c icns failed ({status})");
    }
    let icns = out.join(ICNS_NAME);
    fs::rename(&tmp_icns, &icns).with_context(|| format!("renaming to {}", icns.display()))?;

    let png_path = out.join(PNG_NAME);
    let tmp_png = out.join(format!(".{PNG_NAME}.tmp"));
    fs::write(&tmp_png, &png_1024).with_context(|| format!("writing {}", tmp_png.display()))?;
    fs::rename(&tmp_png, &png_path)
        .with_context(|| format!("renaming to {}", png_path.display()))?;
    eprintln!("==> {}", icns.display());
    eprintln!("==> {}", png_path.display());
    Ok(())
}

/// Whether the cell is part of the body: a square with stepped (cut) corners.
fn inside(x: i32, y: i32) -> bool {
    const LO: i32 = 3;
    const HI: i32 = 28;
    const CUT: [(i32, i32); 5] = [(0, 0), (0, 1), (1, 0), (0, 2), (2, 0)];
    if !(LO..=HI).contains(&x) || !(LO..=HI).contains(&y) {
        return false;
    }
    !CUT.contains(&((x - LO).min(HI - x), (y - LO).min(HI - y)))
}

fn blit(grid: &mut Grid, rows: &[String], ox: usize, oy: usize, col: Rgb) {
    for (j, row) in rows.iter().enumerate() {
        for (i, c) in row.chars().enumerate() {
            if c == 'X' {
                grid[oy + j][ox + i] = Some(col);
            }
        }
    }
}

/// The 32x32 icon grid; `None` is transparent.
fn build_grid() -> Grid {
    let mut grid: Grid = [[None; G]; G];
    for y in 0..G as i32 {
        for x in 0..G as i32 {
            if inside(x, y) {
                let interior = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .all(|(dx, dy)| inside(x + dx, y + dy));
                grid[y as usize][x as usize] = Some(if interior { BG } else { BORDER });
            }
        }
    }
    let (gx, gy) = (8, 6);
    // The tilde (rows 6..9).
    let tilde: Vec<String> = [".XXX......", "XXXXXX..XX", "XX..XXXXXX", "......XXX."]
        .iter()
        .map(|s| s.to_string())
        .collect();
    blit(&mut grid, &tilde, gx, gy, TEXT);
    // The N: two stems and a diagonal (rows 12..25).
    let mut n_rows = Vec::new();
    for j in 0..14i32 {
        let mut row = [b'.'; 10];
        for i in [0, 1, 8, 9] {
            row[i] = b'X';
        }
        if (1..=12).contains(&j) {
            let d = 2 + (f64::from(j - 1) * 5.0 / 11.0).round_ties_even() as usize;
            for i in [d, d + 1] {
                if i < 8 {
                    row[i] = b'X';
                }
            }
        }
        n_rows.push(String::from_utf8(row.to_vec()).expect("ascii"));
    }
    blit(&mut grid, &n_rows, gx, gy + 6, TEXT);
    // The underscore cursor at the baseline.
    for row in &mut grid[24..=25] {
        for cell in &mut row[20..24] {
            *cell = Some(ACCENT);
        }
    }
    grid
}

/// Render the grid at `size` x `size` as raw RGBA8 (non-premultiplied). Each output pixel is
/// the area-weighted average of the grid cells it covers; transparent cells count as zero
/// alpha, and colour is averaged over the opaque part only.
fn render(grid: &Grid, size: usize) -> Vec<u8> {
    let scan = size >= SCANLINE_MIN_SIZE;
    let band = (size / 256).max(1);
    let cell = size as f64 / G as f64;
    let mut raw = Vec::with_capacity(size * size * 4);
    for py in 0..size {
        let y0 = py as f64 / cell;
        let y1 = (py + 1) as f64 / cell;
        for px in 0..size {
            let x0 = px as f64 / cell;
            let x1 = (px + 1) as f64 / cell;
            let mut acc = [0.0f64; 4];
            let mut tot = 0.0f64;
            let mut yy = y0 as usize;
            while (yy as f64) < y1 && yy < G {
                let ya = y1.min((yy + 1) as f64) - y0.max(yy as f64);
                let mut xx = x0 as usize;
                while (xx as f64) < x1 && xx < G {
                    let xa = x1.min((xx + 1) as f64) - x0.max(xx as f64);
                    let w = xa * ya;
                    if let Some(col) = grid[yy][xx] {
                        let k = if scan && col == BG && (py / band) % 4 >= 2 {
                            SCANLINE_DARKEN
                        } else {
                            1.0
                        };
                        for (a, c) in acc.iter_mut().zip(col) {
                            *a += f64::from(c) * k * w;
                        }
                        acc[3] += 255.0 * w;
                    }
                    tot += w;
                    xx += 1;
                }
                yy += 1;
            }
            let a = acc[3] / tot;
            if a > 0.0 {
                for c in &acc[..3] {
                    raw.push((c * 255.0 / acc[3]).round_ties_even() as u8);
                }
                raw.push(a.round_ties_even() as u8);
            } else {
                raw.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    raw
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, slot) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    !data.iter().fold(!0u32, |crc, &b| {
        table[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8)
    })
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode raw RGBA8 pixels (`width * height * 4` bytes) as a PNG (filter 0 on every row).
fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), width * height * 4, "RGBA buffer size");
    let mut filtered = Vec::with_capacity(height * (width * 4 + 1));
    for row in rgba.chunks_exact(width * 4) {
        filtered.push(0);
        filtered.extend_from_slice(row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&filtered).expect("writing to a Vec");
    let idat = enc.finish().expect("finishing a Vec writer");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA, deflate, filter 0, no interlace

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// Hue in degrees (0..360) of an RGB colour, or `None` for greys.
    fn hue(c: Rgb) -> Option<f64> {
        let [r, g, b] = c.map(|v| f64::from(v) / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        if d == 0.0 {
            return None;
        }
        let h = if max == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        Some(h * 60.0)
    }

    #[test]
    fn grid_has_no_blue() {
        let grid = build_grid();
        let mut seen = 0;
        for cell in grid.iter().flatten().flatten() {
            seen += 1;
            if let Some(h) = hue(*cell) {
                assert!(!(180.0..=260.0).contains(&h), "{cell:?} has hue {h}");
            }
        }
        assert!(seen > 400, "grid is mostly empty");
        // Rendered pixels (averaged, scanlined) must not turn blue either.
        let raw = render(&grid, 256);
        for px in raw.as_chunks::<4>().0.iter().filter(|p| p[3] > 0) {
            if let Some(h) = hue([px[0], px[1], px[2]]) {
                assert!(!(180.0..=260.0).contains(&h), "{px:?} has hue {h}");
            }
        }
    }

    #[test]
    fn grid_corners_and_margin_are_transparent() {
        let grid = build_grid();
        for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31), (2, 2), (29, 29)] {
            assert!(grid[y][x].is_none(), "({x},{y}) should be transparent");
        }
        // Stepped corners of the body itself.
        for (x, y) in [(3, 3), (4, 3), (3, 4), (5, 3), (3, 5)] {
            assert!(grid[y][x].is_none(), "({x},{y}) should be cut");
        }
        assert_eq!(grid[3][6], Some(BORDER));
        assert_eq!(grid[4][6], Some(BG));
        assert_eq!(grid[24][20], Some(ACCENT));
        let raw = render(&grid, 64);
        assert_eq!(&raw[..4], &[0, 0, 0, 0]);
        let last = raw.len() - 4;
        assert_eq!(&raw[last..], &[0, 0, 0, 0]);
    }

    #[test]
    fn render_uses_scanlines_only_from_256() {
        let grid = build_grid();
        // Row 9 of the grid (y=9 .. 10), column x=5 is background everywhere on that row.
        let at = |size: usize, py: usize, px: usize| {
            let raw = render(&grid, size);
            raw[(py * size + px) * 4..][..4].to_vec()
        };
        // At 256 px a cell is 8 px: bands of 1 px, pattern 2 light / 2 dark.
        let light = at(256, 80, 8 * 6);
        let dark = at(256, 82, 8 * 6);
        assert_eq!(light, vec![0x14, 0x11, 0x0D, 255]);
        assert!(dark[0] < light[0] && dark[3] == 255);
        // At 128 px every row is the plain background.
        let a = at(128, 40, 4 * 6);
        let b = at(128, 42, 4 * 6);
        assert_eq!(a, b);
    }

    /// Split a PNG into (type, data) chunks, checking the signature and every CRC.
    fn chunks(png: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let mut pos = 8;
        let mut out = Vec::new();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = png[pos + 4..pos + 8].try_into().unwrap();
            let data = png[pos + 8..pos + 8 + len].to_vec();
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            assert_eq!(crc, crc32(&png[pos + 4..pos + 8 + len]), "bad CRC");
            out.push((kind, data));
            pos += 12 + len;
        }
        out
    }

    #[test]
    fn crc32_matches_known_value() {
        // The standard check value.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        // The CRC of an empty IEND chunk body is the well-known constant.
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn png_round_trips() {
        let rgba: Vec<u8> = vec![
            255, 0, 0, 255, 0, 255, 0, 128, //
            0, 0, 255, 0, 10, 20, 30, 40, //
            1, 2, 3, 4, 5, 6, 7, 8,
        ];
        let png = encode_png(2, 3, &rgba);
        let cs = chunks(&png);
        let kinds: Vec<&[u8; 4]> = cs.iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, [b"IHDR", b"IDAT", b"IEND"]);
        let ihdr = &cs[0].1;
        assert_eq!(u32::from_be_bytes(ihdr[0..4].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(ihdr[4..8].try_into().unwrap()), 3);
        assert_eq!(&ihdr[8..], &[8, 6, 0, 0, 0]);
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&cs[1].1[..])
            .read_to_end(&mut raw)
            .unwrap();
        assert_eq!(raw.len(), 3 * (1 + 8));
        let mut got = Vec::new();
        for row in raw.as_chunks::<9>().0 {
            assert_eq!(row[0], 0, "filter byte");
            got.extend_from_slice(&row[1..]);
        }
        assert_eq!(got, rgba);
    }

    #[test]
    fn render_is_deterministic_and_sized() {
        let grid = build_grid();
        assert_eq!(render(&grid, 16).len(), 16 * 16 * 4);
        assert_eq!(render(&grid, 64), render(&grid, 64));
        let png = encode_png(32, 32, &render(&grid, 32));
        assert_eq!(png, encode_png(32, 32, &render(&grid, 32)));
    }
}
