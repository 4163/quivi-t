use super::{
    emit,
    ole_receive::{cleanup_abandoned_captures, receive, Formats},
    registry,
};
use crate::platform::gdi::ScopedComInit;
use std::{
    cell::{Cell, RefCell},
    sync::{atomic::AtomicBool, Arc, Once},
};
use tauri::Manager;
use windows::core::{implement, AgileReference, Interface, Ref, BOOL};
use windows::Win32::Foundation::{E_ABORT, E_FAIL, HWND, LPARAM, POINTL, S_OK};
use windows::Win32::System::Com::{CoCreateGuid, IDataObject};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::IDataObjectAsyncCapability;
use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;

struct RegisteredTarget {
    owner: String,
    hwnd: HWND,
    _target: IDropTarget,
}

impl Drop for RegisteredTarget {
    fn drop(&mut self) {
        let _ = unsafe { RevokeDragDrop(self.hwnd) };
    }
}

thread_local! {
    static TARGETS: RefCell<Vec<RegisteredTarget>> = const { RefCell::new(Vec::new()) };
}

pub fn install(window: &tauri::WebviewWindow) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    let app = window.app_handle().clone();
    registry::ensure_watchdog(app.clone());
    static CLEANUP: Once = Once::new();
    CLEANUP.call_once(|| {
        std::thread::spawn(cleanup_abandoned_captures);
    });
    let owner = window.label().to_owned();
    window
        .with_webview(move |_| {
            let mut context = InstallContext {
                owner,
                app,
                formats: Formats::cached(),
                targets: Vec::new(),
            };
            unsafe {
                let root = HWND(hwnd as *mut _);
                install_target(root, &mut context);
                let _ = EnumChildWindows(
                    Some(root),
                    Some(install_child),
                    LPARAM(&mut context as *mut _ as isize),
                );
            }
            registry::mark_installed(!context.targets.is_empty());
            TARGETS.with(|targets| targets.borrow_mut().extend(context.targets));
        })
        .map_err(|e| e.to_string())
}

pub fn uninstall(owner: &str) {
    TARGETS.with(|targets| targets.borrow_mut().retain(|target| target.owner != owner));
}

pub fn shutdown() {
    registry::stop_registry();
    TARGETS.with(|targets| targets.borrow_mut().clear());
}

struct InstallContext {
    owner: String,
    app: tauri::AppHandle,
    formats: &'static Formats,
    targets: Vec<RegisteredTarget>,
}

unsafe extern "system" fn install_child(hwnd: HWND, context: LPARAM) -> BOOL {
    install_target(hwnd, &mut *(context.0 as *mut InstallContext));
    BOOL(1)
}

unsafe fn install_target(hwnd: HWND, context: &mut InstallContext) {
    let target: IDropTarget = NativeTarget {
        app: context.app.clone(),
        formats: context.formats,
        hovering: Cell::new(false),
    }
    .into();
    let _ = RevokeDragDrop(hwnd);
    if RegisterDragDrop(hwnd, &target).is_ok() {
        context.targets.push(RegisteredTarget {
            owner: context.owner.clone(),
            hwnd,
            _target: target,
        });
    }
}

unsafe fn set_effect(effect: *mut DROPEFFECT, value: DROPEFFECT) {
    if !effect.is_null() {
        *effect = value;
    }
}

#[implement(IDropTarget)]
struct NativeTarget {
    app: tauri::AppHandle,
    formats: &'static Formats,
    hovering: Cell<bool>,
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for NativeTarget_Impl {
    fn DragEnter(
        &self,
        object: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let accepts = registry::is_available()
            && object.as_ref().is_some_and(|o| self.formats.accepts(o));
        self.hovering.set(accepts);
        unsafe {
            set_effect(
                effect,
                if accepts {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                },
            );
        }
        if accepts {
            emit(&self.app, "entered", None, None);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            set_effect(
                effect,
                if self.hovering.get() {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                },
            );
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.hovering.set(false);
        emit(&self.app, "left", None, None);
        Ok(())
    }

    fn Drop(
        &self,
        object: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.hovering.set(false);
        unsafe {
            set_effect(effect, DROPEFFECT_NONE);
        }
        let Some(object) = object.as_ref() else {
            return Ok(());
        };
        let id = format!("{:?}", unsafe { CoCreateGuid()? });
        let reference = AgileReference::new(object)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        if !registry::begin_drop(id.clone(), cancelled.clone()) {
            return Ok(());
        }
        // Keep browser-managed downloads alive until their data has been consumed.
        let asynchronous = object
            .cast::<IDataObjectAsyncCapability>()
            .ok()
            .filter(|a| unsafe { a.SetAsyncMode(true).is_ok() && a.StartOperation(None).is_ok() });
        let async_reference = asynchronous
            .as_ref()
            .and_then(|a| AgileReference::new(a).ok());
        if asynchronous.is_some() && async_reference.is_none() {
            if let Some(a) = asynchronous {
                let _ = unsafe { a.EndOperation(E_ABORT, None, DROPEFFECT_NONE.0) };
            }
            registry::abort_drop(&id);
            return Ok(());
        }
        emit(&self.app, "accepted", Some(id.clone()), None);
        let app = self.app.clone();
        let formats = self.formats;
        let worker_id = id.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("drop-receive".into())
            .spawn(move || {
                let mut exit_guard = registry::worker_exit_guard(worker_id.clone());
                let result = ScopedComInit::init_mta()
                    .map_err(|e| e.to_string())
                    .and_then(|_apartment| {
                        // Release marshaled owners before this scope's COM apartment.
                        let data_reference = reference;
                        let operation_reference = async_reference;
                        let result = data_reference
                            .resolve()
                            .map_err(|e| e.to_string())
                            .and_then(|object| receive(&object, formats, &cancelled));
                        if let Some(a) = operation_reference.and_then(|a| a.resolve().ok()) {
                            let (code, effect) = if result.is_ok() {
                                (S_OK, DROPEFFECT_COPY.0)
                            } else {
                                (E_FAIL, DROPEFFECT_NONE.0)
                            };
                            let _ = unsafe { a.EndOperation(code, None, effect) };
                        }
                        result
                    });
                let outcome = registry::complete_drop(&worker_id, &cancelled, result);
                exit_guard.disarm();
                match outcome {
                    Some(Ok(())) => emit(&app, "ready", Some(worker_id), None),
                    Some(Err(message)) => emit(&app, "failed", Some(worker_id), Some(message)),
                    None => {}
                }
            })
        {
            if let Some(a) = asynchronous {
                let _ = unsafe { a.EndOperation(E_ABORT, None, DROPEFFECT_NONE.0) };
            }
            registry::abort_drop(&id);
            emit(&self.app, "failed", Some(id), Some(err.to_string()));
            unsafe {
                set_effect(effect, DROPEFFECT_NONE);
            }
            return Ok(());
        }
        unsafe {
            set_effect(effect, DROPEFFECT_COPY);
        }
        Ok(())
    }
}
