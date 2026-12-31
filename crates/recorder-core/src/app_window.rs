use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetShellWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

/// Longest window title to read, in UTF-16 units.
const MAX_TITLE: usize = 256;

/// An open window of another program.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppWindow {
    handle: isize,
    title: String,
}

impl AppWindow {
    /// A window known by its [`id`](Self::id), such as one of this program.
    #[must_use]
    pub fn from_id(id: isize) -> Self {
        Self {
            handle: id,
            title: String::new(),
        }
    }

    /// Number that identifies the window while it stays open.
    #[must_use]
    pub fn id(&self) -> isize {
        self.handle
    }

    /// Text of the title bar.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether the window still exists, even if it is minimized.
    #[must_use]
    pub fn is_open(&self) -> bool {
        // SAFETY: Windows accepts any value here and reports stale handles.
        unsafe { IsWindow(Some(self.handle())) }.as_bool()
    }

    /// The window the user is working in, unless it is the desktop or belongs to this program.
    #[must_use]
    pub fn foreground() -> Option<Self> {
        // SAFETY: takes no input.
        let (front, desktop) = unsafe { (GetForegroundWindow(), GetShellWindow()) };
        if front == desktop {
            return None;
        }
        Self::from_handle(front)
    }

    /// Whether the window covers its whole screen, as games do.
    #[must_use]
    pub fn fills_screen(&self) -> bool {
        let mut window = RECT::default();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        // SAFETY: Windows validates the handle, and both structures are writable.
        let known = unsafe {
            GetWindowRect(self.handle(), &mut window).is_ok()
                && GetMonitorInfoW(
                    MonitorFromWindow(self.handle(), MONITOR_DEFAULTTONEAREST),
                    &mut info,
                )
                .as_bool()
        };
        let screen = info.rcMonitor;
        known
            && window.left <= screen.left
            && window.top <= screen.top
            && window.right >= screen.right
            && window.bottom >= screen.bottom
    }

    /// Top left corner of the visible window on the desktop, without its shadow.
    pub(crate) fn position(&self) -> Option<(i32, i32)> {
        let mut frame = RECT::default();
        // SAFETY: the attribute is a rectangle and the size matches.
        unsafe {
            DwmGetWindowAttribute(
                self.handle(),
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut frame).cast(),
                size_of::<RECT>() as u32,
            )
        }
        .ok()?;
        Some((frame.left, frame.top))
    }

    pub(crate) fn handle(&self) -> HWND {
        HWND(self.handle as *mut _)
    }

    fn from_handle(handle: HWND) -> Option<Self> {
        let mut title = [0; MAX_TITLE];
        let mut process = 0;
        // SAFETY: Windows validates window handles, and every buffer is writable.
        let (length, style, usable) = unsafe {
            GetWindowThreadProcessId(handle, Some(&mut process));
            (
                GetWindowTextW(handle, &mut title),
                GetWindowLongW(handle, GWL_EXSTYLE).cast_unsigned(),
                IsWindowVisible(handle).as_bool()
                    && !IsIconic(handle).as_bool()
                    && process != GetCurrentProcessId(),
            )
        };
        let title = String::from_utf16_lossy(&title[..usize::try_from(length).unwrap_or(0)]);
        (usable
            && !title.trim().is_empty()
            && style & WS_EX_TOOLWINDOW.0 == 0
            && !is_cloaked(handle))
        .then_some(Self {
            handle: handle.0 as isize,
            title,
        })
    }
}

/// Whether Windows hides the window, as it does with suspended apps.
fn is_cloaked(handle: HWND) -> bool {
    let mut cloaked = 0_u32;
    // SAFETY: the attribute is a 32-bit value and the size matches.
    let result = unsafe {
        DwmGetWindowAttribute(
            handle,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    result.is_ok() && cloaked != 0
}

/// Lists windows of other programs that can be recorded, front to back.
#[must_use]
pub fn app_windows() -> Vec<AppWindow> {
    unsafe extern "system" fn collect(handle: HWND, handles: LPARAM) -> BOOL {
        // SAFETY: `handles` is the vector passed below, borrowed only by this callback.
        let handles = unsafe { &mut *(handles.0 as *mut Vec<HWND>) };
        handles.push(handle);
        true.into()
    }

    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: the callback runs only during this call, while `handles` is alive.
    if let Err(error) = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut handles as isize)) } {
        tracing::warn!(%error, "Windows did not list every window");
    }
    handles
        .into_iter()
        .filter_map(AppWindow::from_handle)
        .collect()
}
