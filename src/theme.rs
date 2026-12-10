//! Lightweight Win32 Fluent theme detection, Windows 11 Acrylic/Mica backdrop
//! integration via DWM, 60fps easing tweens, and a premultiplied-alpha 32-bit
//! BGRA software canvas with halo-free anti-aliased text.
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_TABBEDWINDOW,
    DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    FillRect, GdiAlphaBlend, GdiFlush, GetDC, GetMonitorInfoW, GetStockObject,
    GetTextExtentPoint32W, MonitorFromPoint, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    AC_SRC_ALPHA, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, BLENDFUNCTION,
    CLEARTYPE_NATURAL_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH,
    HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Controls::MARGINS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

#[derive(Clone, Copy)]
pub struct HitBox<T: Copy> {
    pub rect: Rect,
    pub id: T,
}

pub fn hit_test<T: Copy>(boxes: &[HitBox<T>], x: i32, y: i32) -> Option<T> {
    boxes.iter().rev().find(|b| b.rect.contains(x, y)).map(|b| b.id)
}

#[derive(Clone, Copy, Debug)]
pub struct Tween {
    pub cur: f32,
    pub start: f32,
    pub target: f32,
    pub started: Option<Instant>,
    pub duration_ms: u32,
}

impl Tween {
    pub fn new(initial: f32) -> Self {
        Self {
            cur: initial,
            start: initial,
            target: initial,
            started: None,
            duration_ms: 160,
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.cur = val;
        self.start = val;
        self.target = val;
        self.started = None;
    }

    pub fn set_target(&mut self, target: f32, duration_ms: u32) {
        if (self.target - target).abs() < 0.001 {
            return;
        }
        self.start = self.cur;
        self.target = target;
        self.duration_ms = duration_ms.max(1);
        self.started = Some(Instant::now());
    }

    pub fn tick(&mut self) -> bool {
        let Some(t0) = self.started else {
            return false;
        };
        let elapsed = t0.elapsed().as_secs_f32() * 1000.0;
        let raw = (elapsed / self.duration_ms as f32).clamp(0.0, 1.0);
        let eased = ease_out_cubic(raw);
        self.cur = self.start + (self.target - self.start) * eased;
        if raw >= 1.0 {
            self.cur = self.target;
            self.started = None;
            false
        } else {
            true
        }
    }

    pub fn active(&self) -> bool {
        self.started.is_some()
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

pub fn lerp_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |ca: u32, cb: u32| -> u32 {
        (ca as f32 + (cb as f32 - ca as f32) * t).round().clamp(0.0, 255.0) as u32
    };
    let r = mix((a >> 16) & 0xFF, (b >> 16) & 0xFF);
    let g = mix((a >> 8) & 0xFF, (b >> 8) & 0xFF);
    let bl = mix(a & 0xFF, b & 0xFF);
    (r << 16) | (g << 8) | bl
}

/// `legacy_present = true` in `mousebatt.ini`: use the old two-step way of putting a
/// frame on a translucent window (kept in case a graphics driver dislikes the
/// single copy).
static LEGACY_PRESENT: AtomicBool = AtomicBool::new(false);

pub fn set_legacy_present(on: bool) {
    LEGACY_PRESENT.store(on, Ordering::Relaxed);
}

/// Linear blend of two alpha values (`t` = 0 gives `a`, 1 gives `b`).
pub fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Backdrop {
    None,
    Mica,
    MicaAlt,
    Acrylic,
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_light: bool,
    pub bg: u32,
    pub card: u32,
    pub well: u32,
    pub border: u32,
    pub hover: u32,
    pub active_row: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub success: u32,
    pub danger: u32,
    pub toggle_off: u32,
    pub knob: u32,
    // Translucent glass overlays for Windows 11 Acrylic / Mica backdrops
    pub glass_bg_alpha: u8,
    pub glass_card_alpha: u8,
    pub glass_well_alpha: u8,
    pub glass_border: u32,
    pub glass_border_alpha: u8,
    pub glass_hover: u32,
    pub glass_hover_alpha: u8,
    // "Aero glass" look: a colour wash over the backdrop, a glossy reflection
    // and two soft glows, all derived from the accent colour.
    pub aero_top: u32,
    pub aero_top_alpha: u8,
    pub aero_bottom: u32,
    pub aero_bottom_alpha: u8,
    pub gloss_alpha: u8,
    pub glow_a: u32,
    pub glow_b: u32,
    pub glow_alpha: u8,
    /// 1 px light rim just inside the window edge, and its strength.
    pub rim: u32,
    pub rim_alpha: u8,
}

fn read_hkcu_dword(subkey: &str, value: &str) -> Option<u32> {
    let sub = crate::wide(subkey);
    let val = crate::wide(value);
    let mut data: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: wide strings are NUL-terminated for the call; `data` and `size`
    // describe a writable 4-byte REG_DWORD buffer.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    (rc == 0).then_some(data)
}

pub fn apps_use_light_theme() -> bool {
    read_hkcu_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    )
    .is_some_and(|v| v != 0)
}

pub fn transparency_enabled() -> bool {
    read_hkcu_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "EnableTransparency",
    )
    .map_or(true, |v| v != 0)
}

/// Convert `0x00RRGGBB` to Win32 COLORREF (`0x00BBGGRR`).
pub const fn to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    (b << 16) | (g << 8) | r
}

fn luminance(rgb: u32) -> f32 {
    let r = ((rgb >> 16) & 0xFF) as f32;
    let g = ((rgb >> 8) & 0xFF) as f32;
    let b = (rgb & 0xFF) as f32;
    0.299 * r + 0.587 * g + 0.114 * b
}

fn system_accent(is_light: bool) -> u32 {
    if let Some(abgr) = read_hkcu_dword("Software\\Microsoft\\Windows\\DWM", "AccentColor") {
        let rgb = to_colorref(abgr & 0x00FF_FFFF);
        let lum = luminance(rgb);
        if (!is_light && lum >= 95.0) || (is_light && lum <= 165.0) {
            return rgb;
        }
    }
    if is_light {
        0x0067C0
    } else {
        0x4CC2FF
    }
}

pub fn palette() -> Palette {
    let is_light = apps_use_light_theme();
    let accent = system_accent(is_light);
    palette_for(is_light, accent)
}

/// The colours for a theme (`is_light`) and accent colour; `palette()` feeds it
/// the system's current choice.
pub fn palette_for(is_light: bool, accent: u32) -> Palette {
    let accent_text = if luminance(accent) > 150.0 {
        0x101014
    } else {
        0xFFFFFF
    };
    if is_light {
        Palette {
            is_light: true,
            bg: 0xF3F3F7,
            card: 0xFFFFFF,
            well: 0xF6F6FA,
            border: 0xDFDFE6,
            hover: 0xEAEAF0,
            active_row: 0xE6E8F0,
            text: 0x1A1A1F,
            muted: 0x5C5C68,
            accent,
            accent_text,
            success: 0x0F7B0F,
            danger: 0xC42B1C,
            toggle_off: 0xC6C6D0,
            knob: 0xFFFFFF,
            glass_bg_alpha: 112,
            glass_card_alpha: 184,
            glass_well_alpha: 160,
            glass_border: 0x000000,
            glass_border_alpha: 24,
            glass_hover: 0x000000,
            glass_hover_alpha: 16,
            aero_top: lerp_rgb(accent, 0xFFFFFF, 0.55),
            aero_top_alpha: 74,
            aero_bottom: lerp_rgb(accent, 0xFFFFFF, 0.30),
            aero_bottom_alpha: 50,
            gloss_alpha: 78,
            glow_a: lerp_rgb(accent, 0xFFFFFF, 0.25),
            glow_b: 0x62E0CC,
            glow_alpha: 64,
            rim: 0xFFFFFF,
            rim_alpha: 120,
        }
    } else {
        Palette {
            is_light: false,
            bg: 0x1B1B1F,
            card: 0x26262C,
            well: 0x141418,
            border: 0x383842,
            hover: 0x32323A,
            active_row: 0x2E303A,
            text: 0xF5F5F8,
            muted: 0xA2A2B0,
            accent,
            accent_text,
            success: 0x6CCB5F,
            danger: 0xFF6B6B,
            toggle_off: 0x4E4E5A,
            knob: 0xFFFFFF,
            glass_bg_alpha: 78,
            glass_card_alpha: 148,
            glass_well_alpha: 132,
            glass_border: 0xFFFFFF,
            glass_border_alpha: 28,
            glass_hover: 0xFFFFFF,
            glass_hover_alpha: 22,
            aero_top: lerp_rgb(accent, 0x000000, 0.55),
            aero_top_alpha: 92,
            aero_bottom: lerp_rgb(accent, 0x000000, 0.78),
            aero_bottom_alpha: 84,
            gloss_alpha: 34,
            glow_a: accent,
            glow_b: 0x2BD3B0,
            glow_alpha: 52,
            rim: 0xFFFFFF,
            rim_alpha: 46,
        }
    }
}

/// Apply Windows 11 dark/light titlebar, rounded corners, and (if supported)
/// real Acrylic / Mica backdrop with DWM glass margins. Returns `true` when the
/// backdrop is active and translucent rendering should be used.
pub fn apply_dwm_backdrop(
    hwnd: HWND,
    p: &Palette,
    backdrop: Backdrop,
    margins: MARGINS,
) -> bool {
    let dark: i32 = i32::from(!p.is_light);
    let corner: i32 = DWMWCP_ROUND;
    let border: u32 = to_colorref(p.border);
    // SAFETY: `hwnd` is a valid top-level window of ours; each attribute points
    // to a 4-byte integer with matching byte size.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &dark as *const i32 as *const c_void,
            size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corner as *const i32 as *const c_void,
            size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            &border as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }

    if backdrop == Backdrop::None || !transparency_enabled() {
        return false;
    }

    let sb_type: i32 = match backdrop {
        Backdrop::None => return false,
        Backdrop::Mica => DWMSBT_MAINWINDOW,
        Backdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
        Backdrop::Acrylic => DWMSBT_TRANSIENTWINDOW,
    };
    // SAFETY: `hwnd` is our live window; `sb_type` is a 4-byte DWM enum and
    // `margins` is a valid MARGINS struct.
    unsafe {
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &sb_type as *const i32 as *const c_void,
            size_of::<i32>() as u32,
        );
        if hr == 0 {
            DwmExtendFrameIntoClientArea(hwnd, &margins);
            return true;
        }
    }
    false
}

pub fn sc(v: i32, dpi: i32) -> i32 {
    (v * dpi + 48) / 96
}

/// Position a popup of size `(w, h)` near `anchor` (just above or below it),
/// clamped inside the monitor's work area (`rcWork`).
pub fn clamp_to_work_area(anchor: RECT, w: i32, h: i32, margin: i32) -> (i32, i32) {
    let center = POINT {
        x: (anchor.left + anchor.right) / 2,
        y: (anchor.top + anchor.bottom) / 2,
    };
    // SAFETY: `MONITORINFO` has `cbSize` set and receives the work rectangle.
    let work = unsafe {
        let mon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) != 0 {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    };
    let mut x = center.x - w / 2;
    let mut y = anchor.top - h - margin;
    if y < work.top + margin {
        y = anchor.bottom + margin;
    }
    if x + w > work.right - margin {
        x = work.right - margin - w;
    }
    if x < work.left + margin {
        x = work.left + margin;
    }
    if y + h > work.bottom - margin {
        y = work.bottom - margin - h;
    }
    if y < work.top + margin {
        y = work.top + margin;
    }
    (x, y)
}

#[derive(Clone, Copy)]
pub enum FontKind {
    Regular,
    Medium,
    Bold,
    Hero,
    Small,
    Mono,
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub dpi: i32,
    hdc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    pixels: *mut u32,
    // Reusable scratch surface for halo-free premultiplied text over Acrylic/Mica
    text_hdc: HDC,
    text_hbmp: HBITMAP,
    text_old_bmp: HGDIOBJ,
    text_pixels: *mut u32,
    text_w: i32,
    text_h: i32,

    f_regular: HFONT,
    f_medium: HFONT,
    f_bold: HFONT,
    f_hero: HFONT,
    f_small: HFONT,
    f_mono: HFONT,

    // The window background (tint, glows, gloss) never changes between two
    // frames, so it is rendered once and copied: hovering stays cheap.
    bg_cache: Vec<u32>,
    bg_key: u64,
}

fn make_font(pt: i32, weight: i32, face: &str, dpi: i32) -> HFONT {
    // SAFETY: plain integer arguments and a NUL-terminated font face name.
    unsafe {
        CreateFontW(
            -((pt * dpi + 36) / 72),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_NATURAL_QUALITY,
            0,
            crate::wide(face).as_ptr(),
        )
    }
}

fn create_dib(w: i32, h: i32) -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u32)> {
    let mut bmi: BITMAPINFO = unsafe { zeroed() };
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut c_void = null_mut();
    // SAFETY: `screen` is released immediately after creating the compatible
    // DC and DIBSection; `bits` receives the pixel buffer owned by `hbmp`.
    unsafe {
        let screen = GetDC(null_mut());
        let hdc = CreateCompatibleDC(screen);
        let hbmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), screen);
        if hdc.is_null() || hbmp.is_null() || bits.is_null() {
            if !hdc.is_null() {
                DeleteDC(hdc);
            }
            if !hbmp.is_null() {
                DeleteObject(hbmp as HGDIOBJ);
            }
            None
        } else {
            let old = SelectObject(hdc, hbmp as HGDIOBJ);
            Some((hdc, hbmp, old, bits as *mut u32))
        }
    }
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            w: 0,
            h: 0,
            dpi: 96,
            hdc: null_mut(),
            hbmp: null_mut(),
            old_bmp: null_mut(),
            pixels: null_mut(),
            text_hdc: null_mut(),
            text_hbmp: null_mut(),
            text_old_bmp: null_mut(),
            text_pixels: null_mut(),
            text_w: 0,
            text_h: 0,
            f_regular: null_mut(),
            f_medium: null_mut(),
            f_bold: null_mut(),
            f_hero: null_mut(),
            f_small: null_mut(),
            f_mono: null_mut(),
            bg_cache: Vec::new(),
            bg_key: 0,
        }
    }

    fn free_surface(&mut self) {
        // SAFETY: handles belong exclusively to this `Canvas` and are restored before deletion.
        unsafe {
            if !self.hdc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.hdc, self.old_bmp);
                }
                DeleteDC(self.hdc);
            }
            if !self.hbmp.is_null() {
                DeleteObject(self.hbmp as HGDIOBJ);
            }
        }
        self.hdc = null_mut();
        self.hbmp = null_mut();
        self.old_bmp = null_mut();
        self.pixels = null_mut();
        self.w = 0;
        self.h = 0;
    }

    fn free_text_surface(&mut self) {
        // SAFETY: handles belong exclusively to this `Canvas`.
        unsafe {
            if !self.text_hdc.is_null() {
                if !self.text_old_bmp.is_null() {
                    SelectObject(self.text_hdc, self.text_old_bmp);
                }
                DeleteDC(self.text_hdc);
            }
            if !self.text_hbmp.is_null() {
                DeleteObject(self.text_hbmp as HGDIOBJ);
            }
        }
        self.text_hdc = null_mut();
        self.text_hbmp = null_mut();
        self.text_old_bmp = null_mut();
        self.text_pixels = null_mut();
        self.text_w = 0;
        self.text_h = 0;
    }

    fn free_fonts(&mut self) {
        // SAFETY: fonts were created by `make_font` and are not selected when freed.
        unsafe {
            for f in [
                self.f_regular,
                self.f_medium,
                self.f_bold,
                self.f_hero,
                self.f_small,
                self.f_mono,
            ] {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
        self.f_regular = null_mut();
        self.f_medium = null_mut();
        self.f_bold = null_mut();
        self.f_hero = null_mut();
        self.f_small = null_mut();
        self.f_mono = null_mut();
    }

    pub fn ensure(&mut self, w: i32, h: i32, dpi: i32) -> bool {
        let w = w.max(1);
        let h = h.max(1);
        let dpi = dpi.max(96);
        if self.dpi != dpi || self.f_regular.is_null() {
            self.free_fonts();
            self.dpi = dpi;
            self.f_regular = make_font(9, 400, "Segoe UI", dpi);
            self.f_medium = make_font(9, 600, "Segoe UI", dpi);
            self.f_bold = make_font(10, 700, "Segoe UI", dpi);
            self.f_hero = make_font(22, 700, "Segoe UI", dpi);
            self.f_small = make_font(8, 400, "Segoe UI", dpi);
            self.f_mono = make_font(9, 600, "Consolas", dpi);
        }
        if self.w == w && self.h == h && !self.pixels.is_null() {
            return true;
        }
        self.free_surface();
        let Some((hdc, hbmp, old_bmp, pixels)) = create_dib(w, h) else {
            return false;
        };
        self.hdc = hdc;
        self.hbmp = hbmp;
        self.old_bmp = old_bmp;
        self.pixels = pixels;
        self.w = w;
        self.h = h;
        true
    }

    fn ensure_text_surface(&mut self, rw: i32, rh: i32) -> bool {
        let need_w = rw.max(1);
        let need_h = rh.max(1);
        if !self.text_pixels.is_null() && self.text_w >= need_w && self.text_h >= need_h {
            return true;
        }
        let tw = self.text_w.max(need_w).max(256);
        let th = self.text_h.max(need_h).max(64);
        self.free_text_surface();
        let Some((hdc, hbmp, old_bmp, pixels)) = create_dib(tw, th) else {
            return false;
        };
        self.text_hdc = hdc;
        self.text_hbmp = hbmp;
        self.text_old_bmp = old_bmp;
        self.text_pixels = pixels;
        self.text_w = tw;
        self.text_h = th;
        true
    }

    fn slice_mut(&mut self) -> &mut [u32] {
        if self.pixels.is_null() || self.w <= 0 || self.h <= 0 {
            return &mut [];
        }
        // SAFETY: `pixels` points to `w * h` u32s allocated by CreateDIBSection.
        unsafe { std::slice::from_raw_parts_mut(self.pixels, (self.w * self.h) as usize) }
    }

    #[inline]
    pub fn premul(rgb: u32, alpha: u8) -> u32 {
        if alpha == 0 {
            return 0;
        }
        if alpha == 255 {
            return 0xFF00_0000 | (rgb & 0x00FF_FFFF);
        }
        let a = alpha as u32;
        let r = (((rgb >> 16) & 0xFF) * a + 127) / 255;
        let g = (((rgb >> 8) & 0xFF) * a + 127) / 255;
        let b = ((rgb & 0xFF) * a + 127) / 255;
        (a << 24) | (r << 16) | (g << 8) | b
    }

    /// Premultiplied Porter-Duff Source-Over composite.
    #[inline]
    pub fn blend_over(dst: u32, rgb: u32, alpha: u8) -> u32 {
        if alpha == 0 {
            return dst;
        }
        if alpha == 255 {
            return 0xFF00_0000 | (rgb & 0x00FF_FFFF);
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let da = (dst >> 24) & 0xFF;
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;

        let sr = (rgb >> 16) & 0xFF;
        let sg = (rgb >> 8) & 0xFF;
        let sb = rgb & 0xFF;

        let out_a = a + (da * inv + 127) / 255;
        let out_r = (sr * a + dr * inv + 127) / 255;
        let out_g = (sg * a + dg * inv + 127) / 255;
        let out_b = (sb * a + db * inv + 127) / 255;
        (out_a.min(255) << 24) | (out_r.min(255) << 16) | (out_g.min(255) << 8) | out_b.min(255)
    }

    pub fn clear(&mut self, rgb: u32) {
        self.clear_alpha(rgb, 255);
    }

    pub fn clear_alpha(&mut self, rgb: u32, alpha: u8) {
        let px = Self::premul(rgb, alpha);
        self.slice_mut().fill(px);
    }

    fn put_px(&mut self, x: i32, y: i32, rgb: u32, alpha: u8) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha == 0 {
            return;
        }
        let idx = (y * self.w + x) as usize;
        let buf = self.slice_mut();
        buf[idx] = Self::blend_over(buf[idx], rgb, alpha);
    }

    /// Anti-aliased filled rounded rectangle using signed distance to the inner box.
    pub fn fill_rounded_rect(&mut self, r: Rect, radius: i32, rgb: u32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        self.fill_rounded_shader(r, radius, |_| (rgb, alpha));
    }

    /// Rounded rectangle whose colour and opacity depend on the row: `shade(y)`
    /// returns the (rgb, alpha) of canvas row `y`.
    fn fill_rounded_shader<F: Fn(i32) -> (u32, u8)>(&mut self, r: Rect, radius: i32, shade: F) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        let rad = (radius.max(0) as f32).min((r.w.min(r.h) as f32) * 0.5);
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = (r.x + r.w).min(self.w);
        let y1 = (r.y + r.h).min(self.h);
        let left = r.x as f32 + rad;
        let right = (r.x + r.w) as f32 - rad;
        let top = r.y as f32 + rad;
        let bottom = (r.y + r.h) as f32 - rad;
        let stride = self.w;
        let buf = self.slice_mut();

        for y in y0..y1 {
            let (rgb, alpha) = shade(y);
            if alpha == 0 {
                continue;
            }
            let py = y as f32 + 0.5;
            let dy = if py < top {
                top - py
            } else if py > bottom {
                py - bottom
            } else {
                0.0
            };
            let row = (y * stride) as usize;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let dx = if px < left {
                    left - px
                } else if px > right {
                    px - right
                } else {
                    0.0
                };
                let cov = if dx == 0.0 && dy == 0.0 || rad <= 0.0 {
                    1.0
                } else {
                    let dist = (dx * dx + dy * dy).sqrt() - rad;
                    (0.5 - dist).clamp(0.0, 1.0)
                };
                if cov > 0.0 {
                    let a = ((alpha as f32) * cov).round() as u8;
                    buf[row + x as usize] = Self::blend_over(buf[row + x as usize], rgb, a);
                }
            }
        }
    }

    /// Rounded rectangle filled with a top-to-bottom gradient.
    pub fn fill_rounded_vgradient(
        &mut self,
        r: Rect,
        radius: i32,
        top: u32,
        top_alpha: u8,
        bottom: u32,
        bottom_alpha: u8,
    ) {
        let (y_top, h) = (r.y, r.h.max(1) as f32);
        self.fill_rounded_shader(r, radius, move |y| {
            let t = ((y - y_top) as f32 + 0.5) / h;
            (lerp_rgb(top, bottom, t), lerp_u8(top_alpha, bottom_alpha, t))
        });
    }

    /// Glossy "Aero" highlight: white, strongest at the top edge and fading out
    /// at `frac` of the height, a little brighter on the left, clipped to the
    /// rounded rectangle.
    pub fn fill_gloss(&mut self, r: Rect, radius: i32, alpha: u8, frac: f32) {
        if r.w <= 0 || r.h <= 0 || alpha == 0 {
            return;
        }
        let rad = (radius.max(0) as f32).min((r.w.min(r.h) as f32) * 0.5);
        let span = (r.h as f32 * frac.clamp(0.05, 1.0)).max(1.0);
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = (r.x + r.w).min(self.w);
        let y1 = ((r.y as f32 + span).ceil() as i32)
            .min(r.y + r.h)
            .min(self.h);
        let left = r.x as f32 + rad;
        let right = (r.x + r.w) as f32 - rad;
        let top = r.y as f32 + rad;
        let bottom = (r.y + r.h) as f32 - rad;
        let stride = self.w;
        let buf = self.slice_mut();

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let t = ((py - r.y as f32) / span).clamp(0.0, 1.0);
            let fall = (1.0 - t).powf(1.6);
            let dy = if py < top {
                top - py
            } else if py > bottom {
                py - bottom
            } else {
                0.0
            };
            let row = (y * stride) as usize;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let dx = if px < left {
                    left - px
                } else if px > right {
                    px - right
                } else {
                    0.0
                };
                let cov = if dx == 0.0 && dy == 0.0 || rad <= 0.0 {
                    1.0
                } else {
                    let dist = (dx * dx + dy * dy).sqrt() - rad;
                    (0.5 - dist).clamp(0.0, 1.0)
                };
                if cov > 0.0 {
                    let side = 1.0 - 0.45 * ((px - r.x as f32) / r.w as f32).clamp(0.0, 1.0);
                    let a = ((alpha as f32) * fall * side * cov).round() as u8;
                    if a > 0 {
                        buf[row + x as usize] =
                            Self::blend_over(buf[row + x as usize], 0xFFFFFF, a);
                    }
                }
            }
        }
    }

    /// Soft round glow: `alpha` at the centre, fading smoothly to nothing at
    /// `radius`.
    pub fn fill_glow(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32, alpha: u8) {
        if radius <= 1.0 || alpha == 0 {
            return;
        }
        let x0 = ((cx - radius).floor() as i32).max(0);
        let y0 = ((cy - radius).floor() as i32).max(0);
        let x1 = ((cx + radius).ceil() as i32).min(self.w);
        let y1 = ((cy + radius).ceil() as i32).min(self.h);
        let r2 = radius * radius;
        let stride = self.w;
        let buf = self.slice_mut();
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            let row = (y * stride) as usize;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let d2 = dx * dx + dy * dy;
                if d2 >= r2 {
                    continue;
                }
                let t = 1.0 - d2.sqrt() / radius;
                let a = ((alpha as f32) * t * t).round() as u8;
                if a > 0 {
                    buf[row + x as usize] = Self::blend_over(buf[row + x as usize], rgb, a);
                }
            }
        }
    }

    /// Glossy "gel" button face in `rgb`: lighter at the top, a reflection over
    /// the upper half, a darker edge, a light rim just inside it, and (on larger
    /// buttons, 24 px and up) a soft glow of its own colour around it.
    pub fn fill_gel(&mut self, r: Rect, radius: i32, rgb: u32) {
        if r.w <= 2 || r.h <= 2 {
            return;
        }
        if r.h >= 24 {
            for (grow, a) in [(3, 12u8), (2, 20u8), (1, 32u8)] {
                let g = Rect::new(r.x - grow, r.y - grow, r.w + 2 * grow, r.h + 2 * grow);
                self.fill_rounded_rect(g, radius + grow, rgb, a);
            }
        }
        let top = lerp_rgb(rgb, 0xFFFFFF, 0.30);
        let bottom = lerp_rgb(rgb, 0x000000, 0.10);
        self.fill_rounded_vgradient(r, radius, top, 255, bottom, 255);
        let inner = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
        self.fill_gloss(inner, (radius - 1).max(0), 110, 0.5);
        self.stroke_rounded_rect_alpha(r, radius, 1, lerp_rgb(rgb, 0x000000, 0.35), 190);
        self.stroke_rounded_rect_alpha(inner, (radius - 1).max(0), 1, 0xFFFFFF, 56);
    }

    pub fn fill_accent_gel(&mut self, r: Rect, radius: i32, p: &Palette) {
        self.fill_gel(r, radius, p.accent);
    }

    /// The window background: colour wash, two soft glows and a glossy
    /// reflection across the top. On a translucent window these are laid over
    /// the backdrop (alpha 0 elsewhere); on an opaque one over `p.bg`. Rendered
    /// once per size / theme and then simply copied.
    pub fn draw_aero_background(&mut self, p: &Palette, glass: bool) {
        if self.w <= 0 || self.h <= 0 || self.pixels.is_null() {
            return;
        }
        let (w, h) = (self.w, self.h);
        let len = (w * h) as usize;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (w, h, self.dpi, glass, p.is_light, p.accent, p.aero_top, p.aero_bottom)
            .hash(&mut hasher);
        let key = hasher.finish() | 1;
        if self.bg_key == key && self.bg_cache.len() == len {
            let cache = std::mem::take(&mut self.bg_cache);
            self.slice_mut().copy_from_slice(&cache);
            self.bg_cache = cache;
            return;
        }
        if glass {
            self.clear_alpha(0, 0);
        } else {
            self.clear(p.bg);
        }
        let full = Rect::new(0, 0, w, h);
        self.fill_rounded_vgradient(
            full,
            0,
            p.aero_top,
            p.aero_top_alpha,
            p.aero_bottom,
            p.aero_bottom_alpha,
        );
        let reach = w.max(h) as f32;
        self.fill_glow(w as f32 * 0.10, -(h as f32) * 0.06, reach * 0.80, p.glow_a, p.glow_alpha);
        self.fill_glow(w as f32 * 0.96, h as f32 * 1.02, reach * 0.72, p.glow_b, p.glow_alpha);
        self.fill_gloss(full, 0, p.gloss_alpha, 0.34);
        self.bg_cache = self.slice_mut().to_vec();
        self.bg_key = key;
    }

    pub fn stroke_rounded_rect_alpha(
        &mut self,
        r: Rect,
        radius: i32,
        thickness: i32,
        rgb: u32,
        alpha: u8,
    ) {
        if r.w <= 0 || r.h <= 0 || thickness <= 0 || alpha == 0 {
            return;
        }
        let rad = (radius.max(0) as f32).min((r.w.min(r.h) as f32) * 0.5);
        let t = thickness as f32;
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = (r.x + r.w).min(self.w);
        let y1 = (r.y + r.h).min(self.h);
        let left = r.x as f32 + rad;
        let right = (r.x + r.w) as f32 - rad;
        let top = r.y as f32 + rad;
        let bottom = (r.y + r.h) as f32 - rad;
        let stride = self.w;
        let buf = self.slice_mut();

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = if py < top {
                top - py
            } else if py > bottom {
                py - bottom
            } else {
                0.0
            };
            let row = (y * stride) as usize;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let dx = if px < left {
                    left - px
                } else if px > right {
                    px - right
                } else {
                    0.0
                };
                let sd_out = if dx > 0.0 && dy > 0.0 {
                    (dx * dx + dy * dy).sqrt() - rad
                } else {
                    let sx = (r.x as f32 - px).max(px - (r.x + r.w) as f32);
                    let sy = (r.y as f32 - py).max(py - (r.y + r.h) as f32);
                    sx.max(sy)
                };
                let cov_outer = (0.5 - sd_out).clamp(0.0, 1.0);
                let cov_inner = (0.5 - (sd_out + t)).clamp(0.0, 1.0);
                let cov = (cov_outer - cov_inner).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = ((alpha as f32) * cov).round() as u8;
                    buf[row + x as usize] = Self::blend_over(buf[row + x as usize], rgb, a);
                }
            }
        }
    }

    pub fn stroke_rounded_rect(&mut self, r: Rect, radius: i32, thickness: i32, rgb: u32) {
        self.stroke_rounded_rect_alpha(r, radius, thickness, rgb, 255);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32, alpha: u8) {
        if radius <= 0.0 || alpha == 0 {
            return;
        }
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.w);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.h);
        let stride = self.w;
        let buf = self.slice_mut();
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            let row = (y * stride) as usize;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let dist = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = ((alpha as f32) * cov).round() as u8;
                    buf[row + x as usize] = Self::blend_over(buf[row + x as usize], rgb, a);
                }
            }
        }
    }

    pub fn fill_rect(&mut self, r: Rect, rgb: u32) {
        self.fill_rounded_rect(r, 0, rgb, 255);
    }

    pub fn fill_rect_alpha(&mut self, r: Rect, rgb: u32, alpha: u8) {
        self.fill_rounded_rect(r, 0, rgb, alpha);
    }

    pub fn draw_card(&mut self, r: Rect, radius: i32, p: &Palette) {
        self.fill_rounded_rect(r, radius, p.card, 255);
        self.stroke_rounded_rect(r, radius, 1, p.border);
    }

    pub fn draw_glass_card(&mut self, r: Rect, radius: i32, glass: bool, p: &Palette) {
        // Soft halo of depth just outside the card (rings, so the card's own
        // translucent face is not darkened underneath).
        for (grow, a) in [(1, 20u8), (2, 12u8), (3, 7u8), (4, 3u8)] {
            let ring = Rect::new(r.x - grow, r.y - grow, r.w + 2 * grow, r.h + 2 * grow);
            self.stroke_rounded_rect_alpha(ring, radius + grow, 1, 0x000000, a);
        }
        if glass {
            let top_a = p.glass_card_alpha;
            let bottom_a = ((top_a as u32) * 66 / 100) as u8;
            self.fill_rounded_vgradient(r, radius, p.card, top_a, p.card, bottom_a);
            self.fill_gloss(r, radius, p.gloss_alpha / 2 + 14, 0.5);
            self.stroke_rounded_rect_alpha(r, radius, 1, p.glass_border, p.glass_border_alpha);
            let inner = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
            self.stroke_rounded_rect_alpha(
                inner,
                (radius - 1).max(0),
                1,
                p.rim,
                (p.rim_alpha as u32 * 60 / 100) as u8,
            );
        } else {
            self.draw_card(r, radius, p);
            self.fill_gloss(
                Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2),
                (radius - 1).max(0),
                if p.is_light { 40 } else { 14 },
                0.5,
            );
        }
    }

    pub fn draw_progress_bar(
        &mut self,
        r: Rect,
        frac: f32,
        track_rgb: u32,
        track_alpha: u8,
        fill_rgb: u32,
    ) {
        let rad = r.h / 2;
        self.fill_rounded_rect(r, rad, track_rgb, track_alpha);
        let frac = frac.clamp(0.0, 1.0);
        if frac > 0.005 {
            let fw = ((r.w as f32) * frac).round() as i32;
            let fw = fw.max(r.h).min(r.w);
            self.fill_gel(Rect::new(r.x, r.y, fw, r.h), rad, fill_rgb);
        }
    }

    /// Animated toggle switch (`pos` in `0.0..=1.0`).
    pub fn draw_toggle_anim(&mut self, r: Rect, pos: f32, hovered: bool, p: &Palette) {
        let pos = pos.clamp(0.0, 1.0);
        let off_col = if hovered { p.border } else { p.toggle_off };
        let track_rgb = lerp_rgb(off_col, p.accent, pos);
        let rad = r.h / 2;
        self.fill_gel(r, rad, track_rgb);
        let pad = (r.h as f32 * 0.16).max(2.0);
        let kr = r.h as f32 * 0.5 - pad;
        let x_off = r.x as f32 + pad + kr;
        let x_on = (r.x + r.w) as f32 - pad - kr;
        let cx = x_off + (x_on - x_off) * pos;
        let cy = r.y as f32 + r.h as f32 * 0.5;
        self.fill_circle(cx, cy + 1.0, kr + 0.5, 0x000000, 46); // soft shadow
        self.fill_circle(cx, cy, kr, p.knob, 255);
        self.fill_circle(cx, cy - kr * 0.30, kr * 0.62, 0xFFFFFF, 70); // highlight
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, rgb: u32) {
        let min_x = (x0.min(x1) - thickness - 1.0).floor() as i32;
        let max_x = (x0.max(x1) + thickness + 1.0).ceil() as i32;
        let min_y = (y0.min(y1) - thickness - 1.0).floor() as i32;
        let max_y = (y0.max(y1) + thickness + 1.0).ceil() as i32;
        let vx = x1 - x0;
        let vy = y1 - y0;
        let len2 = vx * vx + vy * vy;
        let half = thickness * 0.5;

        for y in min_y.max(0)..max_y.min(self.h) {
            let py = y as f32 + 0.5;
            for x in min_x.max(0)..max_x.min(self.w) {
                let px = x as f32 + 0.5;
                let t = if len2 > 0.0 {
                    (((px - x0) * vx + (py - y0) * vy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dx = px - (x0 + t * vx);
                let dy = py - (y0 + t * vy);
                let dist = (dx * dx + dy * dy).sqrt() - half;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_px(x, y, rgb, (255.0 * cov).round() as u8);
                }
            }
        }
    }

    /// Circular refresh glyph (↻) with optional rotation `angle_rad`.
    pub fn draw_refresh_icon(&mut self, cx: f32, cy: f32, r: f32, angle_rad: f32, rgb: u32) {
        let t = (r * 0.28).max(1.4);
        let steps = 28;
        let start = -0.35f32 + angle_rad;
        let end = 4.55f32 + angle_rad;
        for i in 0..steps {
            let a0 = start + (end - start) * (i as f32 / steps as f32);
            let a1 = start + (end - start) * ((i + 1) as f32 / steps as f32);
            self.draw_line(
                cx + r * a0.cos(),
                cy + r * a0.sin(),
                cx + r * a1.cos(),
                cy + r * a1.sin(),
                t,
                rgb,
            );
        }
        // Rotated arrowhead tangent at `start`.
        let ax = cx + r * start.cos();
        let ay = cy + r * start.sin();
        let rot = |dx: f32, dy: f32| {
            let c = angle_rad.cos();
            let s = angle_rad.sin();
            (dx * c - dy * s, dx * s + dy * c)
        };
        let (h1x, h1y) = rot(-r * 0.55, -r * 0.15);
        let (h2x, h2y) = rot(r * 0.08, -r * 0.55);
        self.draw_line(ax, ay, ax + h1x, ay + h1y, t, rgb);
        self.draw_line(ax, ay, ax + h2x, ay + h2y, t, rgb);
    }

    pub fn draw_dots_icon(&mut self, cx: f32, cy: f32, span: f32, rgb: u32) {
        let dr = (span * 0.13).max(1.3);
        for d in [-1.0, 0.0, 1.0] {
            self.fill_circle(cx + d * span * 0.42, cy, dr, rgb, 255);
        }
    }

    pub fn draw_gear_icon(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let t = (r * 0.28).max(1.4);
        let ring = r * 0.62;
        let steps = 24;
        for i in 0..steps {
            let a0 = std::f32::consts::TAU * (i as f32 / steps as f32);
            let a1 = std::f32::consts::TAU * ((i + 1) as f32 / steps as f32);
            self.draw_line(
                cx + ring * a0.cos(),
                cy + ring * a0.sin(),
                cx + ring * a1.cos(),
                cy + ring * a1.sin(),
                t,
                rgb,
            );
        }
        for k in 0..6 {
            let a = std::f32::consts::TAU * (k as f32 / 6.0);
            self.draw_line(
                cx + r * 0.72 * a.cos(),
                cy + r * 0.72 * a.sin(),
                cx + r * 1.02 * a.cos(),
                cy + r * 1.02 * a.sin(),
                t * 1.1,
                rgb,
            );
        }
    }

    pub fn draw_power_icon(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let t = (r * 0.28).max(1.4);
        let steps = 24;
        let start = -1.05f32;
        let end = std::f32::consts::TAU - 2.09;
        for i in 0..steps {
            let a0 = start + (end - start) * (i as f32 / steps as f32);
            let a1 = start + (end - start) * ((i + 1) as f32 / steps as f32);
            self.draw_line(
                cx + r * a0.cos(),
                cy + r * a0.sin(),
                cx + r * a1.cos(),
                cy + r * a1.sin(),
                t,
                rgb,
            );
        }
        self.draw_line(cx, cy - r * 1.05, cx, cy - r * 0.15, t, rgb);
    }

    pub fn draw_check_icon(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let t = (r * 0.28).max(1.4);
        self.draw_line(cx - r * 0.6, cy + r * 0.05, cx - r * 0.15, cy + r * 0.55, t, rgb);
        self.draw_line(cx - r * 0.15, cy + r * 0.55, cx + r * 0.65, cy - r * 0.45, t, rgb);
    }

    pub fn draw_bolt_icon(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let t = (r * 0.26).max(1.3);
        self.draw_line(cx + r * 0.2, cy - r * 0.85, cx - r * 0.35, cy + r * 0.05, t, rgb);
        self.draw_line(cx - r * 0.35, cy + r * 0.05, cx + r * 0.25, cy + r * 0.05, t, rgb);
        self.draw_line(cx + r * 0.25, cy + r * 0.05, cx - r * 0.2, cy + r * 0.85, t, rgb);
    }

    pub fn draw_x_icon(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let t = (r * 0.26).max(1.3);
        self.draw_line(cx - r * 0.55, cy - r * 0.55, cx + r * 0.55, cy + r * 0.55, t, rgb);
        self.draw_line(cx + r * 0.55, cy - r * 0.55, cx - r * 0.55, cy + r * 0.55, t, rgb);
    }

    /// Halo-free anti-aliased text rasterized via scratch DIB so per-pixel alpha
    /// stays exact over translucent Acrylic & Mica backdrops.
    pub fn draw_text(&mut self, text: &str, r: Rect, kind: FontKind, rgb: u32, align: u32) {
        if self.pixels.is_null() || text.is_empty() || r.w <= 0 || r.h <= 0 {
            return;
        }
        let rw = r.w.min(self.w);
        let rh = r.h.min(self.h);
        if !self.ensure_text_surface(rw, rh) {
            return;
        }

        let tstride = self.text_w;
        // SAFETY: `text_pixels` points to `text_w * text_h` u32s allocated by CreateDIBSection.
        let tslice = unsafe {
            std::slice::from_raw_parts_mut(self.text_pixels, (self.text_w * self.text_h) as usize)
        };
        for py in 0..rh {
            let row = (py * tstride) as usize;
            tslice[row..row + rw as usize].fill(0);
        }

        let font = match kind {
            FontKind::Regular => self.f_regular,
            FontKind::Medium => self.f_medium,
            FontKind::Bold => self.f_bold,
            FontKind::Hero => self.f_hero,
            FontKind::Small => self.f_small,
            FontKind::Mono => self.f_mono,
        };
        // SAFETY: `self.text_hdc` is our valid scratch DC with `font` selected.
        unsafe {
            let prev = SelectObject(self.text_hdc, font as HGDIOBJ);
            SetBkMode(self.text_hdc, TRANSPARENT as i32);
            SetTextColor(self.text_hdc, 0x00FF_FFFF);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: rw,
                bottom: rh,
            };
            DrawTextW(
                self.text_hdc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rc,
                DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | align,
            );
            SelectObject(self.text_hdc, prev);
            GdiFlush();
        }

        let dst_stride = self.w;
        let dst_w = self.w;
        let dst_h = self.h;
        // SAFETY: both `text_pixels` and `pixels` are valid for their dimensions.
        let (tbuf, dbuf) = unsafe {
            (
                std::slice::from_raw_parts(self.text_pixels, (self.text_w * self.text_h) as usize),
                std::slice::from_raw_parts_mut(self.pixels, (dst_w * dst_h) as usize),
            )
        };
        for py in 0..rh {
            let dy = r.y + py;
            if dy < 0 || dy >= dst_h {
                continue;
            }
            let trow = (py * tstride) as usize;
            let drow = (dy * dst_stride) as usize;
            for px in 0..rw {
                let dx = r.x + px;
                if dx < 0 || dx >= dst_w {
                    continue;
                }
                let p = tbuf[trow + px as usize];
                if (p & 0x00FF_FFFF) != 0 {
                    let cr = (p >> 16) & 0xFF;
                    let cg = (p >> 8) & 0xFF;
                    let cb = p & 0xFF;
                    let lum = (cr * 77 + cg * 150 + cb * 29) >> 8;
                    // Convert GDI's gamma-encoded (~2.0) coverage back to linear alpha
                    // so glyphs stay thin and crisp instead of looking artificially bold.
                    let cov = ((lum * lum + 127) / 255).min(255) as u8;
                    if cov > 0 {
                        let di = drow + dx as usize;
                        dbuf[di] = Self::blend_over(dbuf[di], rgb, cov);
                    }
                }
            }
        }
    }

    pub fn draw_text_left(&mut self, text: &str, r: Rect, kind: FontKind, rgb: u32) {
        self.draw_text(text, r, kind, rgb, DT_LEFT);
    }

    pub fn draw_text_center(&mut self, text: &str, r: Rect, kind: FontKind, rgb: u32) {
        self.draw_text(text, r, kind, rgb, DT_CENTER);
    }

    pub fn draw_text_right(&mut self, text: &str, r: Rect, kind: FontKind, rgb: u32) {
        self.draw_text(text, r, kind, rgb, DT_RIGHT);
    }

    pub fn measure_text_w(&self, text: &str, kind: FontKind) -> i32 {
        if self.hdc.is_null() || text.is_empty() {
            return 0;
        }
        let font = match kind {
            FontKind::Regular => self.f_regular,
            FontKind::Medium => self.f_medium,
            FontKind::Bold => self.f_bold,
            FontKind::Hero => self.f_hero,
            FontKind::Small => self.f_small,
            FontKind::Mono => self.f_mono,
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        // SAFETY: `self.hdc` is our valid memory DC and `wide` lives for the call.
        unsafe {
            let prev = SelectObject(self.hdc, font as HGDIOBJ);
            GetTextExtentPoint32W(self.hdc, wide.as_ptr(), wide.len() as i32, &mut sz);
            SelectObject(self.hdc, prev);
        }
        sz.cx
    }

    pub fn blit_to(&self, dest: HDC, glass: bool) {
        if self.hdc.is_null() || self.w <= 0 || self.h <= 0 {
            return;
        }
        // SAFETY: `self.hdc` holds our `w x h` premultiplied DIBSection and
        // `dest` is the window's paint DC.
        unsafe {
            GdiFlush();
            if glass && LEGACY_PRESENT.load(Ordering::Relaxed) {
                // Old path (`legacy_present = true` in mousebatt.ini): clear the
                // window to transparent black, then alpha-blend. Two steps on the
                // window's surface, so Windows can show the cleared state in
                // between: the background flickers when the mouse moves fast.
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: self.w,
                    bottom: self.h,
                };
                FillRect(dest, &rc, GetStockObject(BLACK_BRUSH) as HBRUSH);
                let bf = BLENDFUNCTION {
                    BlendOp: 0, // AC_SRC_OVER
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                GdiAlphaBlend(
                    dest, 0, 0, self.w, self.h, self.hdc, 0, 0, self.w, self.h, bf,
                );
            } else {
                // ONE copy of the finished frame. On a translucent window the
                // canvas is premultiplied ARGB and the copy keeps its alpha, so
                // the backdrop shows through; there is no half-drawn state for
                // Windows to catch.
                BitBlt(dest, 0, 0, self.w, self.h, self.hdc, 0, 0, SRCCOPY);
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.free_surface();
        self.free_text_surface();
        self.free_fonts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_lerp_hits_both_ends_and_clamps() {
        assert_eq!(lerp_u8(200, 100, 0.0), 200);
        assert_eq!(lerp_u8(200, 100, 1.0), 100);
        assert_eq!(lerp_u8(0, 100, 0.5), 50);
        assert_eq!(lerp_u8(10, 20, -3.0), 10);
        assert_eq!(lerp_u8(10, 20, 7.0), 20);
    }

    #[test]
    fn aero_palette_is_tinted_and_translucent_in_both_themes() {
        for is_light in [false, true] {
            let p = palette_for(is_light, 0x0078D4);
            // A wash that is visible but never opaque, so the backdrop stays visible.
            assert!(p.aero_top_alpha > 20 && p.aero_top_alpha < 160);
            assert!(p.aero_bottom_alpha > 20 && p.aero_bottom_alpha < 160);
            assert!(p.gloss_alpha > 0 && p.glow_alpha > 0 && p.rim_alpha > 0);
        }
    }

    #[test]
    fn colorref_swaps_red_and_blue() {
        assert_eq!(to_colorref(0x112233), 0x332211);
        assert_eq!(to_colorref(0xFF0000), 0x0000FF);
    }

    #[test]
    fn rect_hit_test_returns_topmost_match() {
        let boxes = [
            HitBox {
                rect: Rect::new(0, 0, 100, 100),
                id: 1,
            },
            HitBox {
                rect: Rect::new(20, 20, 40, 40),
                id: 2,
            },
        ];
        assert_eq!(hit_test(&boxes, 30, 30), Some(2));
        assert_eq!(hit_test(&boxes, 5, 5), Some(1));
        assert_eq!(hit_test(&boxes, 150, 5), None);
    }

    #[test]
    fn premultiplied_text_preserves_alpha_on_glass() {
        let mut c = Canvas::new();
        assert!(c.ensure(180, 48, 96));
        c.clear_alpha(0x18181C, 0);
        c.draw_text_left("78%", Rect::new(8, 8, 120, 32), FontKind::Hero, 0xFFFFFF);
        let non_zero_alpha = c.slice_mut().iter().any(|&px| (px >> 24) > 200);
        assert!(non_zero_alpha, "text pixels must carry opaque alpha over glass");
    }

    #[test]
    fn tween_eases_and_completes() {
        let mut tw = Tween::new(0.0);
        tw.set_target(100.0, 1);
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(!tw.tick());
        assert!((tw.cur - 100.0).abs() < 0.01);
        assert_eq!(lerp_rgb(0x000000, 0xFFFFFF, 0.5), 0x808080);
    }

    #[test]
    fn canvas_renders_without_leaking() {
        let mut c = Canvas::new();
        assert!(c.ensure(320, 240, 96));
        let p = palette();
        c.clear_alpha(p.bg, p.glass_bg_alpha);
        c.draw_glass_card(Rect::new(10, 10, 300, 100), 10, true, &p);
        c.draw_progress_bar(Rect::new(20, 40, 200, 8), 0.75, p.well, 150, p.accent);
        c.draw_toggle_anim(Rect::new(240, 40, 38, 20), 0.5, false, &p);
        c.draw_text_left("Hello 78%", Rect::new(20, 60, 200, 24), FontKind::Medium, p.text);
        c.draw_refresh_icon(290.0, 25.0, 7.0, 1.2, p.text);
        assert!(c.ensure(400, 300, 144));
        c.clear(p.bg);
    }
}
