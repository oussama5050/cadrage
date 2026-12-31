//! Services of Windows Explorer: opening, thumbnails and the Recycle Bin.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{E_FAIL, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_Media_Duration;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    ILCreateFromPathW, ILFree, IShellItem2, IShellItemImageFactory, SHCreateItemFromParsingName,
    SHFILEOPSTRUCTW, SHFileOperationW, SHOpenFolderAndSelectItems, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

/// Thumbnail size, twice what the interface shows so it stays sharp when scaled.
const THUMBNAIL: SIZE = SIZE { cx: 320, cy: 180 };
/// Size of the header before the pixels of a bitmap file.
const BITMAP_HEADER: usize = 14 + size_of::<BITMAPINFOHEADER>();

/// Keeps COM ready on this thread.
struct Com;

impl Com {
    fn new() -> Result<Self> {
        // SAFETY: balanced by `CoUninitialize` on the same thread when dropped.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: only exists after a successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

/// The current date and time in a form that suits file names.
pub(crate) fn local_time() -> String {
    // SAFETY: takes no input.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// Bytes the user may still write to the disk that holds `folder`.
pub(crate) fn free_space(folder: &Path) -> Option<u64> {
    let mut free = 0;
    // SAFETY: the string is null-terminated and the output pointer is valid.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Opens a file, folder or web address in the program Windows uses for it.
pub(crate) fn open(path: &Path) -> Result<()> {
    let _com = Com::new()?;
    let path = HSTRING::from(path);
    // SAFETY: both strings are null-terminated and outlive the call.
    let result = unsafe { ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL) };
    // Values up to 32 are error codes.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(Error::from_thread())
    }
}

/// Shows a file selected in Explorer.
pub(crate) fn reveal(path: &Path) -> Result<()> {
    let _com = Com::new()?;
    // SAFETY: the string is null-terminated; the list is freed after its last use.
    unsafe {
        let item = ILCreateFromPathW(&HSTRING::from(path));
        if item.is_null() {
            return Err(Error::from_thread());
        }
        let shown = SHOpenFolderAndSelectItems(item, None, 0);
        ILFree(Some(item));
        shown
    }
}

/// Moves a file to the Recycle Bin.
pub(crate) fn recycle(path: &Path) -> Result<()> {
    let _com = Com::new()?;
    // The list of files ends with an extra null.
    let from: Vec<u16> = OsStr::encode_wide(path.as_os_str()).chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        // Windows still asks when the drive has no Recycle Bin.
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_NOERRORUI
            | FOF_SILENT
            | FOF_WANTNUKEWARNING)
            .0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` is double null-terminated and outlives the call.
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code == 0 && !operation.fAnyOperationsAborted.as_bool() {
        Ok(())
    } else {
        Err(Error::new(E_FAIL, format!("Explorer returned code {code}")))
    }
}

/// Length of a video, if Windows can tell.
pub(crate) fn duration(path: &Path) -> Option<Duration> {
    let _com = Com::new().ok()?;
    // SAFETY: the string is null-terminated and the key is a constant.
    let ticks = unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        item.GetUInt64(&PKEY_Media_Duration).ok()?
    };
    Some(Duration::from_nanos(ticks.saturating_mul(100)))
}

/// The picture Explorer shows for a video, as a bitmap file.
pub(crate) fn thumbnail(path: &Path) -> Result<Vec<u8>> {
    let _com = Com::new()?;
    // SAFETY: the string is null-terminated and the bitmap is freed after its last use.
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let bitmap = factory.GetImage(THUMBNAIL, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)?;
        let file = bitmap_file(bitmap);
        let _ = DeleteObject(bitmap.into());
        file
    }
}

/// Copies a bitmap into the bytes of a `.bmp` file.
///
/// # Safety
///
/// `bitmap` must be a live bitmap handle.
unsafe fn bitmap_file(bitmap: HBITMAP) -> Result<Vec<u8>> {
    let mut size = BITMAP::default();
    // SAFETY: the buffer has the size that is passed.
    let read = unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut size).cast()),
        )
    };
    let width = usize::try_from(size.bmWidth).unwrap_or(0);
    let height = usize::try_from(size.bmHeight).unwrap_or(0);
    if read == 0 || width == 0 || height == 0 {
        return Err(Error::from_thread());
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.bmWidth,
            biHeight: size.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let length = BITMAP_HEADER + width * height * 4;
    let mut file = vec![0; length];
    // SAFETY: the buffer holds `height` rows of `width` 32-bit pixels after the header.
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(
            screen,
            bitmap,
            0,
            height as u32,
            Some(file[BITMAP_HEADER..].as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        rows
    };
    if rows == 0 {
        return Err(Error::from_thread());
    }
    file[..2].copy_from_slice(b"BM");
    file[2..6].copy_from_slice(&(length as u32).to_le_bytes());
    file[10..14].copy_from_slice(&(BITMAP_HEADER as u32).to_le_bytes());
    file[14..18].copy_from_slice(&(size_of::<BITMAPINFOHEADER>() as u32).to_le_bytes());
    file[18..22].copy_from_slice(&size.bmWidth.to_le_bytes());
    file[22..26].copy_from_slice(&size.bmHeight.to_le_bytes());
    file[26..28].copy_from_slice(&1_u16.to_le_bytes());
    file[28..30].copy_from_slice(&32_u16.to_le_bytes());
    Ok(file)
}
