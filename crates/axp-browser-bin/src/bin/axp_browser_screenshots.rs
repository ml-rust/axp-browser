//! Dual-theme showcase screenshot generator for `axp-browser-shell`.
//!
//! Renders real `axp-browser-engine-core` HTML+CSS fixtures into the shell's
//! chrome viewport, enforces layout/contrast/overlap/redaction invariants via
//! `axp_browser_shell::render_shot`, and emits `dark/<slug>.png`,
//! `light/<slug>.png`, and `manifest.json`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axp_browser_engine_core::{
    ColorScheme, MediaEnv, PaintContext, Viewport, compute_layout, compute_styles_with_media,
    parse_html_chunked, render_rgba_with_resources, resolve_bundled_orlo_font,
};
use axp_browser_net::sha256_hex;
use axp_browser_shell::{
    ChromeLayout, FixtureKind, RenderedShot, ShowcaseShot, ThemeMode, compute_chrome_layout,
    render_shot, showcase_shots, verify_dual_theme_pair,
};
use clap::Parser;
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(
    name = "axp-browser-screenshots",
    about = "Generate verified dual-theme showcase screenshots for Browsr"
)]
struct Cli {
    /// Output directory for dark/light PNGs and manifest.json.
    #[arg(long = "out-dir", alias = "out", default_value = "axp-screenshots-out")]
    out_dir: PathBuf,

    /// Output frame width in pixels.
    #[arg(long, default_value_t = 1440)]
    width: u32,

    /// Output frame height in pixels.
    #[arg(long, default_value_t = 900)]
    height: u32,

    /// Optional slug filter; only matching showcase shots are rendered.
    #[arg(long = "filter", alias = "only")]
    filter: Option<String>,
}

#[derive(Debug, Serialize)]
struct Manifest {
    width: u32,
    height: u32,
    shots: Vec<ManifestShot>,
}

#[derive(Debug, Serialize)]
struct ManifestShot {
    slug: &'static str,
    title: &'static str,
    alt: &'static str,
    fixture: &'static str,
    dark: ManifestThemeEntry,
    light: ManifestThemeEntry,
}

#[derive(Debug, Serialize)]
struct ManifestThemeEntry {
    path: String,
    top_bar_px: u32,
    sidebar_px: u32,
    viewport_area_ratio: f64,
    mean_chrome_luma: f64,
    redacted_regions: usize,
    web_pane_sha256: Option<String>,
}

fn hero_editorial_html(width: u32, height: u32, color_scheme: ColorScheme) -> String {
    let page_bg = match color_scheme {
        ColorScheme::Light => "#f6f9fa",
        ColorScheme::Dark => "#141b21",
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 28px 32px; box-sizing: border-box; }}
  .topbar {{ height: 56px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 24px; }}
  .brand {{ font-size: 13px; font-weight: 700; letter-spacing: 0.04em; color: #08695f; }}
  .pill {{ font-size: 11px; font-weight: 600; padding: 5px 12px; border-radius: 999px; background: #e1f1ef; color: #08695f; white-space: nowrap; }}
  .hero {{ margin-bottom: 24px; }}
  h1 {{ font-size: 28px; font-weight: 700; line-height: 1.25; letter-spacing: -0.02em; margin-bottom: 10px; }}
  .lead {{ font-size: 13px; line-height: 1.5; color: #496169; max-width: 760px; }}
  .grid {{ display: flex; gap: 14px; height: 92px; margin-bottom: 24px; }}
  .card {{ flex: 1; height: 92px; padding: 16px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 12px; box-sizing: border-box; }}
  .metric-label {{ font-size: 10px; line-height: 13px; text-transform: uppercase; letter-spacing: 0.05em; color: #496169; white-space: nowrap; }}
  .metric-value {{ font-size: 22px; line-height: 26px; font-weight: 700; color: #142c32; margin-top: 2px; white-space: nowrap; }}
  .metric-note {{ font-size: 11px; line-height: 14px; color: #08695f; margin-top: 2px; white-space: nowrap; }}
  .split {{ display: flex; gap: 16px; height: 310px; }}
  .panel {{ flex: 1; height: 310px; padding: 20px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 12px; box-sizing: border-box; }}
  h2 {{ font-size: 14px; line-height: 20px; font-weight: 700; margin-bottom: 14px; }}
  table {{ width: 100%; border-collapse: collapse; table-layout: fixed; font-size: 12px; }}
  th {{ text-align: left; font-weight: 600; color: #496169; padding: 8px 6px; line-height: 16px; border-bottom: 1px solid #d2dddf; }}
  td {{ padding: 8px 6px; line-height: 16px; border-bottom: 1px solid #eaf0f1; white-space: nowrap; }}
  .col-sub {{ width: 34%; }} .col-back {{ width: 42%; }} .col-st {{ width: 24%; }}
  .ok {{ color: #1a7f37; font-weight: 600; white-space: nowrap; }}
  pre {{ height: 150px; padding: 14px; background: #102026; color: #e6eff1; border-radius: 8px; font-size: 10.5px; line-height: 16px; overflow: hidden; white-space: pre; box-sizing: border-box; }}
  .caption {{ margin-top: 14px; font-size: 11px; line-height: 16px; color: #496169; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .topbar {{ border-bottom-color: #2f3b44; }}
    .brand {{ color: #4fd1de; }}
    .pill {{ background: #1b363c; color: #7ee3ec; }}
    .lead, .metric-label, th, .caption {{ color: #9db2bc; }}
    .card, .panel {{ background: #1d262e; border-color: #2f3b44; }}
    .metric-value {{ color: #eef3f5; }}
    .metric-note {{ color: #4fd1de; }}
    th {{ border-bottom-color: #2f3b44; }}
    td {{ border-bottom-color: #26313a; }}
    .ok {{ color: #4cc96d; }}
    pre {{ background: #0f151a; color: #dce7ec; border: 1px solid #28343d; }}
  }}
</style></head>
<body><div class="page">
  <div class="topbar">
    <div class="brand">BROWSR · ARCHITECTURE NOTES</div>
    <div class="pill">AXP 1.0 · Pure Rust Engine</div>
  </div>
  <div class="hero">
    <h1>Process-isolated rendering with zero wasted pixels.</h1>
    <p class="lead">Every tab runs inside a dedicated sandboxed renderer backed by our pure-Rust HTML5 parser, CSS cascade, Taffy layout bridge, and vector compositor. Dual-theme chrome stays crisp and verified in headless CI.</p>
  </div>
  <div class="grid">
    <div class="card"><div class="metric-label">First Paint</div><div class="metric-value">11.4 ms</div><div class="metric-note">p50 local fixture</div></div>
    <div class="card"><div class="metric-label">Viewport Share</div><div class="metric-value">76.5%</div><div class="metric-note">1440 x 900 budget</div></div>
    <div class="card"><div class="metric-label">Redaction Audit</div><div class="metric-value">100%</div><div class="metric-note">0x181818FF enforced</div></div>
    <div class="card"><div class="metric-label">Unsafe Blocks</div><div class="metric-value">0</div><div class="metric-note">workspace deny</div></div>
  </div>
  <div class="split">
    <div class="panel">
      <h2>Subsystem Readiness</h2>
      <table>
        <thead><tr><th class="col-sub">Subsystem</th><th class="col-back">Backend</th><th class="col-st">Status</th></tr></thead>
        <tbody>
          <tr><td>DOM &amp; HTML5</td><td>SlabDom</td><td class="ok">Verified</td></tr>
          <tr><td>CSS &amp; Media</td><td>Cascade + @media</td><td class="ok">Verified</td></tr>
          <tr><td>Layout</td><td>Taffy Flex / Grid</td><td class="ok">Verified</td></tr>
          <tr><td>Compositor</td><td>vello_cpu + wgpu</td><td class="ok">Verified</td></tr>
          <tr><td>E2E Sync</td><td>Encrypted WebDAV</td><td class="ok">Opt-in</td></tr>
        </tbody>
      </table>
    </div>
    <div class="panel">
      <h2>Deterministic Frame Pipeline</h2>
      <pre>let dom = parse_html_chunked(html);
let env = MediaEnv {{ viewport_width: w, viewport_height: h, color_scheme }};
let styles = compute_styles_with_media(&amp;dom, &amp;env);
let layout = compute_layout(&amp;dom, &amp;styles, viewport);
let frame = render_rgba_with_resources(
    &amp;dom, &amp;layout, &amp;styles, &amp;ctx, w, h,
)?;</pre>
      <p class="caption">Every frame is pure over DOM, media env, and bundled fonts — byte-identical across CI runs.</p>
    </div>
  </div>
</div></body></html>"#
    )
}

fn split_left_html(width: u32, height: u32, color_scheme: ColorScheme) -> String {
    let page_bg = match color_scheme {
        ColorScheme::Light => "#f6f9fa",
        ColorScheme::Dark => "#141b21",
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 24px; box-sizing: border-box; }}
  .header {{ height: 50px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 20px; }}
  h1 {{ font-size: 18px; font-weight: 700; line-height: 24px; }}
  .badge {{ font-size: 11px; font-weight: 600; color: #08695f; background: #e1f1ef; padding: 4px 10px; border-radius: 999px; white-space: nowrap; }}
  .row {{ display: flex; gap: 12px; height: 96px; margin-bottom: 12px; }}
  .stage {{ flex: 1; height: 96px; padding: 14px 16px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  .k {{ font-size: 10px; line-height: 14px; color: #496169; text-transform: uppercase; letter-spacing: 0.04em; white-space: nowrap; }}
  .v {{ font-size: 15px; line-height: 22px; font-weight: 700; margin-top: 4px; white-space: nowrap; }}
  .sub {{ font-size: 11px; line-height: 16px; color: #496169; margin-top: 2px; white-space: nowrap; }}
  .code-card {{ height: 150px; padding: 16px; margin-top: 12px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  h2 {{ font-size: 12px; line-height: 18px; font-weight: 700; margin-bottom: 10px; }}
  pre {{ height: 90px; padding: 12px 14px; background: #102026; color: #e6eff1; border-radius: 8px; font-size: 10.5px; line-height: 16px; overflow: hidden; white-space: pre; box-sizing: border-box; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .header {{ border-bottom-color: #2f3b44; }}
    .badge {{ color: #7ee3ec; background: #1b363c; }}
    .stage, .code-card {{ background: #1d262e; border-color: #2f3b44; }}
    .k, .sub {{ color: #9db2bc; }}
    pre {{ background: #0f151a; color: #dce7ec; border: 1px solid #28343d; }}
  }}
</style></head>
<body><div class="page">
  <div class="header"><h1>Engine Pipeline</h1><div class="badge">Pane 1 · Active Tab</div></div>
  <div class="row">
    <div class="stage"><div class="k">01 Parse</div><div class="v">Chunked HTML5</div><div class="sub">Zero-copy arena tokens</div></div>
    <div class="stage"><div class="k">02 Style</div><div class="v">Media Cascade</div><div class="sub">Light &amp; dark evaluated</div></div>
  </div>
  <div class="row">
    <div class="stage"><div class="k">03 Layout</div><div class="v">Taffy Tree</div><div class="sub">Flex &amp; grid solved</div></div>
    <div class="stage"><div class="k">04 Paint</div><div class="v">vello_cpu</div><div class="sub">RGBA8 unpremultiplied</div></div>
  </div>
  <div class="code-card">
    <h2>Last Frame Trace</h2>
    <pre>dom_nodes:   142   style_rules: 38
layout_ms:   1.8   paint_ms:    6.2
total_ms:    8.0   status:      OK</pre>
  </div>
</div></body></html>"#
    )
}

fn split_right_html(width: u32, height: u32, color_scheme: ColorScheme) -> String {
    let page_bg = match color_scheme {
        ColorScheme::Light => "#eef3f4",
        ColorScheme::Dark => "#10161b",
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 24px; box-sizing: border-box; }}
  .header {{ height: 50px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 20px; }}
  h1 {{ font-size: 18px; font-weight: 700; line-height: 24px; }}
  .badge {{ font-size: 11px; font-weight: 600; color: #1a7f37; background: #dff2e4; padding: 4px 10px; border-radius: 999px; white-space: nowrap; }}
  .card {{ height: 224px; padding: 18px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  h2 {{ font-size: 13px; line-height: 18px; font-weight: 700; margin-bottom: 12px; }}
  table {{ width: 100%; border-collapse: collapse; table-layout: fixed; font-size: 12px; }}
  th {{ text-align: left; color: #496169; font-weight: 600; padding: 7px 6px; line-height: 16px; border-bottom: 1px solid #d2dddf; }}
  td {{ padding: 8px 6px; line-height: 16px; border-bottom: 1px solid #eaf0f1; white-space: nowrap; }}
  .c-chk {{ width: 36%; }} .c-met {{ width: 22%; }} .c-tgt {{ width: 26%; }} .c-res {{ width: 16%; }}
  .ok {{ color: #1a7f37; font-weight: 600; white-space: nowrap; }}
  .summary {{ display: flex; gap: 12px; height: 88px; margin-top: 16px; }}
  .stat {{ flex: 1; height: 88px; padding: 14px 16px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  .k {{ font-size: 10px; line-height: 14px; color: #496169; text-transform: uppercase; letter-spacing: 0.04em; }}
  .v {{ font-size: 20px; line-height: 26px; font-weight: 700; margin-top: 4px; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .header {{ border-bottom-color: #2c3842; }}
    .badge {{ color: #4cc96d; background: #163020; }}
    .card, .stat {{ background: #192229; border-color: #2c3842; }}
    th {{ color: #9db2bc; border-bottom-color: #2c3842; }}
    td {{ border-bottom-color: #232d36; }}
    .k {{ color: #9db2bc; }}
    .ok {{ color: #4cc96d; }}
  }}
</style></head>
<body><div class="page">
  <div class="header"><h1>Live Telemetry</h1><div class="badge">Pane 2 · Split View</div></div>
  <div class="card">
    <h2>CI Invariant Checks</h2>
    <table>
      <thead><tr><th class="c-chk">Check</th><th class="c-met">Metric</th><th class="c-tgt">Target</th><th class="c-res">Result</th></tr></thead>
      <tbody>
        <tr><td>Chrome Height</td><td>60 px</td><td>&lt;= 96 px</td><td class="ok">PASS</td></tr>
        <tr><td>Viewport Ratio</td><td>0.765</td><td>&gt;= 0.650</td><td class="ok">PASS</td></tr>
        <tr><td>WCAG Contrast</td><td>10.9 : 1</td><td>&gt;= 4.5 : 1</td><td class="ok">PASS</td></tr>
        <tr><td>Sibling Overlaps</td><td>0</td><td>0</td><td class="ok">PASS</td></tr>
      </tbody>
    </table>
  </div>
  <div class="summary">
    <div class="stat"><div class="k">Total Frame</div><div class="v">8.0 ms</div></div>
    <div class="stat"><div class="k">Arena Memory</div><div class="v">4.2 MB</div></div>
  </div>
</div></body></html>"#
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(err) = run(&cli) {
        eprintln!("axp-browser-screenshots failed: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(cli: &Cli) -> Result<(), String> {
    let dark_dir = cli.out_dir.join("dark");
    let light_dir = cli.out_dir.join("light");
    fs::create_dir_all(&dark_dir).map_err(|e| format!("create dark dir: {e}"))?;
    fs::create_dir_all(&light_dir).map_err(|e| format!("create light dir: {e}"))?;

    let font_bytes = resolve_bundled_orlo_font(None, 400, false);
    let shots: Vec<ShowcaseShot> = showcase_shots()
        .into_iter()
        .filter(|shot| match &cli.filter {
            Some(filter) => shot.slug.contains(filter.as_str()),
            None => true,
        })
        .collect();

    if shots.is_empty() {
        return Err("no showcase shots matched filter".to_owned());
    }

    let mut manifest_shots = Vec::with_capacity(shots.len());
    for shot in &shots {
        let (dark, dark_hash) = render_theme_shot(shot, ThemeMode::Dark, cli, font_bytes)?;
        let (light, light_hash) = render_theme_shot(shot, ThemeMode::Light, cli, font_bytes)?;
        verify_dual_theme_pair(shot.slug, &dark, &light).map_err(|e| e.to_string())?;

        let dark_rel = format!("dark/{}.png", shot.slug);
        let light_rel = format!("light/{}.png", shot.slug);
        write_bytes(&cli.out_dir.join(&dark_rel), &dark.png)?;
        write_bytes(&cli.out_dir.join(&light_rel), &light.png)?;

        manifest_shots.push(ManifestShot {
            slug: shot.slug,
            title: shot.title,
            alt: shot.alt,
            fixture: fixture_name(shot.fixture),
            dark: manifest_entry(dark_rel, &dark, dark_hash),
            light: manifest_entry(light_rel, &light, light_hash),
        });
    }

    let manifest = Manifest {
        width: cli.width,
        height: cli.height,
        shots: manifest_shots,
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(|e| format!("encode manifest: {e}"))?;
    write_bytes(&cli.out_dir.join("manifest.json"), &json)?;
    Ok(())
}

fn render_theme_shot(
    shot: &ShowcaseShot,
    theme: ThemeMode,
    cli: &Cli,
    font_bytes: &[u8],
) -> Result<(RenderedShot, Option<String>), String> {
    let (state, _interaction) = (shot.builder)(theme);
    let layout = compute_chrome_layout(&state, cli.width, cli.height);
    let color_scheme = match theme {
        ThemeMode::Light => ColorScheme::Light,
        ThemeMode::Dark | ThemeMode::System => ColorScheme::Dark,
    };
    let pane_buf = render_fixture(shot.fixture, &layout, color_scheme, font_bytes)?;
    let web_pane = pane_buf
        .as_ref()
        .map(|(w, h, rgba)| (*w, *h, rgba.as_slice()));
    let pane_sha256 = pane_buf.as_ref().map(|(_, _, rgba)| sha256_hex(rgba));
    let rendered = render_shot(shot, theme, cli.width, cli.height, web_pane)
        .map_err(|e| format!("{} ({theme:?}): {e}", shot.slug))?;
    Ok((rendered, pane_sha256))
}

fn render_fixture(
    fixture: FixtureKind,
    layout: &ChromeLayout,
    color_scheme: ColorScheme,
    font_bytes: &[u8],
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    match fixture {
        FixtureKind::None => Ok(None),
        FixtureKind::HeroEditorial => {
            let cw = layout.content.width;
            let ch = layout.content.height;
            let html = hero_editorial_html(cw, ch, color_scheme);
            let rgba = render_html_rgba(&html, cw, ch, color_scheme, font_bytes)?;
            Ok(Some((cw, ch, rgba)))
        }
        FixtureKind::SplitWorkspace => {
            let cw = layout.content.width;
            let ch = layout.content.height;
            let mut canvas = vec![0u8; (cw as usize).saturating_mul(ch as usize).saturating_mul(4)];
            for (idx, (_, rect)) in layout.panes.iter().enumerate() {
                let html = if idx == 0 {
                    split_left_html(rect.width, rect.height, color_scheme)
                } else {
                    split_right_html(rect.width, rect.height, color_scheme)
                };
                let pane_rgba =
                    render_html_rgba(&html, rect.width, rect.height, color_scheme, font_bytes)?;
                let dst_x = rect.x.saturating_sub(layout.content.x);
                let dst_y = rect.y.saturating_sub(layout.content.y);
                blit_into_canvas(
                    &mut canvas,
                    cw,
                    ch,
                    dst_x,
                    dst_y,
                    rect.width,
                    rect.height,
                    &pane_rgba,
                );
            }
            Ok(Some((cw, ch, canvas)))
        }
    }
}

fn render_html_rgba(
    html: &str,
    width: u32,
    height: u32,
    color_scheme: ColorScheme,
    font_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let dom = parse_html_chunked(html);
    let env = MediaEnv {
        viewport_width: width as f32,
        viewport_height: height as f32,
        color_scheme,
    };
    let styles = compute_styles_with_media(&dom, &env);
    let viewport = Viewport {
        width: width as f32,
        height: height as f32,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let layout = compute_layout(&dom, &styles, viewport);
    let paint_ctx = PaintContext {
        font_bytes: Some(font_bytes),
        ..PaintContext::default()
    };
    let frame = render_rgba_with_resources(&dom, &layout, &styles, &paint_ctx, width, height)
        .map_err(|e| format!("engine render failed: {e}"))?;
    Ok(frame.rgba)
}

#[allow(clippy::too_many_arguments)]
fn blit_into_canvas(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dst_x: u32,
    dst_y: u32,
    src_w: u32,
    src_h: u32,
    src: &[u8],
) {
    let copy_w = src_w.min(dst_w.saturating_sub(dst_x));
    let copy_h = src_h.min(dst_h.saturating_sub(dst_y));
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let src_stride = (src_w as usize).saturating_mul(4);
    let row_bytes = (copy_w as usize).saturating_mul(4);
    for row in 0..copy_h {
        let s_start = (row as usize).saturating_mul(src_stride);
        let d_start = (dst_y.saturating_add(row) as usize)
            .saturating_mul(dst_stride)
            .saturating_add((dst_x as usize).saturating_mul(4));
        if let (Some(src_row), Some(dst_row)) = (
            src.get(s_start..s_start.saturating_add(row_bytes)),
            dst.get_mut(d_start..d_start.saturating_add(row_bytes)),
        ) {
            dst_row.copy_from_slice(src_row);
        }
    }
}

fn manifest_entry(
    path: String,
    shot: &RenderedShot,
    web_pane_sha256: Option<String>,
) -> ManifestThemeEntry {
    ManifestThemeEntry {
        path,
        top_bar_px: shot.metrics.top_bar_px,
        sidebar_px: shot.metrics.sidebar_px,
        viewport_area_ratio: shot.metrics.viewport_area_ratio,
        mean_chrome_luma: shot.metrics.mean_chrome_luma,
        redacted_regions: shot.metrics.redacted_regions,
        web_pane_sha256,
    }
}

const fn fixture_name(fixture: FixtureKind) -> &'static str {
    match fixture {
        FixtureKind::None => "none",
        FixtureKind::HeroEditorial => "hero-editorial",
        FixtureKind::SplitWorkspace => "split-workspace",
    }
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}
