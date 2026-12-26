//! Cross-OS helper for setting the Windows explicit `AppUserModelID`.

use std::io;

/// Set the explicit Windows `AppUserModelID` for the current process so taskbar
/// grouping and shortcut pinning match the installed MSI/Start Menu identity.
///
/// On non-Windows targets, this is a no-op returning `Ok(())`.
pub fn set_current_process_app_user_model_id(app_id: &str) -> io::Result<()> {
    if app_id.is_empty() || app_id.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "AppUserModelID must be non-empty and contain no NUL characters",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        set_windows_app_user_model_id(app_id)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app_id;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn set_windows_app_user_model_id(app_id: &str) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let wide: Vec<u16> = OsStr::new(app_id)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 string that stays live for the call.
    let hr = unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
    if hr < 0 {
        return Err(io::Error::from_raw_os_error(hr));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_or_nul_app_id() {
        assert!(set_current_process_app_user_model_id("").is_err());
        assert!(set_current_process_app_user_model_id("org.mlrust\0browsr").is_err());
    }

    #[test]
    fn accepts_valid_app_id() {
        assert!(set_current_process_app_user_model_id("org.mlrust.browsr").is_ok());
    }
}
