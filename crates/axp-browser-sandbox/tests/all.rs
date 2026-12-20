//! Consolidated integration smoke tests for `axp-browser-sandbox`.

use axp_browser_sandbox::{
    KERNEL_SETUP_ORDER, SandboxApplyOptions, SandboxProfile, SandboxStage,
    parse_proc_status_threads,
};

#[test]
fn sandbox_profile_enforces_kernel_order() {
    let profile = SandboxProfile::default();
    assert_eq!(profile.stages(), KERNEL_SETUP_ORDER);
    assert_eq!(profile.stages().len(), 6);
    assert_eq!(profile.stages()[5], SandboxStage::InstallSeccomp);
    if cfg!(target_os = "linux") {
        assert!(profile.check().is_ok());
    }
}

#[test]
fn strict_apply_options_preserve_kernel_setup_order() {
    let options = SandboxApplyOptions::strict();
    assert_eq!(options.planned_stages().as_slice(), KERNEL_SETUP_ORDER);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn seccomp_filter_compiles_for_strict_profile_and_rejects_unix_sockets() {
    let profile = SandboxProfile::default();
    let program = axp_browser_sandbox::build_renderer_seccomp_filter(&profile)
        .expect("default profile must compile a seccomp-bpf program");
    assert!(!program.is_empty());

    let insecure = SandboxProfile {
        deny_unix_sockets: false,
        ..SandboxProfile::default()
    };
    assert!(axp_browser_sandbox::build_renderer_seccomp_filter(&insecure).is_err());

    let jit_profile = SandboxProfile {
        allow_jit: true,
        ..SandboxProfile::default()
    };
    let jit_program = axp_browser_sandbox::build_renderer_seccomp_filter(&jit_profile)
        .expect("jit profile must compile a seccomp-bpf program");
    assert!(!jit_program.is_empty());
    // Default interpreter-only profile compiles extra BPF instructions restricting PROT_EXEC.
    assert!(program.len() > jit_program.len());
}

#[test]
fn parse_proc_status_threads_enforces_single_threaded() {
    assert_eq!(
        parse_proc_status_threads("Name:\taxp-renderer\nThreads:\t1\n"),
        Ok(1)
    );
    assert!(parse_proc_status_threads("Name:\taxp-renderer\nThreads:\t2\n").is_err());
    assert!(parse_proc_status_threads("Name:\taxp-renderer\nThreads:\t0\n").is_err());
    assert!(parse_proc_status_threads("Name:\taxp-renderer\n").is_err());
}

#[test]
fn apply_options_with_expected_parent_pid() {
    let default_opts = SandboxApplyOptions::strict();
    assert_eq!(default_opts.expected_parent_pid, None);

    let bound_opts = default_opts.with_expected_parent_pid(4242);
    assert_eq!(bound_opts.expected_parent_pid, Some(4242));
}

#[test]
fn sandboxr_bridge_policy_and_cross_os_configs() {
    let profile = SandboxProfile::default();
    let policy = axp_browser_sandbox::build_sandboxr_policy(&profile);
    assert!(!policy.allow_network);
    assert!(!policy.allow_subprocesses);
    assert!(!policy.allow_degraded);
    assert_eq!(
        policy.memory_limit_bytes,
        Some(u64::from(profile.limits.max_heap_mib) * 1024 * 1024)
    );

    let report = axp_browser_sandbox::probe_cross_os_sandbox();
    assert_eq!(report.os, std::env::consts::OS);

    let sbpl = axp_browser_sandbox::generate_seatbelt_profile(&profile)
        .expect("seatbelt profile generation must succeed");
    assert!(sbpl.contains("(deny default)"));
    assert!(!sbpl.contains("(allow network*)"));

    let win = axp_browser_sandbox::build_windows_sandbox_config(&profile);
    assert!(win.use_app_container);
    assert!(win.restricted_token);
    assert!(!win.allow_network_capability);
    assert_eq!(win.active_process_limit, Some(1));

    let insecure = SandboxProfile {
        deny_unix_sockets: false,
        ..SandboxProfile::default()
    };
    assert!(axp_browser_sandbox::apply_cross_os_sandbox(&insecure).is_err());
}
