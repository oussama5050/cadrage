use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Factory,
    ID2D1RenderTarget,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VK_TO_CHAR, MapVirtualKeyW, VIRTUAL_KEY, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LBUTTON, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_OEM_1, VK_OEM_8, VK_OEM_102, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT,
    VK_RMENU, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::{Interface as _, Result, w};
use windows_numerics::Vector2;

/// Which keys and clicks appear in the video.
///
/// Plain letters and digits never do, so passwords and messages stay private.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputDisplay {
    /// Whether to show shortcuts and keys such as Enter.
    pub keys: Option<KeyNames>,
    /// Whether to mark mouse clicks.
    pub clicks: Clicks,
    /// Colour behind the keys and around the marks.
    pub shade: Shade,
    /// Shortcuts to leave out, such as the ones that control the recording. Written like
    /// `Ctrl+Alt+Shift+Win+F9`, with the parts in this order.
    pub hidden: Vec<String>,
}

/// Dark colour that keeps keys and marks visible on bright pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Shade {
    /// Dark green.
    #[default]
    Pine,
    /// Almost black.
    Charcoal,
}

impl Shade {
    const fn color(self, alpha: f32) -> D2D1_COLOR_F {
        match self {
            Self::Pine => color(0.07, 0.25, 0.247, alpha),
            Self::Charcoal => color(0.086, 0.086, 0.094, alpha),
        }
    }
}

/// Language of key names in the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum KeyNames {
    /// Shift, Enter, Page Up.
    #[default]
    English,
    /// Maj, Entrée, Page préc.
    French,
}

/// Whether mouse clicks are marked in the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Clicks {
    /// Clicks look like in the original.
    #[default]
    Plain,
    /// A ring grows around the pointer.
    Ring,
    /// Four corners close in on the pointer, like a camera that focuses.
    Focus,
    /// Short lines fly away from the pointer.
    Sparks,
}

/// Time a key stays visible after it was pressed.
const KEY_TIME: Duration = Duration::from_millis(1_400);
/// Time the mark of a click stays. The preview in the interface copies its movement.
const CLICK_TIME: Duration = Duration::from_millis(550);
/// Part of the time during which things fade.
const FADE: f32 = 0.3;

/// Keys worth showing on their own, with their names in both languages.
const NAMED: &[(VIRTUAL_KEY, &str, &str)] = &[
    (VK_RETURN, "Enter", "Entrée"),
    (VK_ESCAPE, "Esc", "Échap"),
    (VK_TAB, "Tab", "Tab"),
    (VK_DELETE, "Delete", "Suppr"),
    (VK_INSERT, "Insert", "Inser"),
    (VK_HOME, "Home", "Début"),
    (VK_END, "End", "Fin"),
    (VK_PRIOR, "Page Up", "Page préc."),
    (VK_NEXT, "Page Down", "Page suiv."),
    (VK_LEFT, "←", "←"),
    (VK_UP, "↑", "↑"),
    (VK_RIGHT, "→", "→"),
    (VK_DOWN, "↓", "↓"),
];
/// Keys that are part of typing, so they only count together with a modifier.
const TYPED: &[(VIRTUAL_KEY, &str, &str)] = &[
    (VK_SPACE, "Space", "Espace"),
    (VK_BACK, "Backspace", "Retour arrière"),
];

/// Modifiers held down, in the order they are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Modifiers {
    control: bool,
    alt: bool,
    shift: bool,
    windows: bool,
}

impl Modifiers {
    fn current() -> Self {
        Self {
            control: is_down(VK_CONTROL),
            alt: is_down(VK_MENU),
            shift: is_down(VK_SHIFT),
            windows: is_down(VK_LWIN) || is_down(VK_RWIN),
        }
    }

    /// Whether letters with these modifiers are a command and not text.
    fn make_shortcut(self, right_alt: bool) -> bool {
        // The right Alt key writes characters such as @ on many keyboards.
        !right_alt && (self.control || self.alt || self.windows)
    }

    fn write(self, key: &str, separator: &str, names: KeyNames) -> String {
        let shift = match names {
            KeyNames::English => "Shift",
            KeyNames::French => "Maj",
        };
        [
            (self.control, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, shift),
            (self.windows, "Win"),
            (true, key),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect::<Vec<_>>()
        .join(separator)
    }
}

/// Watches keys and clicks and draws them onto pictures.
#[derive(Debug)]
pub(crate) struct InputOverlay {
    settings: InputDisplay,
    keys: Vec<(VIRTUAL_KEY, KeyKind)>,
    /// Keys that were down at the last look.
    held: Vec<VIRTUAL_KEY>,
    shown: Option<(String, Instant)>,
    clicks: Vec<Click>,
    painter: Painter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    /// Named or function key.
    Alone,
    /// Letter, digit or sign.
    Typed,
}

#[derive(Debug)]
struct Click {
    x: i32,
    y: i32,
    at: Instant,
    button: VIRTUAL_KEY,
}

impl InputOverlay {
    /// Returns `None` if nothing should be shown.
    pub(crate) fn new(settings: InputDisplay, height: u32) -> Result<Option<Self>> {
        if settings.keys.is_none() && settings.clicks == Clicks::Plain {
            return Ok(None);
        }
        let mut keys = Vec::new();
        if settings.keys.is_some() {
            keys.extend(NAMED.iter().map(|(key, ..)| (*key, KeyKind::Alone)));
            keys.extend((0..24).map(|number| (VIRTUAL_KEY(VK_F1.0 + number), KeyKind::Alone)));
            keys.extend(TYPED.iter().map(|(key, ..)| (*key, KeyKind::Typed)));
            let signs = (VK_OEM_1.0..=VK_OEM_8.0).chain([VK_OEM_102.0]);
            let letters = (0x30..=0x39).chain(0x41..=0x5A).chain(signs);
            keys.extend(letters.map(|key| (VIRTUAL_KEY(key), KeyKind::Typed)));
        }
        let painter = Painter::new(height, settings.shade)?;
        let mut overlay = Self {
            settings,
            keys,
            held: Vec::new(),
            shown: None,
            clicks: Vec::new(),
            painter,
        };
        // The keys that started the recording are not part of it.
        overlay.watch();
        overlay.shown = None;
        overlay.clicks.clear();
        Ok(Some(overlay))
    }

    /// Notices what was pressed since the last call.
    pub(crate) fn watch(&mut self) {
        let now = Instant::now();
        let modifiers = Modifiers::current();
        let shortcut = modifiers.make_shortcut(is_down(VK_RMENU));
        for index in 0..self.keys.len() {
            let (key, kind) = self.keys[index];
            if self.newly_pressed(key)
                && (kind == KeyKind::Alone || shortcut)
                && let Some(text) = self.describe(key, modifiers)
            {
                self.shown = Some((text, now));
            }
        }
        if self.settings.clicks != Clicks::Plain {
            for button in [VK_LBUTTON, VK_RBUTTON] {
                let mut at = POINT::default();
                // SAFETY: the output pointer is valid.
                if self.newly_pressed(button) && unsafe { GetCursorPos(&mut at) }.is_ok() {
                    let (x, y) = (at.x, at.y);
                    self.clicks.push(Click {
                        x,
                        y,
                        at: now,
                        button,
                    });
                }
            }
        }
        self.clicks.retain(|click| click.at.elapsed() < CLICK_TIME);
        self.shown.take_if(|(_, at)| at.elapsed() >= KEY_TIME);
    }

    fn newly_pressed(&mut self, key: VIRTUAL_KEY) -> bool {
        // SAFETY: takes a plain number.
        let state = unsafe { GetAsyncKeyState(key.0.into()) };
        let was_down = self.held.contains(&key);
        if state < 0 {
            if !was_down {
                self.held.push(key);
            }
            !was_down
        } else {
            self.held.retain(|held| *held != key);
            // The lowest bit reports taps that began and ended between two looks.
            !was_down && state & 1 != 0
        }
    }

    fn describe(&self, key: VIRTUAL_KEY, modifiers: Modifiers) -> Option<String> {
        let names = self.settings.keys?;
        let written = modifiers.write(&key_name(key, KeyNames::English)?, "+", KeyNames::English);
        if self.settings.hidden.contains(&written) {
            return None;
        }
        Some(modifiers.write(&key_name(key, names)?, " + ", names))
    }

    /// Draws onto `picture`, whose top left corner is at `origin` on the desktop.
    pub(crate) fn paint(&self, picture: &ID3D11Texture2D, origin: (i32, i32)) -> Result<()> {
        if self.shown.is_none() && self.clicks.is_empty() {
            return Ok(());
        }
        self.painter.paint(picture, |canvas, painter| {
            for click in &self.clicks {
                let progress = click.at.elapsed().div_duration_f32(CLICK_TIME).min(1.0);
                let center = Vector2 {
                    X: (click.x - origin.0) as f32,
                    Y: (click.y - origin.1) as f32,
                };
                let mark = Mark {
                    center,
                    progress,
                    secondary: click.button == VK_RBUTTON,
                };
                painter.mark(canvas, self.settings.clicks, mark)?;
            }
            if let Some((text, at)) = &self.shown {
                let left = 1.0 - at.elapsed().div_duration_f32(KEY_TIME).min(1.0);
                painter.caption(canvas, text, (left / FADE).min(1.0))?;
            }
            Ok(())
        })
    }
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: takes a plain number.
    unsafe { GetAsyncKeyState(key.0.into()) < 0 }
}

fn key_name(key: VIRTUAL_KEY, names: KeyNames) -> Option<String> {
    if let Some((_, english, french)) = NAMED.iter().chain(TYPED).find(|(named, ..)| *named == key)
    {
        return Some(match names {
            KeyNames::English => (*english).to_owned(),
            KeyNames::French => (*french).to_owned(),
        });
    }
    if (VK_F1.0..VK_F1.0 + 24).contains(&key.0) {
        return Some(format!("F{}", key.0 - VK_F1.0 + 1));
    }
    // Some keyboards write signs with the digit keys, but people still call them by digit.
    if matches!(key.0, 0x30..=0x39 | 0x41..=0x5A) {
        return char::from_u32(key.0.into()).map(String::from);
    }
    // SAFETY: takes plain numbers. The highest bit marks accents that wait for a letter.
    let sign = unsafe { MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_CHAR) } & 0x7FFF_FFFF;
    char::from_u32(sign)
        .filter(|sign| !sign.is_control())
        .map(|sign| sign.to_uppercase().to_string())
}

/// One moment of a click.
#[derive(Debug, Clone, Copy)]
struct Mark {
    center: Vector2,
    /// From 0 to 1.
    progress: f32,
    /// Whether it was the right button.
    secondary: bool,
}

/// Ends of the lines that make up a mark around (0, 0), in font sizes.
fn mark_lines(clicks: Clicks, progress: f32) -> Vec<[(f32, f32); 2]> {
    match clicks {
        Clicks::Plain | Clicks::Ring => Vec::new(),
        Clicks::Focus => {
            let left = 1.0 - (progress / 0.4).min(1.0);
            let side = 0.8 + 0.8 * left * left;
            let arm = 0.45;
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .into_iter()
                .flat_map(|(h, v): (f32, f32)| {
                    let corner = (h * side, v * side);
                    [
                        [corner, (h * (side - arm), v * side)],
                        [corner, (h * side, v * (side - arm))],
                    ]
                })
                .collect()
        }
        Clicks::Sparks => (0..8)
            .map(|number| {
                let (sin, cos) = (number as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                let near = 0.55 + 0.9 * progress;
                let far = near + 0.6 * (1.0 - progress);
                [(cos * near, sin * near), (cos * far, sin * far)]
            })
            .collect(),
    }
}

/// Draws text and shapes on the graphics card.
#[derive(Debug)]
struct Painter {
    factory: ID2D1Factory,
    writer: IDWriteFactory,
    font: IDWriteTextFormat,
    /// Font size in pixels; everything else follows from it.
    size: f32,
    height: f32,
    shade: Shade,
}

const fn color(red: f32, green: f32, blue: f32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: red,
        g: green,
        b: blue,
        a: alpha,
    }
}

impl Painter {
    fn new(height: u32, shade: Shade) -> Result<Self> {
        let height = height as f32;
        let size = (height / 24.0).clamp(14.0, 90.0);
        // SAFETY: plain calls with valid constant strings.
        unsafe {
            let factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = writer.CreateTextFormat(
                w!("Bahnschrift"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en"),
            )?;
            Ok(Self {
                factory,
                writer,
                font,
                size,
                height,
                shade,
            })
        }
    }

    fn paint(
        &self,
        picture: &ID3D11Texture2D,
        draw: impl FnOnce(&ID2D1RenderTarget, &Self) -> Result<()>,
    ) -> Result<()> {
        let surface: IDXGISurface = picture.cast()?;
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // SAFETY: the surface is a live render target texture; `EndDraw` balances
        // `BeginDraw` even if drawing fails.
        unsafe {
            let canvas = self
                .factory
                .CreateDxgiSurfaceRenderTarget(&surface, &properties)?;
            canvas.BeginDraw();
            let drawn = draw(&canvas, self);
            canvas.EndDraw(None, None)?;
            drawn
        }
    }

    fn mark(&self, canvas: &ID2D1RenderTarget, clicks: Clicks, mark: Mark) -> Result<()> {
        let alpha = match clicks {
            // Stays sharp until the corners have arrived.
            Clicks::Focus => ((1.0 - mark.progress) / 0.4).min(1.0),
            _ => 1.0 - mark.progress,
        };
        let paint = if mark.secondary {
            color(0.18, 0.55, 0.9, alpha)
        } else {
            color(0.957, 0.745, 0.173, alpha)
        };
        let radius = self.size * (0.5 + 0.8 * mark.progress);
        let ring = D2D1_ELLIPSE {
            point: mark.center,
            radiusX: radius,
            radiusY: radius,
        };
        let at = |(x, y): (f32, f32)| Vector2 {
            X: mark.center.X + x * self.size,
            Y: mark.center.Y + y * self.size,
        };
        let lines = mark_lines(clicks, mark.progress);
        // The dark line below keeps the mark visible on bright pages.
        let shade = self.shade.color(0.55 * alpha);
        // SAFETY: plain calls between `BeginDraw` and `EndDraw`.
        unsafe {
            for (paint, width) in [(shade, 0.26), (paint, 0.15)] {
                let brush = canvas.CreateSolidColorBrush(&paint, None)?;
                let width = width * self.size;
                if clicks == Clicks::Ring {
                    canvas.DrawEllipse(&ring, &brush, width, None);
                }
                for [from, to] in &lines {
                    canvas.DrawLine(at(*from), at(*to), &brush, width, None);
                }
            }
        }
        Ok(())
    }

    fn caption(&self, canvas: &ID2D1RenderTarget, text: &str, alpha: f32) -> Result<()> {
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: plain calls between `BeginDraw` and `EndDraw`, with valid pointers.
        unsafe {
            let layout = self
                .writer
                .CreateTextLayout(&text, &self.font, 10_000.0, 1_000.0)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let (across, down) = (self.size * 0.8, self.size * 0.4);
            let left = (canvas.GetSize().width - metrics.width) / 2.0;
            let top = self.height - metrics.height - down - self.size * 1.6;
            let plate = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: left - across,
                    top: top - down,
                    right: left + metrics.width + across,
                    bottom: top + metrics.height + down,
                },
                radiusX: self.size * 0.35,
                radiusY: self.size * 0.35,
            };
            let back = canvas.CreateSolidColorBrush(&self.shade.color(0.94 * alpha), None)?;
            let front = canvas.CreateSolidColorBrush(&color(0.97, 0.98, 0.98, alpha), None)?;
            canvas.FillRoundedRectangle(&plate, &back);
            let at = Vector2 { X: left, Y: top };
            canvas.DrawTextLayout(at, &layout, &front, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;

    use super::*;
    use crate::screen_capture::{create_device, create_texture, read_texture};

    #[test]
    fn typing_is_never_a_shortcut() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert!(!Modifiers::default().make_shortcut(false));
        assert!(!shift.make_shortcut(false));
        // The right Alt key also reports Ctrl on keyboards where it writes characters.
        let right_alt = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };
        assert!(!right_alt.make_shortcut(true));
        assert!(right_alt.make_shortcut(false));
    }

    #[test]
    fn shortcuts_are_written_in_a_fixed_order() {
        let all = Modifiers {
            control: true,
            alt: true,
            shift: true,
            windows: true,
        };
        assert_eq!(
            all.write("F9", "+", KeyNames::English),
            "Ctrl+Alt+Shift+Win+F9"
        );
        assert_eq!(
            all.write("S", " + ", KeyNames::French),
            "Ctrl + Alt + Maj + Win + S"
        );
        assert_eq!(
            key_name(VK_PRIOR, KeyNames::French).as_deref(),
            Some("Page préc.")
        );
        assert_eq!(
            key_name(VIRTUAL_KEY(VK_F1.0 + 11), KeyNames::English).as_deref(),
            Some("F12")
        );
    }

    #[test]
    fn marks_leave_the_pointer_visible() {
        for clicks in [Clicks::Focus, Clicks::Sparks] {
            for step in 0..=10 {
                let lines = mark_lines(clicks, step as f32 / 10.0);
                assert_eq!(lines.len(), 8, "{clicks:?}");
                for (x, y) in lines.into_iter().flatten() {
                    let distance = x.hypot(y);
                    assert!((0.5..=2.4).contains(&distance), "{clicks:?} at {distance}");
                }
            }
        }
    }

    #[test]
    fn keys_and_clicks_change_the_picture() {
        let (width, height) = (640, 360);
        let (device, context) = create_device().expect("a graphics card");
        let picture = create_texture(&device, width, height, D3D11_BIND_RENDER_TARGET)
            .expect("room for a picture");
        let settings = InputDisplay {
            keys: Some(KeyNames::French),
            clicks: Clicks::Ring,
            shade: Shade::Pine,
            hidden: Vec::new(),
        };
        let mut overlay = InputOverlay::new(settings, height)
            .expect("Direct2D")
            .expect("something to show");
        overlay.shown = Some(("Ctrl + Maj + É".to_owned(), Instant::now()));
        overlay.clicks = vec![Click {
            x: 1_100,
            y: 90,
            at: Instant::now(),
            button: VK_LBUTTON,
        }];
        overlay
            .paint(&picture, (1_000, 0))
            .expect("a painted picture");

        let pixels = read_texture(&device, &context, &picture).expect("readable pixels");
        let at = |x: usize, y: usize| &pixels[(y * width as usize + x) * 3..][..3];
        assert_eq!(at(5, 5), [0, 0, 0], "the rest stays as it was");
        assert!(at(100 + 8, 90)[0] > 100, "a yellow ring around the click");
        let caption = (0..width as usize).filter(|x| at(*x, 310)[1] > 40).count();
        assert!(
            caption > 100,
            "a caption at the bottom, {caption} pixels wide"
        );
        if let Some(path) = std::env::var_os("CADRAGE_SAVE_PICTURE") {
            std::fs::write(path, &pixels).expect("a writable path");
        }
    }
}
