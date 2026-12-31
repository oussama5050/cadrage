use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR};

use crate::Error;

/// A connected display.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Monitor {
    handle: isize,
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    refresh_rate: u32,
    primary: bool,
}

impl Monitor {
    /// Windows device name, such as `\\.\DISPLAY1`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Left edge on the virtual desktop, in physical pixels.
    #[must_use]
    pub fn x(&self) -> i32 {
        self.x
    }

    /// Top edge on the virtual desktop, in physical pixels.
    #[must_use]
    pub fn y(&self) -> i32 {
        self.y
    }

    /// Whether the display is still connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        Self::information(self.handle()).is_some()
    }

    /// Width in physical pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in physical pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Refresh rate in hertz.
    #[must_use]
    pub fn refresh_rate(&self) -> u32 {
        self.refresh_rate
    }

    /// Whether this is the main display.
    #[must_use]
    pub fn is_primary(&self) -> bool {
        self.primary
    }

    /// A monitor that is not connected, to test arrangements.
    #[cfg(test)]
    pub(crate) fn fake(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            handle: 0,
            name: String::new(),
            x,
            y,
            width,
            height,
            refresh_rate: 60,
            primary: (x, y) == (0, 0),
        }
    }

    pub(crate) fn handle(&self) -> HMONITOR {
        HMONITOR(self.handle as *mut _)
    }

    pub(crate) fn primary() -> Result<Self, Error> {
        monitors()
            .into_iter()
            .find(Self::is_primary)
            .ok_or(Error::MonitorNotFound)
    }

    fn information(handle: HMONITOR) -> Option<MONITORINFOEXW> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `cbSize` tells Windows that the larger structure is available.
        unsafe { GetMonitorInfoW(handle, (&raw mut info).cast()) }
            .as_bool()
            .then_some(info)
    }

    fn from_handle(handle: HMONITOR) -> Option<Self> {
        let info = Self::information(handle)?;
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: the name is null-terminated by Windows and `mode` is writable.
        let found = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        };
        found.as_bool().then(|| {
            let length = info.szDevice.iter().position(|unit| *unit == 0);
            let name = &info.szDevice[..length.unwrap_or(info.szDevice.len())];
            Self {
                handle: handle.0 as isize,
                name: String::from_utf16_lossy(name),
                x: info.monitorInfo.rcMonitor.left,
                y: info.monitorInfo.rcMonitor.top,
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                refresh_rate: mode.dmDisplayFrequency,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            }
        })
    }
}

/// Lists the connected monitors.
#[must_use]
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        handles: LPARAM,
    ) -> BOOL {
        // SAFETY: `handles` is the vector passed below, borrowed only by this callback.
        let handles = unsafe { &mut *(handles.0 as *mut Vec<HMONITOR>) };
        handles.push(handle);
        true.into()
    }

    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback runs only during this call, while `handles` is alive.
    let listed = unsafe {
        EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize))
    };
    if !listed.as_bool() {
        tracing::warn!("Windows did not list every monitor");
    }
    handles
        .into_iter()
        .filter_map(Monitor::from_handle)
        .collect()
}
