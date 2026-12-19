//! Consolidated integration smoke tests for `axp-browser-sandbox`.

use axp_browser_sandbox::{
    KERNEL_SETUP_ORDER, RendererLimits, SandboxApplyOptions, SandboxProfile, SandboxStage,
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
        limits: RendererLimits::default(),
    };
    assert!(axp_browser_sandbox::build_renderer_seccomp_filter(&insecure).is_err());
}
