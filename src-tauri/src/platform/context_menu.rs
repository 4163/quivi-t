use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2Deferral,
    ICoreWebView2_11,
};
use webview2_com::{CoTaskMemPWSTR, ContextMenuRequestedEventHandler, ExecuteScriptCompletedHandler};
use windows::core::{GUID, HRESULT};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

const MAX_DELAY_MS: u32 = 1000;
const TAKE_DELAY_SCRIPT: &str =
    "window.__quivitTakeContextMenuDelay ? window.__quivitTakeContextMenuDelay() : 0";
// Official COM IID for ICoreWebView2_11 (matches webview2-com-sys bindings).
const IID_ICOREWEBVIEW2_11: GUID = GUID::from_u128(0x0be78e56_c193_4051_b943_23b460c08bdb);

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct ComUnknownVtbl {
    query_interface: unsafe extern "system" fn(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT,
}

// webview2-com uses windows-core 0.61 while the crate imports windows 0.62, so
// Interface::cast is not in scope. Query ICoreWebView2_11 directly via the
// standard COM IUnknown vtable slot 0.
unsafe fn query_webview2_11(core: &ICoreWebView2) -> Option<ICoreWebView2_11> {
    const _: () =
        assert!(std::mem::size_of::<ICoreWebView2>() == std::mem::size_of::<*mut c_void>());
    const _: () =
        assert!(std::mem::size_of::<ICoreWebView2_11>() == std::mem::size_of::<*mut c_void>());
    let raw: *mut c_void = std::mem::transmute_copy(core);
    if raw.is_null() {
        return None;
    }
    let vtbl = *(raw as *const *const ComUnknownVtbl);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = ((*vtbl).query_interface)(raw, &IID_ICOREWEBVIEW2_11, &mut out);
    if hr.is_ok() && !out.is_null() {
        Some(std::mem::transmute_copy(&out))
    } else {
        None
    }
}

struct PendingMenu {
    generation: u64,
    args: ICoreWebView2ContextMenuRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    timer_id: usize,
}

#[derive(Default)]
struct ContextMenuState {
    webview: Option<ICoreWebView2_11>,
    token: i64,
    pending: Option<PendingMenu>,
}

thread_local! {
    static STATE: RefCell<ContextMenuState> = RefCell::new(ContextMenuState::default());
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum ContextMenuVerdict {
    Immediate,
    Suppress,
    Delay(u32),
}

fn parse_verdict(raw: &str) -> ContextMenuVerdict {
    match raw.trim().parse::<f64>().ok().filter(|value| value.is_finite()) {
        Some(value) if value < 0.0 => ContextMenuVerdict::Suppress,
        Some(value) if value > 0.0 => {
            ContextMenuVerdict::Delay((value.ceil() as u32).min(MAX_DELAY_MS))
        }
        _ => ContextMenuVerdict::Immediate,
    }
}

fn finish_pending(pending: PendingMenu, handled: bool) {
    unsafe {
        if pending.timer_id != 0 {
            let _ = KillTimer(None, pending.timer_id);
        }
        if handled {
            let _ = pending.args.SetHandled(true);
        }
        let _ = pending.deferral.Complete();
    }
}

fn complete_pending(handled: bool) {
    let pending = STATE.with(|state| state.borrow_mut().pending.take());
    if let Some(pending) = pending {
        finish_pending(pending, handled);
    }
}

unsafe extern "system" fn timer_proc(_hwnd: HWND, _msg: u32, timer_id: usize, _time: u32) {
    let _ = KillTimer(None, timer_id);
    let pending = STATE.with(|state| {
        let mut s = state.borrow_mut();
        if s.pending.as_ref().map(|p| p.timer_id) == Some(timer_id) {
            s.pending.take()
        } else {
            None
        }
    });
    if let Some(mut pending) = pending {
        pending.timer_id = 0;
        let stale = GENERATION.load(Ordering::SeqCst) != pending.generation;
        finish_pending(pending, stale);
    }
}

pub fn install(window: &tauri::WebviewWindow) -> Result<(), String> {
    window
        .with_webview(|wv| {
            let Ok(core) = (unsafe { wv.controller().CoreWebView2() }) else {
                return;
            };
            let Some(core11) = (unsafe { query_webview2_11(&core) }) else {
                return;
            };

            let handler = ContextMenuRequestedEventHandler::create(Box::new(|webview, args| {
                let (Some(webview), Some(args)) = (webview, args) else {
                    return Ok(());
                };

                complete_pending(true);
                let expected_gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
                let deferral = unsafe { args.GetDeferral()? };
                let args_clone = args.clone();
                let deferral_clone = deferral.clone();

                let completed = ExecuteScriptCompletedHandler::create(Box::new(move |err, result| {
                    if GENERATION.load(Ordering::SeqCst) != expected_gen {
                        unsafe {
                            let _ = args_clone.SetHandled(true);
                            let _ = deferral_clone.Complete();
                        }
                        return Ok(());
                    }

                    let verdict = if err.is_ok() {
                        parse_verdict(&result)
                    } else {
                        ContextMenuVerdict::Immediate
                    };
                    let delay_ms = match verdict {
                        ContextMenuVerdict::Suppress => {
                            unsafe {
                                let _ = args_clone.SetHandled(true);
                                let _ = deferral_clone.Complete();
                            }
                            return Ok(());
                        }
                        ContextMenuVerdict::Immediate => {
                            unsafe {
                                let _ = deferral_clone.Complete();
                            }
                            return Ok(());
                        }
                        ContextMenuVerdict::Delay(ms) => ms,
                    };

                    complete_pending(true);
                    let timer_id = unsafe { SetTimer(None, 0, delay_ms, Some(timer_proc)) };
                    if timer_id == 0 {
                        unsafe {
                            let _ = deferral_clone.Complete();
                        }
                        return Ok(());
                    }

                    STATE.with(|state| {
                        state.borrow_mut().pending = Some(PendingMenu {
                            generation: expected_gen,
                            args: args_clone,
                            deferral: deferral_clone,
                            timer_id,
                        });
                    });
                    Ok(())
                }));

                let script = CoTaskMemPWSTR::from(TAKE_DELAY_SCRIPT);
                if unsafe { webview.ExecuteScript(*script.as_ref().as_pcwstr(), &completed) }
                    .is_err()
                {
                    unsafe {
                        let _ = deferral.Complete();
                    }
                }
                Ok(())
            }));

            let mut token = 0i64;
            if unsafe { core11.add_ContextMenuRequested(&handler, &mut token) }.is_ok() {
                STATE.with(|state| {
                    let mut s = state.borrow_mut();
                    s.webview = Some(core11);
                    s.token = token;
                });
            }
        })
        .map_err(|e| e.to_string())
}

pub fn cancel(app: &tauri::AppHandle) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let _ = app.run_on_main_thread(|| {
        complete_pending(true);
    });
}

pub fn shutdown() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    complete_pending(true);
    let reg = STATE.with(|state| {
        let mut s = state.borrow_mut();
        s.webview.take().map(|webview| (webview, s.token))
    });
    if let Some((webview, token)) = reg {
        unsafe {
            let _ = webview.remove_ContextMenuRequested(token);
        }
    }
}

#[cfg(test)]
#[path = "../tests/context_menu_tests.rs"]
mod tests;
