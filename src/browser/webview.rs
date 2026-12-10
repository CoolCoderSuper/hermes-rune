use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rune::{NativeView, Waker};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::{
    Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    WindowsAndMessaging::{GetClientRect, WM_MOVE, WM_NCDESTROY, WM_SETFOCUS, WM_SIZE},
};
use windows::core::{Error, HSTRING, Interface, PCWSTR, Result};

pub(super) struct Factory {
    directory: PathBuf,
    environment: Option<ICoreWebView2Environment>,
    pending: Option<(Instant, Opening)>,
    initialized: bool,
}

enum Opening {
    Environment(u64, Receiver<Result<ICoreWebView2Environment>>),
    Controller(u64, Receiver<Result<WebView>>),
}

pub(super) enum Opened {
    Environment(u64, Result<()>),
    Controller(u64, Result<WebView>),
}

impl Factory {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            environment: None,
            pending: None,
            initialized: false,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.environment = None;
        self.pending = None;
    }

    pub(super) fn start(&mut self, id: u64, slot: &NativeView, wake: &Waker) -> Result<()> {
        if self.busy() {
            return Ok(());
        }
        let opening = if let Some(environment) = &self.environment {
            Self::controller(environment, id, slot.clone(), wake.clone())?
        } else {
            if !self.initialized {
                // WebView2 callbacks and NativeView are both owned by Rune's UI thread.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
                self.initialized = true;
            }
            self.environment(id, wake.clone())?
        };
        self.pending = Some((Instant::now() + Duration::from_secs(15), opening));
        Ok(())
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        self.pending
            .as_ref()
            .map(|(end, _)| end.saturating_duration_since(Instant::now()))
    }

    pub(super) fn poll(&mut self) -> Option<Opened> {
        let (end, opening) = self.pending.as_ref()?;
        let timed_out = Instant::now() >= *end;
        let result = match opening {
            Opening::Environment(id, receiver) => {
                let result = completed(receiver, timed_out)?;
                let result = result.map(|environment| self.environment = Some(environment));
                Opened::Environment(*id, result)
            }
            Opening::Controller(id, receiver) => {
                Opened::Controller(*id, completed(receiver, timed_out)?)
            }
        };
        self.pending = None;
        Some(result)
    }

    fn environment(&self, id: u64, wake: Waker) -> Result<Opening> {
        let (sender, receiver) = mpsc::channel();
        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |status, environment| {
                let _ = sender.send(status.and_then(|_| environment.ok_or_else(Error::empty)));
                wake();
                Ok(())
            },
        ));
        let directory = HSTRING::from(self.directory.as_os_str());
        let options =
            ICoreWebView2EnvironmentOptions::from(CoreWebView2EnvironmentOptions::default());
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &directory,
                &options,
                &handler,
            )?;
        }
        Ok(Opening::Environment(id, receiver))
    }

    fn controller(
        environment: &ICoreWebView2Environment,
        id: u64,
        slot: NativeView,
        wake: Waker,
    ) -> Result<Opening> {
        let handle = slot.window_handle().map_err(|_| Error::empty())?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err(Error::empty());
        };
        let parent = HWND(handle.hwnd.get() as _);
        let (sender, receiver) = mpsc::channel();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                // Keep the parent alive until completion even if the user closed the tab.
                let result = status
                    .and_then(|_| controller.ok_or_else(Error::empty))
                    .and_then(|controller| WebView::new(controller, parent, slot));
                // Dropping an abandoned result closes its controller on this thread.
                let _ = sender.send(result);
                wake();
                Ok(())
            },
        ));
        unsafe {
            environment.CreateCoreWebView2Controller(parent, &handler)?;
        }
        Ok(Opening::Controller(id, receiver))
    }
}

fn completed<T>(receiver: &Receiver<Result<T>>, timed_out: bool) -> Option<Result<T>> {
    match receiver.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) if !timed_out => None,
        Err(_) => Some(Err(Error::empty())),
    }
}

pub(super) struct WebView {
    controller: Box<ICoreWebView2Controller>,
    core: ICoreWebView2,
    parent: HWND,
    _slot: NativeView,
}

impl WebView {
    fn new(controller: ICoreWebView2Controller, parent: HWND, slot: NativeView) -> Result<Self> {
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                let _ = unsafe { controller.Close() };
                return Err(error);
            }
        };
        let view = Self {
            controller: Box::new(controller),
            core,
            parent,
            _slot: slot,
        };
        unsafe {
            view.controller.SetIsVisible(false)?;
            if let Ok(background) = view.controller.cast::<ICoreWebView2Controller2>() {
                background.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    A: 255,
                    R: 20,
                    G: 22,
                    B: 24,
                })?;
            }
            let settings = view.core.Settings()?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreDevToolsEnabled(true)?;
            settings.SetIsZoomControlEnabled(true)?;
            if !SetWindowSubclass(
                parent,
                Some(parent_proc),
                view.subclass_id(),
                view.subclass_id(),
            )
            .as_bool()
            {
                return Err(Error::from_thread());
            }
        }
        resize(parent, &view.controller);
        Ok(view)
    }

    fn subclass_id(&self) -> usize {
        (&*self.controller as *const ICoreWebView2Controller) as usize
    }

    pub(super) fn webview(&self) -> &ICoreWebView2 {
        &self.core
    }

    pub(super) fn set_visible(&self, visible: bool) -> Result<()> {
        if visible {
            resize(self.parent, &self.controller);
            let _ = unsafe { self.controller.NotifyParentWindowPositionChanged() };
        }
        unsafe { self.controller.SetIsVisible(visible) }
    }

    pub(super) fn url(&self) -> Result<String> {
        source(&self.core)
    }

    pub(super) fn load_url(&self, url: &str) -> Result<()> {
        unsafe { self.core.Navigate(&HSTRING::from(url)) }
    }

    pub(super) fn load_html(&self, html: &str) -> Result<()> {
        unsafe { self.core.NavigateToString(&HSTRING::from(html)) }
    }

    pub(super) fn reload(&self) -> Result<()> {
        unsafe { self.core.Reload() }
    }

    pub(super) fn evaluate_script_with_callback(
        &self,
        script: &str,
        callback: impl FnOnce(String) + 'static,
    ) -> Result<()> {
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |status, raw| {
            callback(if status.is_ok() { raw } else { String::new() });
            Ok(())
        }));
        unsafe { self.core.ExecuteScript(&HSTRING::from(script), &handler) }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        // The subclass borrows the boxed controller and must be detached before it drops.
        unsafe {
            let _ = RemoveWindowSubclass(self.parent, Some(parent_proc), self.subclass_id());
            let _ = self.controller.Close();
        }
    }
}

pub(super) fn source(core: &ICoreWebView2) -> Result<String> {
    let mut value = Default::default();
    unsafe {
        core.Source(&mut value)?;
    }
    Ok(take_pwstr(value))
}

fn resize(parent: HWND, controller: &ICoreWebView2Controller) {
    let mut bounds = RECT::default();
    unsafe {
        if GetClientRect(parent, &mut bounds).is_ok() {
            let _ = controller.SetBounds(bounds);
        }
    }
}

unsafe extern "system" fn parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    controller: usize,
) -> LRESULT {
    let controller = unsafe { &*(controller as *const ICoreWebView2Controller) };
    match msg {
        WM_SIZE => resize(hwnd, controller),
        WM_MOVE => {
            let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
        }
        WM_SETFOCUS => {
            let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(parent_proc), id) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
