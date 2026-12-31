use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_FLAG, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1,
};
use windows::Win32::Graphics::Dxgi::{DXGI_ADAPTER_DESC, IDXGIDevice};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

use crate::error::PlatformContext;
use crate::timeline::TICKS_PER_SECOND;
use crate::{Area, Cursor, Engine, Error, Monitor, Target};

/// Frames Windows may queue between two reads.
const QUEUED_FRAMES: i32 = 2;

/// Live picture of one or more monitors, a region or a window, kept on the graphics card.
#[derive(Debug)]
pub(crate) struct ScreenCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    feeds: Vec<Feed>,
    /// Newest picture; it stays valid while the screen does not change.
    latest: ID3D11Texture2D,
    target: Target,
    width: u32,
    height: u32,
}

/// What Windows captures of one monitor or window.
#[derive(Debug)]
struct Feed {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    has_picture: bool,
    /// The recorded part of the monitor or window.
    area: Area,
    /// Where that part goes in the picture.
    place: (u32, u32),
}

/// One monitor or window before its capture begins.
struct Source {
    item: GraphicsCaptureItem,
    /// `None` is all of it.
    area: Option<Area>,
    place: (u32, u32),
}

/// A [`Source`] whose recorded area is known and valid.
struct Part {
    item: GraphicsCaptureItem,
    area: Area,
    place: (u32, u32),
}

/// Smallest rectangle of the desktop with every monitor in it.
#[derive(Debug, PartialEq, Eq)]
struct Desktop {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}

impl Desktop {
    fn around(monitors: &[Monitor]) -> Option<Self> {
        let left = monitors.iter().map(Monitor::x).min()?;
        let top = monitors.iter().map(Monitor::y).min()?;
        let right = monitors
            .iter()
            .map(|m| m.x() + m.width().cast_signed())
            .max()?;
        let bottom = monitors
            .iter()
            .map(|m| m.y() + m.height().cast_signed())
            .max()?;
        Some(Self {
            left,
            top,
            width: (right - left).cast_unsigned(),
            height: (bottom - top).cast_unsigned(),
        })
    }

    /// Where `monitor` is in the picture.
    fn place(&self, monitor: &Monitor) -> (u32, u32) {
        (
            (monitor.x() - self.left).cast_unsigned(),
            (monitor.y() - self.top).cast_unsigned(),
        )
    }
}

impl ScreenCapture {
    pub(crate) fn start(
        target: &Target,
        cursor: Cursor,
        frame_rate: u32,
        engine: Engine,
    ) -> Result<Self, Error> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .during("starting screen capture")?;
        let of_monitor = |monitor: &Monitor, area, place| {
            // SAFETY: Windows validates the monitor handle and reports stale ones.
            unsafe { interop.CreateForMonitor(monitor.handle()) }
                .map(|item| Source { item, area, place })
                .map_err(|_| Error::MonitorNotFound)
        };
        let origin = (0, 0);
        let sources = match target {
            Target::PrimaryMonitor => vec![of_monitor(&Monitor::primary()?, None, origin)?],
            Target::Monitor(monitor) => vec![of_monitor(monitor, None, origin)?],
            Target::Monitors(monitors) => {
                let desktop = Desktop::around(monitors).ok_or(Error::MonitorNotFound)?;
                monitors
                    .iter()
                    .map(|monitor| of_monitor(monitor, None, desktop.place(monitor)))
                    .collect::<Result<_, _>>()?
            }
            Target::Region(monitor, area) => vec![of_monitor(monitor, Some(*area), origin)?],
            Target::Window(window) => {
                // SAFETY: Windows validates the window handle and reports stale ones.
                let item = unsafe { interop.CreateForWindow(window.handle()) }
                    .map_err(|_| Error::WindowNotFound)?;
                vec![Source {
                    item,
                    area: None,
                    place: origin,
                }]
            }
            Target::Sound(_) => return Err(Error::NoPicture),
        };
        Self::of_sources(sources, target.clone(), cursor, frame_rate, engine)
    }

    fn of_sources(
        sources: Vec<Source>,
        target: Target,
        cursor: Cursor,
        frame_rate: u32,
        engine: Engine,
    ) -> Result<Self, Error> {
        let (device, context) = match engine {
            Engine::GraphicsCard => create_device(),
            Engine::Processor => create_software_device(),
        }
        .during("opening the graphics card")?;
        let software = is_software(&device).during("reading the graphics card")?;
        tracing::info!(software, sources = sources.len(), "screen capture starts");
        let mut parts = Vec::with_capacity(sources.len());
        for source in sources {
            let size = source.item.Size().during("starting screen capture")?;
            let width = size.Width.max(0).cast_unsigned();
            let height = size.Height.max(0).cast_unsigned();
            let area = source.area.unwrap_or(Area {
                x: 0,
                y: 0,
                width,
                height,
            });
            if !area.fits(width, height) {
                return Err(Error::InvalidArea);
            }
            parts.push(Part {
                item: source.item,
                area,
                place: source.place,
            });
        }
        Self::open(device, context, parts, target, cursor, frame_rate)
            .during("starting screen capture")
    }

    fn open(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        parts: Vec<Part>,
        target: Target,
        cursor: Cursor,
        frame_rate: u32,
    ) -> windows::core::Result<Self> {
        let dxgi_device: IDXGIDevice = device.cast()?;
        // SAFETY: `dxgi_device` is a live device.
        let winrt_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }?.cast()?;
        // H.264 stores colour for pairs of pixels, so both sides must be even.
        let side = |end: fn(&Part) -> u32| parts.iter().map(end).max().unwrap_or(0) & !1;
        let width = side(|part| part.place.0 + part.area.width);
        let height = side(|part| part.place.1 + part.area.height);
        let latest = create_texture(&device, width, height, D3D11_BIND_SHADER_RESOURCE)?;
        let feeds = parts
            .into_iter()
            .map(|Part { item, area, place }| {
                // What sticks out of an uneven picture is not copied.
                let area = Area {
                    width: area.width.min(width - place.0),
                    height: area.height.min(height - place.1),
                    ..area
                };
                Feed::start(&winrt_device, &item, area, place, cursor, frame_rate)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            device,
            context,
            winrt_device,
            feeds,
            latest,
            target,
            width,
            height,
        })
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    /// Whether what was being recorded no longer exists.
    pub(crate) fn is_closed(&self) -> bool {
        // The capture item has an event for this, but it needs a message loop.
        match &self.target {
            Target::PrimaryMonitor | Target::Sound(_) => false,
            Target::Monitor(monitor) | Target::Region(monitor, _) => !monitor.is_connected(),
            // The other screens go on; the picture keeps what the lost one showed last.
            Target::Monitors(monitors) => !monitors.iter().any(Monitor::is_connected),
            Target::Window(window) => !window.is_open(),
        }
    }

    /// Position of the top left pixel of the pictures on the desktop.
    pub(crate) fn desktop_origin(&self) -> (i32, i32) {
        match &self.target {
            Target::PrimaryMonitor | Target::Sound(_) => (0, 0),
            Target::Monitor(monitor) => (monitor.x(), monitor.y()),
            Target::Monitors(monitors) => Desktop::around(monitors)
                .map(|desktop| (desktop.left, desktop.top))
                .unwrap_or_default(),
            Target::Region(monitor, area) => (
                monitor.x() + area.x.cast_signed(),
                monitor.y() + area.y.cast_signed(),
            ),
            Target::Window(window) => window.position().unwrap_or_default(),
        }
    }

    pub(crate) fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Picks up the newest picture; returns whether there is one to record yet.
    pub(crate) fn refresh(&mut self) -> Result<bool, Error> {
        for index in 0..self.feeds.len() {
            self.read_frames(index).during("reading the screen")?;
        }
        Ok(self.feeds.iter().all(|feed| feed.has_picture))
    }

    fn read_frames(&mut self, index: usize) -> windows::core::Result<()> {
        let Some(frame) = self.feeds[index].newest_frame()? else {
            return Ok(());
        };
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: the surface of a capture frame is always a Direct3D 11 texture.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }?;
        let size = frame.ContentSize()?;
        let resized = size != self.feeds[index].pool_size;
        if resized {
            // The display mode changed; clear what the new picture will not cover.
            self.clear(index)?;
        }
        let feed = &mut self.feeds[index];
        feed.copy_picture(&self.context, &texture, size, &self.latest);
        feed.has_picture = true;
        frame.Close()?;
        if resized {
            feed.pool.Recreate(
                &self.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                QUEUED_FRAMES,
                size,
            )?;
            feed.pool_size = size;
        }
        Ok(())
    }

    /// Makes the part of one feed black and keeps the others.
    fn clear(&mut self, index: usize) -> windows::core::Result<()> {
        let (width, height) = (self.width, self.height);
        let empty = create_texture(&self.device, width, height, D3D11_BIND_SHADER_RESOURCE)?;
        let old = std::mem::replace(&mut self.latest, empty);
        for (_, feed) in self
            .feeds
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
        {
            let (left, top) = feed.place;
            let area = D3D11_BOX {
                left,
                top,
                front: 0,
                right: left + feed.area.width,
                bottom: top + feed.area.height,
                back: 1,
            };
            // SAFETY: both textures have the same size and format, and contain `area`.
            unsafe {
                self.context.CopySubresourceRegion(
                    &self.latest,
                    0,
                    left,
                    top,
                    0,
                    &old,
                    0,
                    Some(&area),
                );
            }
        }
        Ok(())
    }

    /// Copies the newest picture to memory as rows of red, green and blue bytes.
    pub(crate) fn read_pixels(&self) -> Result<Vec<u8>, Error> {
        read_texture(&self.device, &self.context, &self.latest).during("reading the picture")
    }

    /// Copies the newest picture into `target`, which must have the same size.
    pub(crate) fn copy_to(&self, target: &ID3D11Texture2D) {
        // SAFETY: the writer allocates its textures on this device with this size and format.
        unsafe {
            self.context
                .CopySubresourceRegion(target, 0, 0, 0, 0, &self.latest, 0, None);
        }
    }
}

impl Feed {
    fn start(
        device: &IDirect3DDevice,
        item: &GraphicsCaptureItem,
        area: Area,
        place: (u32, u32),
        cursor: Cursor,
        frame_rate: u32,
    ) -> windows::core::Result<Self> {
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            QUEUED_FRAMES,
            size,
        )?;
        let session = pool.CreateCaptureSession(item)?;
        session.SetIsCursorCaptureEnabled(cursor == Cursor::Visible)?;
        // Both are missing on older Windows versions, where recording still works.
        if let Err(error) = session.SetIsBorderRequired(false) {
            tracing::debug!(%error, "the capture border cannot be hidden");
        }
        let interval = TimeSpan {
            Duration: TICKS_PER_SECOND / i64::from(frame_rate) / 2,
        };
        if let Err(error) = session.SetMinUpdateInterval(interval) {
            tracing::debug!(%error, "capture may be limited to 60 fps");
        }
        session.StartCapture()?;
        Ok(Self {
            pool,
            session,
            pool_size: size,
            has_picture: false,
            area,
            place,
        })
    }

    fn newest_frame(&self) -> windows::core::Result<Option<Direct3D11CaptureFrame>> {
        let mut newest = None;
        loop {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => {
                    if let Some(older) = newest.replace(frame) {
                        older.Close()?;
                    }
                }
                // An empty queue is reported as a null frame with a success code.
                Err(error) if error.code().is_ok() => return Ok(newest),
                Err(error) => return Err(error),
            }
        }
    }

    fn copy_picture(
        &self,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        content: SizeInt32,
        picture: &ID3D11Texture2D,
    ) {
        let end = |content: i32, pool: i32, start: u32, length: u32| {
            content.min(pool).max(0).cast_unsigned().min(start + length)
        };
        let Area {
            x: left,
            y: top,
            width,
            height,
        } = self.area;
        let area = D3D11_BOX {
            left,
            top,
            front: 0,
            right: end(content.Width, self.pool_size.Width, left, width),
            bottom: end(content.Height, self.pool_size.Height, top, height),
            back: 1,
        };
        if area.right <= left || area.bottom <= top {
            return;
        }
        let (x, y) = self.place;
        // SAFETY: both textures belong to this device, share a format, and contain `area`.
        unsafe {
            context.CopySubresourceRegion(picture, 0, x, y, 0, texture, 0, Some(&area));
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        if let Err(error) = self.session.Close().and_then(|()| self.pool.Close()) {
            tracing::warn!(%error, "screen capture did not close cleanly");
        }
    }
}

/// Names the graphics card to use for tests: `software`, or part of its name.
const GRAPHICS_VARIABLE: &str = "CADRAGE_GRAPHICS";

/// Opens the main graphics card, or the slower software one of Windows if there is none.
pub(crate) fn create_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    match std::env::var(GRAPHICS_VARIABLE) {
        Ok(name) if name == "software" => create_software_device(),
        Ok(name) => open_device(Some(&adapter(&name)?), D3D_DRIVER_TYPE_UNKNOWN),
        Err(_) => open_device(None, D3D_DRIVER_TYPE_HARDWARE).or_else(|error| {
            tracing::warn!(%error, "no graphics card can be used, so the processor draws");
            create_software_device()
        }),
    }
}

/// Opens the graphics card of Windows that only uses the processor.
pub(crate) fn create_software_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)>
{
    open_device(None, D3D_DRIVER_TYPE_WARP)
}

fn adapter(name: &str) -> windows::core::Result<IDXGIAdapter1> {
    // SAFETY: plain calls; the enumeration ends with an error after the last adapter.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut index = 0;
        loop {
            let adapter = factory.EnumAdapters1(index)?;
            if String::from_utf16_lossy(&adapter.GetDesc1()?.Description).contains(name) {
                return Ok(adapter);
            }
            index += 1;
        }
    }
}

/// Whether the processor does the work of the graphics card.
pub(crate) fn is_software(device: &ID3D11Device) -> windows::core::Result<bool> {
    // Microsoft documents these numbers for its software card.
    const MICROSOFT: (u32, u32) = (0x1414, 0x8c);
    let card = description(device)?;
    Ok((card.VendorId, card.DeviceId) == MICROSOFT)
}

/// What Windows knows about the graphics card of `device`.
pub(crate) fn description(device: &ID3D11Device) -> windows::core::Result<DXGI_ADAPTER_DESC> {
    // SAFETY: plain calls on a live device.
    unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc() }
}

fn open_device(
    adapter: Option<&IDXGIAdapter1>,
    kind: D3D_DRIVER_TYPE,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    let adapter = adapter
        .map(IDXGIAdapter1::cast::<IDXGIAdapter>)
        .transpose()?;
    // The software card has no video hardware, and refuses to be asked for it.
    let video = if kind == D3D_DRIVER_TYPE_WARP {
        D3D11_CREATE_DEVICE_FLAG(0)
    } else {
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT
    };
    // SAFETY: the output pointers are valid, and no software module is requested.
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | video,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device: ID3D11Device = device.expect("a successful call returns the device");
    let context: ID3D11DeviceContext = context.expect("a successful call returns the context");
    // The encoder uses the device from its own threads.
    let multithread: ID3D11Multithread = context.cast()?;
    // SAFETY: plain call on a live interface.
    let _was_protected = unsafe { multithread.SetMultithreadProtected(true) };
    Ok((device, context))
}

pub(crate) fn create_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    usage: D3D11_BIND_FLAG,
) -> windows::core::Result<ID3D11Texture2D> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: usage.0.cast_unsigned(),
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: the description is complete and the output pointer is valid.
    unsafe { device.CreateTexture2D(&description, None, Some(&mut texture)) }?;
    Ok(texture.expect("a successful call returns the texture"))
}

/// Copies a texture to memory as rows of red, green and blue bytes.
pub(crate) fn read_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> windows::core::Result<Vec<u8>> {
    let mut description = D3D11_TEXTURE2D_DESC::default();
    let (mut staging, mut mapped) = (None, D3D11_MAPPED_SUBRESOURCE::default());
    // SAFETY: the staging texture copies the description of `texture`, so sizes match,
    // and the output pointers are valid.
    let staging: ID3D11Texture2D = unsafe {
        texture.GetDesc(&mut description);
        description.Usage = D3D11_USAGE_STAGING;
        description.BindFlags = 0;
        description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0.cast_unsigned();
        device.CreateTexture2D(&description, None, Some(&mut staging))?;
        let staging = staging.expect("a successful call returns the texture");
        context.CopyResource(&staging, texture);
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        staging
    };
    let (width, height) = (description.Width as usize, description.Height as usize);
    let mut pixels = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        // SAFETY: a mapped texture has `height` rows, `RowPitch` bytes apart, each with
        // at least `width` pixels of four bytes.
        let row = unsafe {
            let start = mapped
                .pData
                .cast::<u8>()
                .add(row * mapped.RowPitch as usize);
            std::slice::from_raw_parts(start, width * 4)
        };
        let (row, _) = row.as_chunks::<4>();
        pixels.extend(
            row.iter()
                .flat_map(|[blue, green, red, _]| [*red, *green, *blue]),
        );
    }
    // SAFETY: mapped above, and no slice of the mapping is left.
    unsafe { context.Unmap(&staging, 0) };
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::platform::ComThread;
    use crate::{AppWindow, app_windows};

    #[test]
    fn screens_keep_their_places_on_the_desktop() {
        // The second one is left of the main one, and lower.
        let monitors = [
            Monitor::fake(0, 0, 1920, 1080),
            Monitor::fake(-2560, 200, 2560, 1440),
        ];
        let desktop = Desktop::around(&monitors).expect("there are monitors");
        assert_eq!((desktop.left, desktop.top), (-2560, 0));
        assert_eq!((desktop.width, desktop.height), (4480, 1640));
        assert_eq!(desktop.place(&monitors[0]), (2560, 0));
        assert_eq!(desktop.place(&monitors[1]), (0, 200));
        assert_eq!(Desktop::around(&[]), None);
    }

    /// Needs two open windows, titled "Feed red" and "Feed blue" and filled with that colour.
    #[test]
    #[ignore = "needs two test windows on the screen"]
    fn two_sources_share_one_picture() {
        let _com = ComThread::enter().expect("COM starts");
        let find = |title: &str| -> AppWindow {
            let windows = app_windows();
            let found = windows.into_iter().find(|window| window.title() == title);
            found.unwrap_or_else(|| panic!("{title} is not open"))
        };
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .expect("capture is supported");
        let source = |window: &AppWindow, place| Source {
            // SAFETY: the window was just found.
            item: unsafe { interop.CreateForWindow(window.handle()) }.expect("can be captured"),
            area: Some(Area {
                x: 50,
                y: 50,
                width: 200,
                height: 100,
            }),
            place,
        };
        let (red, blue) = (find("Feed red"), find("Feed blue"));
        let sources = vec![source(&red, (0, 0)), source(&blue, (200, 40))];
        let mut capture = ScreenCapture::of_sources(
            sources,
            Target::Window(red),
            Cursor::Hidden,
            60,
            Engine::default(),
        )
        .expect("capture starts");
        assert_eq!((capture.width(), capture.height()), (400, 140));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !capture.refresh().expect("frames can be read") {
            assert!(Instant::now() < deadline, "no picture came");
            std::thread::sleep(Duration::from_millis(5));
        }
        let check = |capture: &ScreenCapture, blue: [u8; 3]| {
            let pixels = capture.read_pixels().expect("the picture can be read");
            let at = |x: usize, y: usize| &pixels[(y * 400 + x) * 3..][..3];
            assert_eq!(at(100, 50), [255, 0, 0], "the first source is on the left");
            assert_eq!(at(300, 90), blue, "the second one is on the right");
            assert_eq!(at(300, 20), [0, 0, 0], "nothing is above the lower one");
            assert_eq!(at(100, 120), [0, 0, 0], "nothing is below the higher one");
        };
        check(&capture, [0, 0, 255]);
        // As if the second screen changed its resolution.
        capture.clear(1).expect("the picture can be cleared");
        check(&capture, [0, 0, 0]);
    }
}
