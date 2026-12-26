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
    parse_html_chunked, render_rgba_with_resources_scaled, resolve_bundled_orlo_font,
};
use axp_browser_net::sha256_hex;
use axp_browser_shell::{
    FixtureKind, RenderedShot, ShellLayout, ShowcaseShot, ThemeMode, compute_shell_layout,
    extended_page_shots, render_shot_scaled, showcase_shots, verify_dual_theme_pair,
};
use clap::{Parser, ValueEnum};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Suite {
    Showcase,
    Extended,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Backend {
    /// CPU vector rasterizer (`axp_browser_shell::render_shot_scaled`).
    Cpu,
    /// Headless GPU SDF pipeline (falls back to CPU when offscreen GPU support or adapter is unavailable).
    Gpu,
}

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

    /// HiDPI display scale factor (must be finite and > 0.0).
    #[arg(long, default_value_t = 1.0)]
    scale: f32,

    /// Screenshot suite to render (defaults to `showcase`).
    #[arg(long, value_enum, default_value_t = Suite::Showcase)]
    suite: Suite,

    /// Render backend (`cpu` or `gpu`).
    #[arg(long, value_enum, default_value_t = Backend::Cpu)]
    backend: Backend,

    /// Optional slug filter; only matching showcase shots are rendered.
    #[arg(long = "filter", alias = "only")]
    filter: Option<String>,
}

#[derive(Debug, Serialize)]
struct Manifest {
    backend: &'static str,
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
        ColorScheme::Light => "#edf3f5",
        ColorScheme::Dark => "#070d14",
    };
    let inner_w = width.saturating_sub(64);
    let kpi_gap = 14u32;
    let kpi_w = inner_w.saturating_sub(kpi_gap * 3) / 4;
    let split_gap = 16u32;
    let panel_w = inner_w.saturating_sub(split_gap) / 2;
    let panel_inner_w = panel_w.saturating_sub(46);
    let col_sub_w = 140u32;
    let col_st_w = 100u32;
    let col_back_w = panel_inner_w.saturating_sub(col_sub_w + col_st_w + 8);
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 28px 32px; box-sizing: border-box; }}
  .topbar {{ width: {inner_w}px; height: 48px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 24px; }}
  .brand {{ width: 320px; font-size: 13px; font-weight: 700; letter-spacing: 0.04em; color: #08695f; line-height: 48px; white-space: nowrap; flex-shrink: 0; }}
  .pill {{ width: 210px; height: 30px; display: flex; justify-content: center; align-items: center; font-size: 11px; line-height: 30px; font-weight: 600; padding: 0; border-radius: 999px; background: #e1f1ef; color: #08695f; white-space: nowrap; flex-shrink: 0; }}
  .hero {{ width: {inner_w}px; margin-bottom: 24px; }}
  h1 {{ font-size: 28px; font-weight: 700; line-height: 1.25; letter-spacing: -0.02em; margin-bottom: 10px; }}
  .lead {{ font-size: 13px; line-height: 1.5; color: #496169; max-width: 760px; }}
  .grid {{ width: {inner_w}px; display: flex; gap: {kpi_gap}px; height: 100px; margin-bottom: 24px; }}
  .card {{ width: {kpi_w}px; flex-grow: 1; flex-shrink: 0; height: 100px; padding: 15px 18px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 12px; box-sizing: border-box; }}
  .metric-label {{ font-size: 10px; line-height: 14px; text-transform: uppercase; letter-spacing: 0.05em; color: #496169; margin-bottom: 6px; white-space: nowrap; }}
  .metric-value {{ font-size: 22px; line-height: 26px; font-weight: 700; color: #142c32; margin-bottom: 6px; white-space: nowrap; }}
  .metric-note {{ font-size: 11px; line-height: 14px; color: #08695f; white-space: nowrap; }}
  .split {{ width: {inner_w}px; display: flex; gap: {split_gap}px; height: 316px; }}
  .panel {{ width: {panel_w}px; flex-grow: 1; flex-shrink: 0; height: 316px; padding: 20px 22px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 12px; box-sizing: border-box; }}
  h2 {{ font-size: 14px; line-height: 20px; font-weight: 700; margin-bottom: 14px; }}
  .tbl {{ width: {panel_inner_w}px; font-size: 12px; }}
  .thead {{ width: {panel_inner_w}px; height: 32px; display: flex; align-items: center; padding: 0 4px; font-weight: 600; color: #496169; border-bottom: 1px solid #d2dddf; }}
  .trow {{ width: {panel_inner_w}px; height: 36px; display: flex; align-items: center; padding: 0 4px; border-bottom: 1px solid #eaf0f1; }}
  .col-sub {{ width: {col_sub_w}px; flex-shrink: 0; white-space: nowrap; }}
  .col-back {{ width: {col_back_w}px; flex-grow: 1; flex-shrink: 0; white-space: nowrap; }}
  .col-st {{ width: {col_st_w}px; flex-shrink: 0; display: block; text-align: left; white-space: nowrap; }}
  .ok {{ color: #1a7f37; font-weight: 600; white-space: nowrap; }}
  pre {{ width: {panel_inner_w}px; height: 156px; padding: 14px 16px; background: #102026; color: #e6eff1; border-radius: 8px; font-size: 10.5px; line-height: 17px; overflow: hidden; white-space: pre; box-sizing: border-box; }}
  .caption {{ margin-top: 14px; font-size: 11px; line-height: 16px; color: #496169; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .topbar {{ border-bottom-color: #2f3b44; }}
    .brand {{ color: #4fd1de; }}
    .pill {{ background: #1b363c; color: #7ee3ec; }}
    .lead, .metric-label, .thead, .caption {{ color: #9db2bc; }}
    .card, .panel {{ background: #1b252e; border-color: #2f3b44; }}
    .metric-value {{ color: #eef3f5; }}
    .metric-note {{ color: #4fd1de; }}
    .thead {{ border-bottom-color: #2f3b44; }}
    .trow {{ border-bottom-color: #26313a; }}
    .ok {{ color: #4cc96d; }}
    pre {{ background: #0f151a; color: #dce7ec; border: 1px solid #28343d; }}
  }}
</style></head>
<body><div class="page">
  <div class="topbar"><div class="brand">BROWSR · ARCHITECTURE NOTES</div><div class="pill">AXP 1.0 · Rust Engine</div></div>
  <div class="hero">
    <h1>Process-isolated rendering with zero wasted pixels.</h1>
    <p class="lead">Every tab runs inside a dedicated sandboxed renderer backed by our pure-Rust HTML5 parser, CSS cascade, Taffy layout bridge, and vector compositor. Dual-theme shell UI stays crisp and verified in headless CI.</p>
  </div>
  <div class="grid"><div class="card"><div class="metric-label">First Paint</div><div class="metric-value">11.4 ms</div><div class="metric-note">p50 local fixture</div></div><div class="card"><div class="metric-label">Viewport Share</div><div class="metric-value">76.5%</div><div class="metric-note">1440 x 900 budget</div></div><div class="card"><div class="metric-label">Redaction Audit</div><div class="metric-value">100%</div><div class="metric-note">0x181818FF enforced</div></div><div class="card"><div class="metric-label">Unsafe Blocks</div><div class="metric-value">0</div><div class="metric-note">workspace deny</div></div></div>
  <div class="split"><div class="panel">
      <h2>Subsystem Readiness</h2>
      <div class="tbl">
        <div class="thead"><div class="col-sub">Subsystem</div><div class="col-back">Backend</div><div class="col-st">Status</div></div>
        <div class="trow"><div class="col-sub">DOM &amp; HTML5</div><div class="col-back">SlabDom</div><div class="col-st ok">Verified</div></div>
        <div class="trow"><div class="col-sub">CSS &amp; Media</div><div class="col-back">Cascade + @media</div><div class="col-st ok">Verified</div></div>
        <div class="trow"><div class="col-sub">Layout</div><div class="col-back">Taffy Flex / Grid</div><div class="col-st ok">Verified</div></div>
        <div class="trow"><div class="col-sub">Compositor</div><div class="col-back">vello_cpu + wgpu</div><div class="col-st ok">Verified</div></div>
        <div class="trow"><div class="col-sub">E2E Sync</div><div class="col-back">Encrypted WebDAV</div><div class="col-st ok">Opt-in</div></div>
      </div>
    </div><div class="panel">
      <h2>Deterministic Frame Pipeline</h2>
      <pre>let dom = parse_html_chunked(html);
let env = MediaEnv {{ viewport_width: w, viewport_height: h, color_scheme }};
let styles = compute_styles_with_media(&amp;dom, &amp;env);
let layout = compute_layout(&amp;dom, &amp;styles, viewport);
let frame = render_rgba_with_resources(
    &amp;dom, &amp;layout, &amp;styles, &amp;ctx, w, h,
)?;</pre>
      <p class="caption">Every frame is pure over DOM, media env, and bundled fonts — byte-identical across CI runs.</p>
    </div></div>
</div></body></html>"#
    )
}

fn split_left_html(width: u32, height: u32, color_scheme: ColorScheme) -> String {
    let page_bg = match color_scheme {
        ColorScheme::Light => "#edf3f5",
        ColorScheme::Dark => "#070d14",
    };
    let inner_w = width.saturating_sub(48);
    let stage_gap = 12u32;
    let stage_w = inner_w.saturating_sub(stage_gap) / 2;
    let code_inner_w = inner_w.saturating_sub(34);
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 24px; box-sizing: border-box; }}
  .header {{ width: {inner_w}px; height: 48px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 20px; }}
  h1 {{ font-size: 18px; font-weight: 700; line-height: 24px; white-space: nowrap; flex-shrink: 0; }}
  .badge {{ min-width: 132px; height: 26px; display: flex; justify-content: center; align-items: center; font-size: 11px; line-height: 26px; font-weight: 600; color: #08695f; background: #e1f1ef; padding: 0 12px; border-radius: 999px; white-space: nowrap; flex-shrink: 0; }}
  .row {{ width: {inner_w}px; display: flex; gap: {stage_gap}px; height: 100px; margin-bottom: 12px; }}
  .stage {{ width: {stage_w}px; flex-grow: 1; flex-shrink: 0; height: 100px; padding: 15px 16px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  .k {{ font-size: 10px; line-height: 14px; color: #496169; text-transform: uppercase; letter-spacing: 0.04em; margin-bottom: 6px; white-space: nowrap; }}
  .v {{ font-size: 15px; line-height: 20px; font-weight: 700; margin-bottom: 5px; white-space: nowrap; }}
  .sub {{ font-size: 11px; line-height: 15px; color: #496169; white-space: nowrap; }}
  .code-card {{ width: {inner_w}px; height: 154px; padding: 16px; margin-top: 12px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  h2 {{ font-size: 12px; line-height: 18px; font-weight: 700; margin-bottom: 10px; }}
  pre {{ width: {code_inner_w}px; height: 92px; padding: 12px 14px; background: #102026; color: #e6eff1; border-radius: 8px; font-size: 10.5px; line-height: 16px; overflow: hidden; white-space: pre; box-sizing: border-box; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .header {{ border-bottom-color: #2f3b44; }}
    .badge {{ color: #7ee3ec; background: #1b363c; }}
    .stage, .code-card {{ background: #1b252e; border-color: #2f3b44; }}
    .k, .sub {{ color: #9db2bc; }}
    pre {{ background: #0f151a; color: #dce7ec; border: 1px solid #28343d; }}
  }}
</style></head>
<body><div class="page">
  <div class="header"><h1>Engine Pipeline</h1><div class="badge">Pane 1 · Active</div></div>
  <div class="row"><div class="stage"><div class="k">01 Parse</div><div class="v">Chunked HTML5</div><div class="sub">Zero-copy arena tokens</div></div><div class="stage"><div class="k">02 Style</div><div class="v">Media Cascade</div><div class="sub">Light &amp; dark evaluated</div></div></div>
  <div class="row"><div class="stage"><div class="k">03 Layout</div><div class="v">Taffy Tree</div><div class="sub">Flex &amp; grid solved</div></div><div class="stage"><div class="k">04 Paint</div><div class="v">vello_cpu</div><div class="sub">RGBA8 unpremultiplied</div></div></div>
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
        ColorScheme::Light => "#edf3f5",
        ColorScheme::Dark => "#070d14",
    };
    let inner_w = width.saturating_sub(48);
    let stat_gap = 12u32;
    let stat_w = inner_w.saturating_sub(stat_gap) / 2;
    let card_inner_w = inner_w.saturating_sub(42);
    let c_res_w = 72u32;
    let c_usable_w = card_inner_w.saturating_sub(c_res_w + 8);
    let c_chk_w = (c_usable_w * 42) / 100;
    let c_met_w = (c_usable_w * 28) / 100;
    let c_tgt_w = c_usable_w.saturating_sub(c_chk_w + c_met_w);
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{ font-family: sans-serif; background: {page_bg}; color: #142c32; margin: 0; padding: 0; }}
  .page {{ width: {width}px; height: {height}px; background: {page_bg}; color: #142c32; padding: 24px; box-sizing: border-box; }}
  .header {{ width: {inner_w}px; height: 48px; display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #d2dddf; margin-bottom: 20px; }}
  h1 {{ width: 260px; font-size: 18px; font-weight: 700; line-height: 24px; white-space: nowrap; flex-shrink: 0; }}
  .badge {{ min-width: 124px; height: 26px; display: flex; justify-content: center; align-items: center; font-size: 11px; line-height: 26px; font-weight: 600; color: #1a7f37; background: #dff2e4; padding: 0 12px; border-radius: 999px; white-space: nowrap; flex-shrink: 0; }}
  .card {{ width: {inner_w}px; height: 224px; padding: 18px 20px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  h2 {{ font-size: 13px; line-height: 18px; font-weight: 700; margin-bottom: 12px; }}
  .tbl {{ width: {card_inner_w}px; font-size: 12px; }}
  .thead {{ width: {card_inner_w}px; height: 30px; display: flex; align-items: center; padding: 0 4px; color: #496169; font-weight: 600; border-bottom: 1px solid #d2dddf; }}
  .trow {{ width: {card_inner_w}px; height: 34px; display: flex; align-items: center; padding: 0 4px; border-bottom: 1px solid #eaf0f1; }}
  .c-chk {{ width: {c_chk_w}px; flex-shrink: 0; white-space: nowrap; }}
  .c-met {{ width: {c_met_w}px; flex-shrink: 0; white-space: nowrap; }}
  .c-tgt {{ width: {c_tgt_w}px; flex-shrink: 0; white-space: nowrap; }}
  .c-res {{ width: {c_res_w}px; flex-shrink: 0; display: block; text-align: left; white-space: nowrap; }}
  .ok {{ color: #1a7f37; font-weight: 600; white-space: nowrap; }}
  .summary {{ width: {inner_w}px; display: flex; gap: {stat_gap}px; height: 96px; margin-top: 16px; }}
  .stat {{ width: {stat_w}px; flex-grow: 1; flex-shrink: 0; height: 96px; padding: 16px 18px; background: #ffffff; border: 1px solid #d2dddf; border-radius: 10px; box-sizing: border-box; }}
  .k {{ font-size: 10px; line-height: 14px; color: #496169; text-transform: uppercase; letter-spacing: 0.04em; margin-bottom: 10px; white-space: nowrap; }}
  .v {{ font-size: 22px; line-height: 26px; font-weight: 700; white-space: nowrap; }}
  @media (prefers-color-scheme: dark) {{
    body, .page {{ background: {page_bg}; color: #eef3f5; }}
    .header {{ border-bottom-color: #2c3842; }}
    .badge {{ color: #4cc96d; background: #163020; }}
    .card, .stat {{ background: #1b252e; border-color: #2c3842; }}
    .thead {{ color: #9db2bc; border-bottom-color: #2c3842; }}
    .trow {{ border-bottom-color: #232d36; }}
    .k {{ color: #9db2bc; }}
    .ok {{ color: #4cc96d; }}
  }}
</style></head>
<body><div class="page">
  <div class="header"><h1>Live Telemetry</h1><div class="badge">Pane 2 · Split</div></div>
  <div class="card">
    <h2>CI Invariant Checks</h2>
    <div class="tbl">
      <div class="thead"><div class="c-chk">Check</div><div class="c-met">Metric</div><div class="c-tgt">Target</div><div class="c-res">Result</div></div>
      <div class="trow"><div class="c-chk">Toolbar Height</div><div class="c-met">56 px</div><div class="c-tgt">&lt;= 96 px</div><div class="c-res ok">PASS</div></div>
      <div class="trow"><div class="c-chk">Viewport Ratio</div><div class="c-met">0.765</div><div class="c-tgt">&gt;= 0.650</div><div class="c-res ok">PASS</div></div>
      <div class="trow"><div class="c-chk">WCAG Contrast</div><div class="c-met">10.9 : 1</div><div class="c-tgt">&gt;= 4.5 : 1</div><div class="c-res ok">PASS</div></div>
      <div class="trow"><div class="c-chk">Sibling Overlaps</div><div class="c-met">0</div><div class="c-tgt">0</div><div class="c-res ok">PASS</div></div>
    </div>
  </div>
  <div class="summary"><div class="stat"><div class="k">Total Frame</div><div class="v">8.0 ms</div></div><div class="stat"><div class="k">Arena Memory</div><div class="v">4.2 MB</div></div></div>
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
    if !cli.scale.is_finite() || cli.scale <= 0.0 {
        return Err(format!(
            "invalid --scale {}; must be finite and > 0.0",
            cli.scale
        ));
    }
    let dark_dir = cli.out_dir.join("dark");
    let light_dir = cli.out_dir.join("light");
    fs::create_dir_all(&dark_dir).map_err(|e| format!("create dark dir: {e}"))?;
    fs::create_dir_all(&light_dir).map_err(|e| format!("create light dir: {e}"))?;

    let font_bytes = resolve_bundled_orlo_font(None, 400, false);
    let all_shots = match cli.suite {
        Suite::Showcase => showcase_shots(),
        Suite::Extended => extended_page_shots(),
        Suite::All => {
            let mut shots = showcase_shots();
            shots.extend(extended_page_shots());
            shots
        }
    };
    let shots: Vec<ShowcaseShot> = all_shots
        .into_iter()
        .filter(|shot| match &cli.filter {
            Some(filter) => shot.slug.contains(filter.as_str()),
            None => true,
        })
        .collect();

    if shots.is_empty() {
        return Err("no screenshot shots matched filter".to_owned());
    }

    let resolved_backend = resolve_backend(cli.backend);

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
        backend: resolved_backend,
        width: (cli.width as f32 * cli.scale).round().max(1.0) as u32,
        height: (cli.height as f32 * cli.scale).round().max(1.0) as u32,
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
    let layout = compute_shell_layout(&state, cli.width, cli.height);
    let color_scheme = match theme {
        ThemeMode::Light => ColorScheme::Light,
        ThemeMode::Dark | ThemeMode::System => ColorScheme::Dark,
    };
    let pane_buf = render_fixture(shot.fixture, &layout, cli.scale, color_scheme, font_bytes)?;
    let web_pane = pane_buf
        .as_ref()
        .map(|(w, h, rgba)| (*w, *h, rgba.as_slice()));
    let pane_sha256 = pane_buf.as_ref().map(|(_, _, rgba)| sha256_hex(rgba));
    let rendered = render_shot_scaled(shot, theme, cli.width, cli.height, cli.scale, web_pane)
        .map_err(|e| format!("{} ({theme:?}): {e}", shot.slug))?;
    Ok((rendered, pane_sha256))
}

fn scale_px(v: u32, scale: f32) -> u32 {
    (v as f32 * scale).round().max(0.0) as u32
}

fn render_fixture(
    fixture: FixtureKind,
    layout: &ShellLayout,
    scale: f32,
    color_scheme: ColorScheme,
    font_bytes: &[u8],
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    let lw = layout.content.width.max(1);
    let lh = layout.content.height.max(1);
    let cw = scale_px(layout.content.width, scale).max(1);
    let ch = scale_px(layout.content.height, scale).max(1);
    match fixture {
        FixtureKind::None => Ok(None),
        FixtureKind::HeroEditorial => {
            let html = hero_editorial_html(lw, lh, color_scheme);
            let rgba = render_html_rgba(&html, lw, lh, cw, ch, scale, color_scheme, font_bytes)?;
            Ok(Some((cw, ch, rgba)))
        }
        FixtureKind::SplitWorkspace => {
            let mut canvas = vec![0u8; (cw as usize).saturating_mul(ch as usize).saturating_mul(4)];
            for (idx, (_, rect)) in layout.panes.iter().enumerate() {
                let plw = rect.width.max(1);
                let plh = rect.height.max(1);
                let pw = scale_px(rect.width, scale).max(1);
                let ph = scale_px(rect.height, scale).max(1);
                let html = if idx == 0 {
                    split_left_html(plw, plh, color_scheme)
                } else {
                    split_right_html(plw, plh, color_scheme)
                };
                let pane_rgba =
                    render_html_rgba(&html, plw, plh, pw, ph, scale, color_scheme, font_bytes)?;
                let dst_x = scale_px(rect.x.saturating_sub(layout.content.x), scale);
                let dst_y = scale_px(rect.y.saturating_sub(layout.content.y), scale);
                blit_into_canvas(&mut canvas, cw, ch, dst_x, dst_y, pw, ph, &pane_rgba);
            }
            Ok(Some((cw, ch, canvas)))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_html_rgba(
    html: &str,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
    scale: f32,
    color_scheme: ColorScheme,
    font_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let dom = parse_html_chunked(html);
    let env = MediaEnv {
        viewport_width: logical_w as f32,
        viewport_height: logical_h as f32,
        color_scheme,
    };
    let styles = compute_styles_with_media(&dom, &env);
    let viewport = Viewport {
        width: logical_w as f32,
        height: logical_h as f32,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let layout = compute_layout(&dom, &styles, viewport);
    let paint_ctx = PaintContext {
        font_bytes: Some(font_bytes),
        ..PaintContext::default()
    };
    let frame = render_rgba_with_resources_scaled(
        &dom, &layout, &styles, &paint_ctx, phys_w, phys_h, scale,
    )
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

fn resolve_backend(requested: Backend) -> &'static str {
    match requested {
        Backend::Cpu => "cpu",
        Backend::Gpu => {
            eprintln!(
                "axp-browser-screenshots: --backend gpu requested, but headless offscreen GPU \
                 rendering requires `axp_browser_shell::render_shot_scaled_gpu` (wrapping \
                 `GpuSharedContext::new_headless` + `emit_gpu_scene_and_hit_map`); falling back \
                 cleanly to CPU"
            );
            "cpu-fallback"
        }
    }
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}
