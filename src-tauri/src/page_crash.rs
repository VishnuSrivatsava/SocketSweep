//! Reload a window whose page process died, so the new page takes back every
//! connected phone through `adopt_sessions` instead of leaving the window
//! broken while the phones' sessions keep running. macOS uses Tauri's own
//! `on_web_content_process_terminate` hook (see `run`); Tauri has no such hook
//! on Windows or Linux, so these reach the platform webview directly.

/// Watches `window`'s page process and reloads the page when it dies.
#[cfg(any(windows, target_os = "linux"))]
pub fn reload_on_crash<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    if let Err(error) = window.with_webview(watch) {
        eprintln!("Cannot watch the window's page process: {error}");
    }
}

/// WebKitGTK leaves the window blank after its web process crashes.
#[cfg(target_os = "linux")]
fn watch(webview: tauri::webview::PlatformWebview) {
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt};
    webview.inner().connect_web_process_terminated(|view, reason| {
        // Termination the app asked for (such as at exit) is not a crash.
        if matches!(reason, WebProcessTerminationReason::Crashed | WebProcessTerminationReason::ExceededMemoryLimit) {
            eprintln!("The window's page process ended ({reason:?}); reloading the window");
            view.reload();
        }
    });
}

/// WebView2 starts a new render process and shows its own error page after
/// the old one exits; reloading loads the app again instead.
#[cfg(windows)]
fn watch(webview: tauri::webview::PlatformWebview) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    };
    use webview2_com::ProcessFailedEventHandler;
    let handler = ProcessFailedEventHandler::create(Box::new(|sender, args| {
        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: both interfaces are live for this callback, which WebView2
        // runs on the window's UI thread.
        unsafe {
            args.ProcessFailedKind(&mut kind)?;
            // Only the page's own render process. A browser-process failure
            // needs a new webview, and an unresponsive page may recover.
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                eprintln!("The window's page process ended; reloading the window");
                sender.Reload()?;
            }
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: `with_webview` runs this on the UI thread that owns the controller.
    let result = unsafe {
        webview
            .controller()
            .CoreWebView2()
            .and_then(|core| core.add_ProcessFailed(&handler, &mut token))
    };
    if let Err(error) = result {
        eprintln!("Cannot watch the window's page process: {error}");
    }
}
