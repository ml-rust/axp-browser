//! Command dispatch routines for parsed `axp-browser` CLI subcommands.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::cli::Command;

pub(crate) fn dispatch_command(command: Command) -> ExitCode {
    match command {
        Command::Version => {
            println!(
                "axp-browser {} (axp {})",
                env!("CARGO_PKG_VERSION"),
                axp_browser_host::host_protocol_version()
            );
            ExitCode::SUCCESS
        }
        Command::BenchCore { portal, fixture } => {
            crate::bench_core::run_bench_core(&portal, &fixture)
        }
        Command::RendererChild {
            ipc_fd,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            parent_pid,
        } => crate::renderer_child::run_renderer_child(
            ipc_fd,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            parent_pid,
        ),
        Command::Serve {
            socket,
            sideband_socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants: _,
            unsafe_disable_grants,
            mcp,
            mcp_bootstrap_token,
        } => crate::serve::run_serve_with_sideband(
            socket,
            sideband_socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            !unsafe_disable_grants,
            mcp,
            mcp_bootstrap_token,
        ),
        other => dispatch_capture(other),
    }
}

fn dispatch_capture(command: Command) -> ExitCode {
    match command {
        Command::Extract {
            url,
            format,
            output,
            allow_loopback,
            max_nodes,
            proxy,
            browser_headers,
            no_browser_headers,
        } => {
            let use_browser_headers = browser_headers || !no_browser_headers;
            crate::extract::run_extract(
                url,
                format,
                output,
                allow_loopback,
                max_nodes,
                proxy,
                use_browser_headers,
            )
        }
        Command::Attach {
            session,
            socket,
            token,
            max_frames,
            dump_ppm,
            gui,
        } => crate::attach::run_attach(session, socket, token, max_frames, dump_ppm, gui),
        #[cfg(feature = "desktop")]
        Command::Desktop {
            profile,
            url,
            width,
            height,
            allow_loopback,
            allow_degraded_sandbox,
            transport,
        } => crate::desktop::run_desktop_with_transport_override(
            profile,
            url,
            width,
            height,
            allow_loopback,
            allow_degraded_sandbox,
            transport,
        ),
        #[cfg(not(feature = "desktop"))]
        Command::Desktop { .. } => disabled_feature("desktop"),
        Command::Viewer {
            sideband,
            token,
            dump_ppm,
            max_frames,
            input_events,
            send_key,
            send_text,
            click,
        } => dispatch_viewer(
            sideband,
            token,
            dump_ppm,
            max_frames,
            input_events,
            send_key,
            send_text,
            click,
        ),
        Command::Screenshot { .. } | Command::BenchUrl { .. } => dispatch_render_cmd(command),
        other => dispatch_media(other),
    }
}

fn dispatch_render_cmd(command: Command) -> ExitCode {
    match command {
        Command::Screenshot {
            url,
            target,
            theme,
            scale,
            sidebar,
            devtools,
            full_page,
            selector,
            width,
            height,
            output,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
        } => crate::screenshot::run_screenshot_with_options(
            url,
            full_page,
            selector,
            output,
            crate::screenshot::ScreenshotOptions {
                target,
                theme,
                scale,
                sidebar,
                devtools,
                width,
                height,
                allow_loopback,
                allow_degraded_sandbox,
                proxy,
                browser_headers,
            },
        ),
        Command::BenchUrl {
            url,
            click,
            wait_for,
            numeric,
            timeout_secs,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock,
            #[cfg(feature = "site-replay")]
            replay_har,
            #[cfg(feature = "site-replay")]
            screenshot_out,
            #[cfg(feature = "site-replay")]
            user_agent,
            #[cfg(feature = "site-replay")]
            clock_start_ms,
            #[cfg(feature = "site-replay")]
            random_seed,
        } => crate::bench_url::run_bench_url(crate::bench_url::BenchUrlOptions {
            url,
            click,
            wait_for,
            numeric,
            timeout_secs,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock,
            #[cfg(feature = "site-replay")]
            replay_har,
            #[cfg(feature = "site-replay")]
            screenshot_out,
            #[cfg(feature = "site-replay")]
            user_agent,
            #[cfg(feature = "site-replay")]
            clock_start_ms,
            #[cfg(feature = "site-replay")]
            random_seed,
        }),
        other => dispatch_media(other),
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_viewer(
    sideband: PathBuf,
    token: String,
    dump_ppm: Option<PathBuf>,
    max_frames: u32,
    input_events: Option<PathBuf>,
    send_key: Vec<String>,
    send_text: Vec<String>,
    click: Vec<String>,
) -> ExitCode {
    let mut events = Vec::new();
    if let Some(path) = input_events {
        match crate::viewer::parse_viewer_input_file(&path) {
            Ok(parsed) => events.extend(parsed),
            Err(err) => {
                eprintln!("axp-browser viewer: {err}");
                return ExitCode::from(2);
            }
        }
    }
    for coord in click {
        match crate::viewer::parse_click_coords(&coord) {
            Ok((x, y)) => {
                events.push(axp_browser_present::ViewerInputEvent::PointerDown { x, y, button: 0 });
                events.push(axp_browser_present::ViewerInputEvent::PointerUp { x, y, button: 0 });
            }
            Err(err) => {
                eprintln!("axp-browser viewer: {err}");
                return ExitCode::from(2);
            }
        }
    }
    for key in send_key {
        events.push(axp_browser_present::ViewerInputEvent::KeyDown { key });
    }
    for text in send_text {
        events.push(axp_browser_present::ViewerInputEvent::TextInput { text });
    }
    crate::viewer::run_viewer_with_input(sideband, token, dump_ppm, max_frames, events)
}

fn dispatch_media(command: Command) -> ExitCode {
    match command {
        #[cfg(feature = "media")]
        Command::Pdf {
            url,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        } => crate::media_cli::run_pdf(
            url,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        ),
        #[cfg(not(feature = "media"))]
        Command::Pdf { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Record {
            url,
            duration_secs,
            fps,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        } => crate::media_cli::run_record(
            url,
            duration_secs,
            fps,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        ),
        #[cfg(not(feature = "media"))]
        Command::Record { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Audio {
            url,
            duration_secs,
            sample_rate,
            output,
            allow_loopback,
        } => crate::media_cli::run_audio(url, duration_secs, sample_rate, output, allow_loopback),
        #[cfg(not(feature = "media"))]
        Command::Audio { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Stream {
            url,
            video,
            audio,
            max_frames,
            fps,
            allow_loopback,
        } => crate::media_cli::run_stream(url, video, audio, max_frames, fps, allow_loopback),
        #[cfg(not(feature = "media"))]
        Command::Stream { .. } => disabled_feature("media"),
        #[cfg(feature = "sync")]
        Command::Sync(args) => crate::sync_cli::run_sync(args),
        #[cfg(feature = "ext")]
        Command::Ext(args) => crate::ext_cli::run_ext(args),
        #[cfg(feature = "ai")]
        Command::Ai(args) => crate::ai_cli::run_ai(args),
        _ => ExitCode::from(2),
    }
}

#[cfg(any(not(feature = "media"), not(feature = "desktop")))]
fn disabled_feature(feature: &str) -> ExitCode {
    eprintln!("{feature} is disabled in this headless build; rebuild with --features {feature}");
    ExitCode::from(2)
}
