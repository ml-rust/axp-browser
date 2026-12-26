//! `NSAppleEventManager` `kInternetEventClass` / `kAEGetURL` registration.

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos_impl {
    use std::sync::{Arc, Mutex, OnceLock};

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, define_class, msg_send, sel};
    use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSObject, NSString};

    /// Four-character AppleEvent class for internet URL events (`'GURL'`).
    pub(super) const K_INTERNET_EVENT_CLASS: u32 = u32::from_be_bytes(*b"GURL");
    /// Four-character AppleEvent ID for `GetURL` events (`'GURL'`).
    pub(super) const K_AE_GET_URL: u32 = u32::from_be_bytes(*b"GURL");
    /// Four-character AppleEvent parameter keyword for direct object (`'----'`).
    pub(super) const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

    type OpenUrlCallback = Arc<dyn Fn(String) + Send + Sync>;

    static CALLBACK: Mutex<Option<OpenUrlCallback>> = Mutex::new(None);
    static HANDLER_REGISTERED: OnceLock<()> = OnceLock::new();

    struct HandlerIvars;

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "AxpOpenUrlAppleEventHandler"]
        #[ivars = HandlerIvars]
        struct OpenUrlHandler;

        impl OpenUrlHandler {
            #[unsafe(method(handleGetURLEvent:withReplyEvent:))]
            fn handle_get_url_event(
                &self,
                event: Option<&NSAppleEventDescriptor>,
                _reply: Option<&NSAppleEventDescriptor>,
            ) {
                let Some(event) = event else {
                    return;
                };
                // SAFETY: `event` is a valid `NSAppleEventDescriptor` passed by
                // `NSAppleEventManager`, and `paramDescriptorForKeyword:` returns a
                // retained or autoreleased optional `NSAppleEventDescriptor` for `u32` keyword.
                let param: Option<Retained<NSAppleEventDescriptor>> = unsafe {
                    msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT]
                };
                let Some(param) = param else {
                    return;
                };
                let Some(url_ns): Option<Retained<NSString>> = param.stringValue() else {
                    return;
                };
                let url = url_ns.to_string();
                if url.is_empty() {
                    return;
                }
                let callback = CALLBACK.lock().ok().and_then(|guard| guard.clone());
                if let Some(cb) = callback {
                    cb(url);
                }
            }
        }
    );

    impl OpenUrlHandler {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(HandlerIvars);
            // SAFETY: `NSObject`'s designated initializer `init` is valid on an allocated
            // subclass whose ivars were initialized via `set_ivars`.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Install or replace the `kInternetEventClass`/`kAEGetURL` AppleEvent handler.
    pub(super) fn install(callback: OpenUrlCallback) {
        if let Ok(mut guard) = CALLBACK.lock() {
            *guard = Some(callback);
        }

        HANDLER_REGISTERED.get_or_init(|| {
            let handler = OpenUrlHandler::new();
            let manager = NSAppleEventManager::sharedAppleEventManager();
            let manager_ref: &NSAppleEventManager = &manager;
            let handler_obj: &AnyObject = &handler;
            // SAFETY: `manager_ref` is the process-global `NSAppleEventManager` singleton,
            // `handler_obj` implements `handleGetURLEvent:withReplyEvent:`, and leaking
            // `handler` keeps the Objective-C target alive for the process lifetime so
            // `NSAppleEventManager` never invokes a dangling pointer.
            unsafe {
                let _: () = msg_send![
                    manager_ref,
                    setEventHandler: handler_obj,
                    andSelector: sel!(handleGetURLEvent:withReplyEvent:),
                    forEventClass: K_INTERNET_EVENT_CLASS,
                    andEventID: K_AE_GET_URL
                ];
            }
            std::mem::forget(handler);
        });
    }
}

use std::sync::Arc;

/// Install a macOS `NSAppleEventManager` handler for `kInternetEventClass`/`kAEGetURL`
/// events without replacing `winit`'s `NSApplicationDelegate`.
///
/// The supplied `callback` receives each incoming URL string and is typically wired
/// directly to `winit`'s `EventLoopProxy::send_event`. Calling this function again
/// replaces the active callback while keeping the single registered Objective-C target.
///
/// On non-macOS targets, this function is a no-op.
pub fn install_open_url_handler(callback: Arc<dyn Fn(String) + Send + Sync>) {
    #[cfg(target_os = "macos")]
    {
        macos_impl::install(callback);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = callback;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_open_url_handler_accepts_send_sync_callback() {
        let cb: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_url| {});
        install_open_url_handler(cb);
    }
}
