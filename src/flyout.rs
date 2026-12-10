//! Right-click tray Flyout: Windows 11 Acrylic frosted glass, smooth 60fps
//! animations (slide-in reveal, battery fill, sliding segmented indicators,
//! toggle glide, refresh spin), live hardware state, and zero idle CPU.
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, GetCursorPos, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu, MF_STRING,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_ACTIVATE, WM_APP, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::i18n::{self, Lang};
use crate::icon::BatteryGlyph;
use crate::protocol::{PollingInfo, PULSAR_RATES};
use crate::theme::{self, sc, Backdrop, Canvas, FontKind, HitBox, Palette, Rect, Tween};

pub const MSG_FLYOUT_REFRESH: u32 = WM_APP + 10;
pub const MSG_FLYOUT_SET_RATE: u32 = WM_APP + 11;
pub const MSG_FLYOUT_TOGGLE_AUTO: u32 = WM_APP + 12;
pub const MSG_FLYOUT_ICON_SHOWS: u32 = WM_APP + 13;
pub const MSG_FLYOUT_GLYPH: u32 = WM_APP + 14;
pub const MSG_FLYOUT_AUTOSTART: u32 = WM_APP + 15;
pub const MSG_FLYOUT_LANG: u32 = WM_APP + 16;
pub const MSG_FLYOUT_SETTINGS: u32 = WM_APP + 17;
pub const MSG_FLYOUT_EDIT_INI: u32 = WM_APP + 18;
pub const MSG_FLYOUT_RELOAD_INI: u32 = WM_APP + 19;
pub const MSG_FLYOUT_EXIT: u32 = WM_APP + 20;

const CLASS: &str = "mousebatt_flyout_wnd";
const LOGICAL_W: i32 = 344;
const LOGICAL_H: i32 = 418;
const VK_ESCAPE: usize = 0x1B;
const TIMER_ANIM: usize = 1;
const ANIM_INTERVAL_MS: u32 = 16;

#[derive(Clone)]
pub struct FlyoutState {
    pub product: String,
    pub percent: Option<u8>,
    pub charging: bool,
    pub stale: bool,
    pub no_device: bool,
    pub voltage_mv: Option<u16>,
    pub polling: Option<PollingInfo>,
    pub has_rules: bool,
    pub auto_enabled: bool,
    pub active_rule: String,
    pub icon_shows: u8,
    pub glyph: BatteryGlyph,
    pub autostart: bool,
    pub lang: Lang,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitId {
    Refresh,
    More,
    Settings,
    Rate(u16),
    AutoToggle,
    ConfigureAuto,
    IconShows(u8),
    Glyph(usize),
    Autostart,
    ToggleLang,
    Exit,
}

struct Flyout {
    hwnd: usize,
    main_hwnd: usize,
    dpi: i32,
    final_x: i32,
    final_y: i32,
    glass: bool,
    state: FlyoutState,
    palette: Palette,
    canvas: Canvas,
    hits: Vec<HitBox<HitId>>,
    hover: Option<HitId>,
    tracking_mouse: bool,
    in_menu: bool,

    // Smooth tweens (idle at 0% CPU once settled)
    anim_running: bool,
    anim_slide: Tween,
    anim_batt: Tween,
    anim_auto: Tween,
    anim_shows: Tween,
    anim_glyph: Tween,
    anim_spin: Tween,
}

thread_local! {
    static FLYOUT: RefCell<Option<Flyout>> = const { RefCell::new(None) };
    static LAST_INACTIVE: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

fn post(main_hwnd: usize, msg: u32, w: usize) {
    // SAFETY: `main_hwnd` is our main window handle; payloads are integers.
    unsafe { PostMessageW(main_hwnd as HWND, msg, w, 0) };
}

fn rate_chip(hz: u16) -> String {
    if hz >= 1000 && hz % 1000 == 0 {
        format!("{}K", hz / 1000)
    } else {
        hz.to_string()
    }
}

fn tray_anchor(main_hwnd: HWND) -> RECT {
    let mut id: NOTIFYICONIDENTIFIER = unsafe { zeroed() };
    id.cbSize = size_of::<NOTIFYICONIDENTIFIER>() as u32;
    id.hWnd = main_hwnd;
    id.uID = 1;
    let mut rc: RECT = unsafe { zeroed() };
    // SAFETY: `id` is initialized with `cbSize` and `rc` is a valid out-pointer.
    let hr = unsafe { Shell_NotifyIconGetRect(&id, &mut rc) };
    if hr == 0 && rc.right > rc.left && rc.bottom > rc.top {
        return rc;
    }
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid out-pointer.
    unsafe { GetCursorPos(&mut pt) };
    RECT {
        left: pt.x - 1,
        top: pt.y - 1,
        right: pt.x + 1,
        bottom: pt.y + 1,
    }
}

fn glyph_index(g: BatteryGlyph) -> f32 {
    BatteryGlyph::ALL
        .iter()
        .position(|&x| x == g)
        .unwrap_or(0) as f32
}

pub fn is_open() -> bool {
    FLYOUT.with(|f| f.borrow().is_some())
}

/// Toggle the flyout open/closed. Debounces an immediate re-open when the user
/// right-clicked the tray icon specifically to dismiss an already-open flyout.
pub fn toggle(main_hwnd: HWND, state: FlyoutState) {
    if let Some(win) = FLYOUT.with(|f| f.borrow().as_ref().map(|x| x.hwnd)) {
        // SAFETY: `win` is our own popup window.
        unsafe { DestroyWindow(win as HWND) };
        return;
    }
    let just_dismissed = LAST_INACTIVE.with(|t| {
        t.borrow()
            .is_some_and(|at| at.elapsed().as_millis() < 260)
    });
    if just_dismissed {
        LAST_INACTIVE.with(|t| *t.borrow_mut() = None);
        return;
    }
    open(main_hwnd, state);
}

fn ensure_anim_timer(hwnd: HWND) {
    let start = FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let Some(fl) = b.as_mut() else { return false };
        if fl.anim_running {
            return false;
        }
        fl.anim_running = true;
        true
    });
    if start {
        // SAFETY: `hwnd` is our live window; `TIMER_ANIM` runs only while tweens are active.
        unsafe { SetTimer(hwnd, TIMER_ANIM, ANIM_INTERVAL_MS, None) };
    }
}

pub fn update(state: FlyoutState) {
    let hwnd = FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let fl = b.as_mut()?;
        let batt_target = state.percent.map_or(0.0, f32::from);
        fl.anim_batt.set_target(batt_target, 260);
        fl.anim_auto
            .set_target(if state.auto_enabled { 1.0 } else { 0.0 }, 160);
        fl.anim_shows.set_target(state.icon_shows as f32, 160);
        fl.anim_glyph.set_target(glyph_index(state.glyph), 160);
        fl.state = state;
        Some(fl.hwnd)
    });
    if let Some(h) = hwnd {
        ensure_anim_timer(h as HWND);
        // SAFETY: `h` is our live window.
        unsafe { InvalidateRect(h as HWND, null(), 0) };
    }
}

pub fn on_theme_change() {
    let hwnd = FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let fl = b.as_mut()?;
        fl.palette = theme::palette();
        fl.glass = theme::apply_dwm_backdrop(
            fl.hwnd as HWND,
            &fl.palette,
            Backdrop::Acrylic,
            MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            },
        );
        Some(fl.hwnd)
    });
    if let Some(h) = hwnd {
        // SAFETY: `h` is our live window.
        unsafe { InvalidateRect(h as HWND, null(), 0) };
    }
}

pub fn close() {
    if let Some(win) = FLYOUT.with(|f| f.borrow().as_ref().map(|x| x.hwnd)) {
        // SAFETY: `win` is our live window.
        unsafe { DestroyWindow(win as HWND) };
    }
}

fn open(main_hwnd: HWND, state: FlyoutState) {
    let class = crate::wide(CLASS);
    let anchor = tray_anchor(main_hwnd);
    // SAFETY: `wc` is zero-initialized and populated; `class` outlives both calls.
    let win = unsafe {
        let hinstance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(flyout_proc);
        wc.hInstance = hinstance;
        wc.hCursor = LoadCursorW(null_mut(), 32512 as *const u16); // IDC_ARROW
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);

        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            crate::wide("mousebatt").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            anchor.left,
            anchor.top,
            100,
            100,
            main_hwnd,
            null_mut(),
            hinstance,
            null(),
        )
    };
    if win.is_null() {
        return;
    }

    // SAFETY: `win` is our newly created window.
    let dpi = unsafe { GetDpiForWindow(win) } as i32;
    let dpi = if dpi > 0 { dpi } else { 96 };
    let w = sc(LOGICAL_W, dpi);
    let h = sc(LOGICAL_H, dpi);
    let (final_x, final_y) = theme::clamp_to_work_area(anchor, w, h, sc(10, dpi));
    let pal = theme::palette();
    let glass = theme::apply_dwm_backdrop(
        win,
        &pal,
        Backdrop::Acrylic,
        MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        },
    );

    let slide_offset = sc(14, dpi) as f32;
    let mut anim_slide = Tween::new(slide_offset);
    anim_slide.set_target(0.0, 190);
    let mut anim_batt = Tween::new(0.0);
    anim_batt.set_target(state.percent.map_or(0.0, f32::from), 280);
    let anim_auto = Tween::new(if state.auto_enabled { 1.0 } else { 0.0 });
    let anim_shows = Tween::new(state.icon_shows as f32);
    let anim_glyph = Tween::new(glyph_index(state.glyph));
    let anim_spin = Tween::new(0.0);

    FLYOUT.with(|f| {
        *f.borrow_mut() = Some(Flyout {
            hwnd: win as usize,
            main_hwnd: main_hwnd as usize,
            dpi,
            final_x,
            final_y,
            glass,
            state,
            palette: pal,
            canvas: Canvas::new(),
            hits: Vec::with_capacity(24),
            hover: None,
            tracking_mouse: false,
            in_menu: false,
            anim_running: false,
            anim_slide,
            anim_batt,
            anim_auto,
            anim_shows,
            anim_glyph,
            anim_spin,
        });
    });

    // SAFETY: `win` is our live popup window; starts slightly below final_y and
    // slides smoothly into place while maintaining Acrylic composition.
    unsafe {
        SetWindowPos(
            win,
            null_mut(),
            final_x,
            final_y + slide_offset as i32,
            w,
            h,
            SWP_NOACTIVATE,
        );
        ShowWindow(win, SW_SHOW);
        SetForegroundWindow(win);
        InvalidateRect(win, null(), 0);
    }
    ensure_anim_timer(win);
}

unsafe extern "system" fn flyout_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            on_paint(hwnd);
            0
        }
        0x0014 => 1, // WM_ERASEBKGND: full frame painted in WM_PAINT without flicker
        WM_TIMER => {
            if wparam == TIMER_ANIM {
                on_anim_tick(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            on_mouse_move(hwnd, x, y);
            0
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            let changed = FLYOUT.with(|f| {
                let mut b = f.borrow_mut();
                let Some(fl) = b.as_mut() else { return false };
                fl.tracking_mouse = false;
                fl.hover.take().is_some()
            });
            if changed {
                // SAFETY: `hwnd` is our live window.
                unsafe { InvalidateRect(hwnd, null(), 0) };
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            on_click(hwnd, x, y);
            0
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE {
                close();
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == 0 {
                let should_close =
                    FLYOUT.with(|f| f.borrow().as_ref().is_some_and(|fl| !fl.in_menu));
                if should_close {
                    LAST_INACTIVE.with(|t| *t.borrow_mut() = Some(Instant::now()));
                    // SAFETY: `hwnd` is our live window.
                    unsafe { DestroyWindow(hwnd) };
                }
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: stop any running animation timer before clearing state.
            unsafe { KillTimer(hwnd, TIMER_ANIM) };
            FLYOUT.with(|f| *f.borrow_mut() = None);
            0
        }
        // SAFETY: forwarding unmodified arguments for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_anim_tick(hwnd: HWND) {
    let (still_active, slide_pos) = FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let Some(fl) = b.as_mut() else {
            return (false, None);
        };
        let was_sliding = fl.anim_slide.active();
        let mut any = false;
        any |= fl.anim_slide.tick();
        any |= fl.anim_batt.tick();
        any |= fl.anim_auto.tick();
        any |= fl.anim_shows.tick();
        any |= fl.anim_glyph.tick();
        any |= fl.anim_spin.tick();
        if !any {
            fl.anim_running = false;
        }
        let pos = if was_sliding {
            Some((fl.final_x, fl.final_y + fl.anim_slide.cur.round() as i32))
        } else {
            None
        };
        (any, pos)
    });

    if let Some((x, y)) = slide_pos {
        // SAFETY: `hwnd` is our live window; moves smoothly without resizing or stealing focus.
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
    if !still_active {
        // SAFETY: `hwnd` is our live window.
        unsafe { KillTimer(hwnd, TIMER_ANIM) };
    }
    // SAFETY: `hwnd` is our live window.
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let (need_track, changed) = FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let Some(fl) = b.as_mut() else {
            return (false, false);
        };
        let need_track = !fl.tracking_mouse;
        if need_track {
            fl.tracking_mouse = true;
        }
        let next = theme::hit_test(&fl.hits, x, y);
        let changed = next != fl.hover;
        fl.hover = next;
        (need_track, changed)
    });
    if need_track {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `tme` is fully initialized with `cbSize` and `hwndTrack`.
        unsafe { TrackMouseEvent(&mut tme) };
    }
    if changed {
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
}

fn on_click(hwnd: HWND, x: i32, y: i32) {
    let action = FLYOUT.with(|f| {
        let b = f.borrow();
        let fl = b.as_ref()?;
        theme::hit_test(&fl.hits, x, y).map(|id| (id, fl.main_hwnd, fl.state.lang))
    });
    let Some((id, main, lang)) = action else {
        return;
    };
    match id {
        HitId::Refresh => {
            FLYOUT.with(|f| {
                if let Some(fl) = f.borrow_mut().as_mut() {
                    fl.anim_spin.snap(0.0);
                    fl.anim_spin.set_target(std::f32::consts::TAU, 420);
                }
            });
            ensure_anim_timer(hwnd);
            post(main, MSG_FLYOUT_REFRESH, 0);
        }
        HitId::More => show_more_menu(hwnd, main, lang),
        HitId::Settings | HitId::ConfigureAuto => {
            close();
            post(main, MSG_FLYOUT_SETTINGS, 0);
        }
        HitId::Rate(hz) => post(main, MSG_FLYOUT_SET_RATE, hz as usize),
        HitId::AutoToggle => post(main, MSG_FLYOUT_TOGGLE_AUTO, 0),
        HitId::IconShows(m) => post(main, MSG_FLYOUT_ICON_SHOWS, m as usize),
        HitId::Glyph(idx) => post(main, MSG_FLYOUT_GLYPH, idx),
        HitId::Autostart => post(main, MSG_FLYOUT_AUTOSTART, 0),
        HitId::ToggleLang => post(main, MSG_FLYOUT_LANG, 0),
        HitId::Exit => {
            close();
            post(main, MSG_FLYOUT_EXIT, 0);
        }
    }
}

fn show_more_menu(hwnd: HWND, main: usize, lang: Lang) {
    let tr = i18n::strings(lang);
    FLYOUT.with(|f| {
        if let Some(fl) = f.borrow_mut().as_mut() {
            fl.in_menu = true;
        }
    });
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: creates, tracks, and destroys a short-lived Win32 menu.
    let cmd = unsafe {
        GetCursorPos(&mut pt);
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, 1, crate::wide(tr.edit_ini).as_ptr());
        AppendMenuW(menu, MF_STRING, 2, crate::wide(tr.reload_ini).as_ptr());
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        cmd
    };
    FLYOUT.with(|f| {
        if let Some(fl) = f.borrow_mut().as_mut() {
            fl.in_menu = false;
        }
    });
    match cmd {
        1 => {
            close();
            post(main, MSG_FLYOUT_EDIT_INI, 0);
        }
        2 => post(main, MSG_FLYOUT_RELOAD_INI, 0),
        _ => {
            // SAFETY: restore focus to our flyout after dismissing the submenu.
            unsafe { SetForegroundWindow(hwnd) };
        }
    }
}

fn on_paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { zeroed() };
    // SAFETY: paired BeginPaint / EndPaint for WM_PAINT.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut rc: RECT = unsafe { zeroed() };
    // SAFETY: `rc` is a valid out-pointer.
    unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    FLYOUT.with(|f| {
        let mut b = f.borrow_mut();
        let Some(fl) = b.as_mut() else { return };
        if fl.canvas.ensure(w, h, fl.dpi) {
            fl.hits.clear();
            draw_flyout(fl);
            fl.canvas.blit_to(hdc, fl.glass);
        }
    });

    // SAFETY: matches BeginPaint above.
    unsafe { EndPaint(hwnd, &ps) };
}

fn draw_flyout(fl: &mut Flyout) {
    let d = fl.dpi;
    let s = |v: i32| sc(v, d);
    let p = fl.palette;
    let glass = fl.glass;
    let tr = i18n::strings(fl.state.lang);
    let st = fl.state.clone();
    let cw = fl.canvas.w;
    let ch = fl.canvas.h;
    let pad = s(14);
    let inner_w = cw - pad * 2;

    fl.canvas.draw_aero_background(&p, glass);
    if glass {
        // The lit edge of a glass pane: a light rim just inside the border.
        fl.canvas.stroke_rounded_rect_alpha(
            Rect::new(1, 1, cw - 2, ch - 2),
            s(7),
            1,
            p.rim,
            p.rim_alpha,
        );
    } else {
        fl.canvas
            .stroke_rounded_rect(Rect::new(0, 0, cw, ch), s(8), 1, p.border);
    }

    // ------------------------------------------------------------------
    // 1. Header: product name, link badge, and 3 icon buttons.
    let btn_sz = s(28);
    let btn_y = s(13);
    let r_set = Rect::new(cw - pad - btn_sz, btn_y, btn_sz, btn_sz);
    let r_more = Rect::new(r_set.x - s(4) - btn_sz, btn_y, btn_sz, btn_sz);
    let r_ref = Rect::new(r_more.x - s(4) - btn_sz, btn_y, btn_sz, btn_sz);

    for (rect, id) in [
        (r_ref, HitId::Refresh),
        (r_more, HitId::More),
        (r_set, HitId::Settings),
    ] {
        if fl.hover == Some(id) {
            if glass {
                fl.canvas
                    .fill_rounded_rect(rect, s(7), p.glass_hover, p.glass_hover_alpha);
            } else {
                fl.canvas.fill_rounded_rect(rect, s(7), p.hover, 255);
            }
        }
        fl.hits.push(HitBox { rect, id });
    }
    let ic_r = s(6) as f32 + 0.5;
    fl.canvas.draw_refresh_icon(
        (r_ref.x + r_ref.w / 2) as f32,
        (r_ref.y + r_ref.h / 2) as f32,
        ic_r,
        fl.anim_spin.cur,
        p.text,
    );
    fl.canvas.draw_dots_icon(
        (r_more.x + r_more.w / 2) as f32,
        (r_more.y + r_more.h / 2) as f32,
        ic_r * 1.9,
        p.text,
    );
    fl.canvas.draw_gear_icon(
        (r_set.x + r_set.w / 2) as f32,
        (r_set.y + r_set.h / 2) as f32,
        ic_r,
        p.text,
    );

    let title = if st.no_device {
        "mousebatt"
    } else {
        st.product.as_str()
    };
    let title_max_w = (r_ref.x - pad - s(8)).max(s(80));
    fl.canvas.draw_text_left(
        title,
        Rect::new(pad, s(11), title_max_w, s(19)),
        FontKind::Bold,
        p.text,
    );

    let badge = if st.no_device {
        tr.offline_badge.to_string()
    } else if st.stale {
        tr.asleep_badge.to_string()
    } else if let Some(pol) = st.polling {
        if pol.max_hz <= 1000 {
            tr.wired_badge.to_string()
        } else {
            format!("{} {}", tr.dongle_badge, rate_chip(pol.max_hz))
        }
    } else {
        tr.dongle_badge.to_string()
    };
    let badge_color = if st.no_device || st.stale {
        p.muted
    } else {
        p.accent
    };
    fl.canvas.draw_text_left(
        &badge,
        Rect::new(pad, s(32), s(120), s(16)),
        FontKind::Small,
        badge_color,
    );

    // ------------------------------------------------------------------
    // 2. Battery Hero Card.
    let card1 = Rect::new(pad, s(56), inner_w, s(76));
    fl.canvas.draw_glass_card(card1, s(10), glass, &p);

    let pct_str = match st.percent {
        Some(pct) => format!("{pct}%"),
        None => "—".to_string(),
    };
    let pct_color = if st.no_device || st.stale {
        p.muted
    } else if st.charging {
        p.success
    } else if st.percent.is_some_and(|v| v <= 20) {
        p.danger
    } else {
        p.text
    };
    fl.canvas.draw_text_left(
        &pct_str,
        Rect::new(card1.x + s(14), card1.y + s(8), s(88), s(36)),
        FontKind::Hero,
        pct_color,
    );

    let status_line = if st.no_device {
        tr.no_device.to_string()
    } else if st.stale {
        tr.stale_asleep.to_string()
    } else {
        let base = if st.charging {
            tr.charging
        } else if st.percent.is_some_and(|v| v <= 20) {
            tr.low_battery
        } else {
            tr.wireless
        };
        match st.voltage_mv {
            Some(mv) => format!("{base} · {:.2} V", mv as f32 / 1000.0),
            None => base.to_string(),
        }
    };
    let status_x = card1.x + s(102);
    if st.charging && !st.stale && !st.no_device {
        fl.canvas.draw_bolt_icon(
            (status_x + s(4)) as f32,
            (card1.y + s(27)) as f32,
            s(6) as f32,
            p.success,
        );
        fl.canvas.draw_text_left(
            &status_line,
            Rect::new(status_x + s(12), card1.y + s(16), s(130), s(22)),
            FontKind::Small,
            p.muted,
        );
    } else {
        fl.canvas.draw_text_left(
            &status_line,
            Rect::new(status_x, card1.y + s(16), s(142), s(22)),
            FontKind::Small,
            p.muted,
        );
    }

    if let Some(pol) = st.polling {
        let chip = Rect::new(card1.x + card1.w - s(76), card1.y + s(15), s(64), s(22));
        fl.canvas.fill_rounded_rect(
            chip,
            s(6),
            p.well,
            if glass { p.glass_well_alpha } else { 255 },
        );
        fl.canvas.stroke_rounded_rect_alpha(
            chip,
            s(6),
            1,
            if glass { p.glass_border } else { p.border },
            if glass { p.glass_border_alpha } else { 255 },
        );
        fl.canvas
            .draw_text_center(&format!("{} Hz", pol.hz), chip, FontKind::Small, p.text);
    }

    let bar_rect = Rect::new(card1.x + s(14), card1.y + s(54), card1.w - s(28), s(8));
    let frac = (fl.anim_batt.cur / 100.0).clamp(0.0, 1.0);
    let bar_fill = if st.no_device || st.stale {
        p.muted
    } else if st.charging {
        p.success
    } else if st.percent.is_some_and(|v| v <= 20) {
        p.danger
    } else {
        p.accent
    };
    fl.canvas.draw_progress_bar(
        bar_rect,
        frac,
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
        bar_fill,
    );

    // ------------------------------------------------------------------
    // 3. Polling rate quick pills.
    let sec_y = s(142);
    fl.canvas.draw_text_left(
        tr.polling_rate,
        Rect::new(pad, sec_y, s(180), s(18)),
        FontKind::Medium,
        p.text,
    );
    let max_hint = match st.polling {
        Some(pol) => format!("{} {} Hz", tr.max_hint_prefix, pol.max_hz),
        None => tr.no_rate_info.to_string(),
    };
    fl.canvas.draw_text_right(
        &max_hint,
        Rect::new(pad + s(180), sec_y, inner_w - s(180), s(18)),
        FontKind::Small,
        p.muted,
    );

    let rates: &[u16] = st.polling.map_or(&PULSAR_RATES, |pol| pol.rates);
    let cols = 4;
    let gap = s(6);
    let pill_w = (inner_w - gap * (cols - 1)) / cols;
    let pill_h = s(28);
    let grid_y = sec_y + s(24);
    for (i, &hz) in rates.iter().enumerate() {
        let col = (i as i32) % cols;
        let row = (i as i32) / cols;
        let r = Rect::new(
            pad + col * (pill_w + gap),
            grid_y + row * (pill_h + gap),
            pill_w,
            pill_h,
        );
        let enabled = st.polling.is_some_and(|pol| hz <= pol.max_hz && !st.no_device);
        let active = st.polling.is_some_and(|pol| pol.hz == hz && enabled);
        let id = HitId::Rate(hz);
        let hovered = enabled && fl.hover == Some(id);
        if active {
            fl.canvas.fill_accent_gel(r, s(7), &p);
        } else if hovered {
            fl.canvas.fill_rounded_rect(
                r,
                s(7),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha + 14 } else { 255 },
            );
            fl.canvas.stroke_rounded_rect_alpha(
                r,
                s(7),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
        } else {
            fl.canvas.fill_rounded_rect(
                r,
                s(7),
                p.card,
                if glass {
                    if enabled {
                        p.glass_card_alpha
                    } else {
                        p.glass_card_alpha / 2
                    }
                } else {
                    255
                },
            );
            fl.canvas.stroke_rounded_rect_alpha(
                r,
                s(7),
                1,
                if glass { p.glass_border } else { p.border },
                if glass {
                    if enabled {
                        p.glass_border_alpha
                    } else {
                        p.glass_border_alpha / 2
                    }
                } else {
                    255
                },
            );
        }
        let txt_color = if active {
            p.accent_text
        } else if enabled {
            p.text
        } else {
            p.muted
        };
        fl.canvas
            .draw_text_center(&rate_chip(hz), r, FontKind::Medium, txt_color);
        if enabled {
            fl.hits.push(HitBox { rect: r, id });
        }
    }

    // ------------------------------------------------------------------
    // 4. Auto-Switch live card.
    let card2 = Rect::new(pad, s(234), inner_w, s(52));
    fl.canvas.draw_glass_card(card2, s(10), glass, &p);

    if st.has_rules {
        let dot_color = if st.auto_enabled { p.success } else { p.muted };
        fl.canvas.fill_circle(
            (card2.x + s(16)) as f32,
            (card2.y + s(18)) as f32,
            s(4) as f32,
            dot_color,
            255,
        );
        fl.canvas.draw_text_left(
            tr.auto_switch,
            Rect::new(card2.x + s(26), card2.y + s(8), s(190), s(18)),
            FontKind::Medium,
            p.text,
        );
        fl.canvas.draw_text_left(
            &st.active_rule,
            Rect::new(card2.x + s(14), card2.y + s(27), card2.w - s(72), s(18)),
            FontKind::Small,
            p.muted,
        );
        let tog = Rect::new(card2.x + card2.w - s(50), card2.y + s(16), s(38), s(20));
        let id = HitId::AutoToggle;
        fl.canvas
            .draw_toggle_anim(tog, fl.anim_auto.cur, fl.hover == Some(id), &p);
        fl.hits.push(HitBox { rect: tog, id });
    } else {
        fl.canvas.draw_text_left(
            tr.auto_switch,
            Rect::new(card2.x + s(14), card2.y + s(8), s(180), s(18)),
            FontKind::Medium,
            p.text,
        );
        fl.canvas.draw_text_left(
            tr.auto_no_rules,
            Rect::new(card2.x + s(14), card2.y + s(27), s(200), s(18)),
            FontKind::Small,
            p.muted,
        );
        let cfg_btn = Rect::new(card2.x + card2.w - s(92), card2.y + s(13), s(80), s(26));
        let id = HitId::ConfigureAuto;
        let bg = if fl.hover == Some(id) {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.well
        };
        let ba = if glass {
            if fl.hover == Some(id) {
                p.glass_hover_alpha + 14
            } else {
                p.glass_well_alpha
            }
        } else {
            255
        };
        fl.canvas.fill_rounded_rect(cfg_btn, s(6), bg, ba);
        fl.canvas.stroke_rounded_rect_alpha(
            cfg_btn,
            s(6),
            1,
            if glass { p.glass_border } else { p.border },
            if glass { p.glass_border_alpha } else { 255 },
        );
        fl.canvas
            .draw_text_center(tr.configure_link, cfg_btn, FontKind::Small, p.accent);
        fl.hits.push(HitBox { rect: cfg_btn, id });
    }

    // ------------------------------------------------------------------
    // 5. Tray icon display & battery bar strips (with animated sliding indicator).
    let seg_y1 = s(296);
    let shows_pos = fl.anim_shows.cur;
    draw_segmented_row(
        fl,
        pad,
        seg_y1,
        inner_w,
        tr.tray_shows,
        shows_pos,
        &[
            (tr.show_battery, HitId::IconShows(0), st.icon_shows == 0),
            (tr.show_rate, HitId::IconShows(1), st.icon_shows == 1),
            (tr.show_both, HitId::IconShows(2), st.icon_shows == 2),
        ],
    );

    let seg_y2 = s(330);
    let glyph_idx = glyph_index(st.glyph) as usize;
    let glyph_pos = fl.anim_glyph.cur;
    draw_segmented_row(
        fl,
        pad,
        seg_y2,
        inner_w,
        tr.battery_bar,
        glyph_pos,
        &[
            (tr.bar_hidden, HitId::Glyph(0), glyph_idx == 0),
            (tr.bar_above, HitId::Glyph(1), glyph_idx == 1),
            (tr.bar_below, HitId::Glyph(2), glyph_idx == 2),
        ],
    );

    // ------------------------------------------------------------------
    // 6. Footer: Start with Windows + Language (EN/FR) + Exit.
    let foot_y = s(372);
    fl.canvas.fill_rect_alpha(
        Rect::new(pad, foot_y, inner_w, 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    let row_y = foot_y + s(8);
    let row_h = s(26);

    let auto_r = Rect::new(pad, row_y, s(158), row_h);
    if fl.hover == Some(HitId::Autostart) {
        fl.canvas.fill_rounded_rect(
            auto_r,
            s(6),
            if glass { p.glass_hover } else { p.hover },
            if glass { p.glass_hover_alpha } else { 255 },
        );
    }
    let chk_r = Rect::new(auto_r.x + s(6), row_y + s(5), s(16), s(16));
    if st.autostart {
        fl.canvas.fill_accent_gel(chk_r, s(4), &p);
        fl.canvas.draw_check_icon(
            (chk_r.x + chk_r.w / 2) as f32,
            (chk_r.y + chk_r.h / 2) as f32,
            s(5) as f32,
            p.accent_text,
        );
    } else {
        fl.canvas.fill_rounded_rect(
            chk_r,
            s(4),
            p.well,
            if glass { p.glass_well_alpha } else { 255 },
        );
        fl.canvas.stroke_rounded_rect_alpha(
            chk_r,
            s(4),
            1,
            if glass { p.glass_border } else { p.border },
            if glass { p.glass_border_alpha } else { 255 },
        );
    }
    fl.canvas.draw_text_left(
        tr.start_with_windows,
        Rect::new(chk_r.x + chk_r.w + s(7), row_y, s(128), row_h),
        FontKind::Small,
        p.text,
    );
    fl.hits.push(HitBox {
        rect: auto_r,
        id: HitId::Autostart,
    });

    let exit_w = s(70);
    let exit_r = Rect::new(cw - pad - exit_w, row_y, exit_w, row_h);
    let exit_hov = fl.hover == Some(HitId::Exit);
    if exit_hov {
        fl.canvas.fill_rounded_rect(exit_r, s(6), p.danger, 255);
    } else {
        fl.canvas.fill_rounded_rect(
            exit_r,
            s(6),
            p.card,
            if glass { p.glass_card_alpha } else { 255 },
        );
        fl.canvas.stroke_rounded_rect_alpha(
            exit_r,
            s(6),
            1,
            if glass { p.glass_border } else { p.border },
            if glass { p.glass_border_alpha } else { 255 },
        );
    }
    let exit_fg = if exit_hov { 0xFFFFFF } else { p.text };
    fl.canvas.draw_power_icon(
        (exit_r.x + s(13)) as f32,
        (exit_r.y + exit_r.h / 2) as f32,
        s(5) as f32,
        exit_fg,
    );
    fl.canvas.draw_text_left(
        tr.exit,
        Rect::new(exit_r.x + s(23), exit_r.y, exit_r.w - s(26), row_h),
        FontKind::Small,
        exit_fg,
    );
    fl.hits.push(HitBox {
        rect: exit_r,
        id: HitId::Exit,
    });

    let lang_w = s(38);
    let lang_r = Rect::new(exit_r.x - s(6) - lang_w, row_y, lang_w, row_h);
    let lang_hov = fl.hover == Some(HitId::ToggleLang);
    fl.canvas.fill_rounded_rect(
        lang_r,
        s(6),
        if lang_hov {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.card
        },
        if glass {
            if lang_hov {
                p.glass_hover_alpha + 14
            } else {
                p.glass_card_alpha
            }
        } else {
            255
        },
    );
    fl.canvas.stroke_rounded_rect_alpha(
        lang_r,
        s(6),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    fl.canvas
        .draw_text_center(st.lang.code(), lang_r, FontKind::Small, p.text);
    fl.hits.push(HitBox {
        rect: lang_r,
        id: HitId::ToggleLang,
    });
}

fn draw_segmented_row(
    fl: &mut Flyout,
    x: i32,
    y: i32,
    total_w: i32,
    label: &str,
    slider_pos: f32,
    items: &[(&str, HitId, bool)],
) {
    let d = fl.dpi;
    let s = |v: i32| sc(v, d);
    let p = fl.palette;
    let glass = fl.glass;
    let row_h = s(26);
    let label_w = s(96);
    fl.canvas
        .draw_text_left(label, Rect::new(x, y, label_w, row_h), FontKind::Small, p.muted);

    let seg_x = x + label_w;
    let seg_w = total_w - label_w;
    let seg_box = Rect::new(seg_x, y, seg_w, row_h);
    fl.canvas.fill_rounded_rect(
        seg_box,
        s(7),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    fl.canvas.stroke_rounded_rect_alpha(
        seg_box,
        s(7),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    let n = items.len() as i32;
    let pad = s(2);
    let inner = seg_w - pad * 2;
    let btn_w = inner / n;

    // Sliding accent highlight pill
    let slide_x = seg_x + pad + (slider_pos * btn_w as f32).round() as i32;
    let slide_r = Rect::new(slide_x, y + pad, btn_w, row_h - pad * 2);
    fl.canvas.fill_accent_gel(slide_r, s(5), &p);

    for (i, &(text, id, active)) in items.iter().enumerate() {
        let bx = seg_x + pad + (i as i32) * btn_w;
        let bw = if i as i32 == n - 1 {
            seg_x + seg_w - pad - bx
        } else {
            btn_w
        };
        let r = Rect::new(bx, y + pad, bw, row_h - pad * 2);
        if !active && fl.hover == Some(id) {
            fl.canvas.fill_rounded_rect(
                r,
                s(5),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha } else { 255 },
            );
        }
        let fg = if active { p.accent_text } else { p.text };
        fl.canvas.draw_text_center(text, r, FontKind::Small, fg);
        fl.hits.push(HitBox { rect: r, id });
    }
}
