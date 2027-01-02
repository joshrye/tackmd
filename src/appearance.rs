use crate::{
    app, editor,
    editor::{draw_text, mix_color},
    storage::{DEFAULT_CUSTOM_COLOR, MIN_OPACITY},
    win::*,
};
use std::{
    cell::RefCell,
    io,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW},
            Input::KeyboardAndMouse::{
                GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_DOWN, VK_ESCAPE,
                VK_LEFT, VK_RIGHT, VK_SHIFT, VK_UP,
            },
            WindowsAndMessaging::*,
        },
    },
    w,
};

const APPEARANCE_CLASS: *const u16 = w!("tackmd.Appearance");

struct Swatch {
    theme: u8,
    fill: u32,
    border: u32,
}

const PASTEL_SWATCHES: [Swatch; 5] = [
    Swatch {
        theme: 0,
        fill: rgb(253, 241, 168),
        border: rgb(224, 208, 126),
    },
    Swatch {
        theme: 4,
        fill: rgb(154, 224, 186),
        border: rgb(124, 194, 156),
    },
    Swatch {
        theme: 5,
        fill: rgb(138, 200, 242),
        border: rgb(108, 170, 212),
    },
    Swatch {
        theme: 3,
        fill: rgb(242, 168, 188),
        border: rgb(212, 138, 158),
    },
    Swatch {
        theme: 6,
        fill: rgb(194, 168, 232),
        border: rgb(164, 138, 202),
    },
];

struct Active {
    hwnd: HWND,
    closed: Option<(HWND, Instant)>,
    custom_colors: [u32; 16],
}

impl Default for Active {
    fn default() -> Self {
        Self {
            hwnd: null_mut(),
            closed: None,
            custom_colors: [
                rgb(255, 246, 194),
                rgb(229, 245, 224),
                rgb(229, 239, 253),
                rgb(253, 230, 237),
                rgb(238, 229, 252),
                DEFAULT_CUSTOM_COLOR,
                rgb(247, 247, 246),
                rgb(37, 39, 44),
                rgb(255, 224, 178),
                rgb(200, 230, 201),
                rgb(179, 229, 252),
                rgb(248, 187, 208),
                rgb(225, 190, 231),
                rgb(255, 249, 196),
                rgb(207, 216, 220),
                rgb(69, 90, 100),
            ],
        }
    }
}

thread_local! {
    static ACTIVE: RefCell<Active> = RefCell::new(Active::default());
}

struct Popup {
    note: HWND,
    dpi: u32,
    color: u32,
    opacity: u8,
    hover_swatch: Option<usize>,
    dragging_slider: bool,
    picking_color: bool,
    font: HFONT,
    mem_dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    buf_w: i32,
    buf_h: i32,
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}

impl Popup {
    fn ensure_buffer(&mut self, target: HDC, w: i32, h: i32) -> Option<(HDC, &mut [u32])> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            if self.mem_dc.is_null() {
                self.mem_dc = CreateCompatibleDC(target);
            }
            if self.mem_dc.is_null() {
                return None;
            }
            if self.bitmap.is_null() || self.bits.is_null() || self.buf_w != w || self.buf_h != h {
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                    self.bitmap = null_mut();
                    self.bits = null_mut();
                    self.buf_w = 0;
                    self.buf_h = 0;
                }
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut std::ffi::c_void = null_mut();
                let bmp = CreateDIBSection(
                    self.mem_dc,
                    &info,
                    DIB_RGB_COLORS,
                    &mut bits,
                    null_mut(),
                    0,
                );
                if bmp.is_null() || bits.is_null() {
                    if !bmp.is_null() {
                        DeleteObject(bmp);
                    }
                    return None;
                }
                SelectObject(self.mem_dc, bmp);
                self.bitmap = bmp;
                self.bits = bits.cast();
                self.buf_w = w;
                self.buf_h = h;
            }
            let pixels = std::slice::from_raw_parts_mut(self.bits, (w * h) as usize);
            Some((self.mem_dc, pixels))
        }
    }
}

pub fn register() -> io::Result<()> {
    let spec = WNDCLASSW {
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(popup_proc),
        hInstance: unsafe { GetModuleHandleW(null()) },
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        lpszClassName: APPEARANCE_CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&spec) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

pub fn close_for(note: HWND) {
    let target = ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        if !active.hwnd.is_null()
            && with_popup(active.hwnd, |popup| popup.note == note) == Some(true)
        {
            let hwnd = active.hwnd;
            active.hwnd = null_mut();
            Some(hwnd)
        } else {
            None
        }
    });
    if let Some(hwnd) = target {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

pub fn was_recently_closed(note: HWND) -> bool {
    ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        match active.closed {
            Some((target, when))
                if target == note && when.elapsed() < Duration::from_millis(250) =>
            {
                active.closed = None;
                true
            }
            _ => false,
        }
    })
}

pub fn open(note: HWND, dpi: u32, anchor: RECT, color: u32, opacity: u8) {
    let previous = ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        active.closed = None;
        std::mem::replace(&mut active.hwnd, null_mut())
    });
    if !previous.is_null() {
        unsafe {
            DestroyWindow(previous);
        }
    }

    let (width, height) = popup_size(dpi);
    let work = work_area_for(anchor);
    let gap = scale(4, dpi);
    let mut x = anchor.right - width;
    if x < work.left {
        x = anchor.left;
    }
    x = x.clamp(work.left, (work.right - width).max(work.left));
    let mut y = anchor.bottom + gap;
    if y + height > work.bottom {
        y = anchor.top - height - gap;
    }
    y = y.clamp(work.top, (work.bottom - height).max(work.top));

    let font = unsafe {
        CreateFontW(
            -scale(14, dpi),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_NATURAL_QUALITY,
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        )
    };
    let state = Box::into_raw(Box::new(RefCell::new(Popup {
        note,
        dpi,
        color,
        opacity: opacity.clamp(MIN_OPACITY, 100),
        hover_swatch: None,
        dragging_slider: false,
        picking_color: false,
        font,
        mem_dc: null_mut(),
        bitmap: null_mut(),
        bits: null_mut(),
        buf_w: 0,
        buf_h: 0,
    })));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            APPEARANCE_CLASS,
            w!(""),
            WS_POPUP,
            x,
            y,
            width,
            height,
            note,
            null_mut(),
            GetModuleHandleW(null()),
            state.cast(),
        )
    };
    if hwnd.is_null() {
        unsafe {
            drop(Box::from_raw(state));
        }
        return;
    }
    ACTIVE.with(|cell| cell.borrow_mut().hwnd = hwnd);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

pub fn pick_custom_color(owner: HWND, initial: u32) -> Option<u32> {
    ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        let mut cc = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            rgbResult: initial & 0x00ff_ffff,
            lpCustColors: active.custom_colors.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN,
            ..Default::default()
        };
        if unsafe { ChooseColorW(&mut cc) } != 0 {
            Some(cc.rgbResult & 0x00ff_ffff)
        } else {
            None
        }
    })
}

fn popup_size(dpi: u32) -> (i32, i32) {
    (scale(224, dpi), scale(122, dpi))
}

fn work_area_for(rect: RECT) -> RECT {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            return info.rcWork;
        }
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        area
    }
}

fn with_popup<T>(hwnd: HWND, action: impl FnOnce(&mut Popup) -> T) -> Option<T> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Popup>;
    if ptr.is_null() {
        return None;
    }
    let mut popup = unsafe { &*ptr }.try_borrow_mut().ok()?;
    Some(action(&mut popup))
}

fn record_closed(note: HWND) {
    ACTIVE.with(|cell| {
        cell.borrow_mut().closed = Some((note, Instant::now()));
    });
}

struct Metrics {
    width: i32,
    height: i32,
    scale: f32,
    swatch_cy: f32,
    swatch_r: f32,
    swatch_cxs: [f32; 6],
    divider_y: i32,
    slider_cy: f32,
    track_left: f32,
    track_right: f32,
}

impl Metrics {
    fn new(dpi: u32) -> Self {
        let (width, height) = popup_size(dpi);
        let s = dpi as f32 / 96.0;
        let swatch_r = 12.0 * s;
        let left_cx = 18.0 * s + swatch_r;
        let right_cx = width as f32 - 18.0 * s - swatch_r;
        let mut swatch_cxs = [0.0; 6];
        for (i, slot) in swatch_cxs.iter_mut().enumerate() {
            *slot = left_cx + (right_cx - left_cx) * (i as f32 / 5.0);
        }
        Self {
            width,
            height,
            scale: s,
            swatch_cy: 27.0 * s,
            swatch_r,
            swatch_cxs,
            divider_y: scale(52, dpi),
            slider_cy: 98.0 * s,
            track_left: 22.0 * s,
            track_right: width as f32 - 22.0 * s,
        }
    }

    fn hit_swatch(&self, x: i32, y: i32) -> Option<usize> {
        let fx = x as f32 + 0.5;
        let fy = y as f32 + 0.5;
        let limit = self.swatch_r + 4.0 * self.scale;
        let limit_sq = limit * limit;
        for (i, &cx) in self.swatch_cxs.iter().enumerate() {
            let dx = fx - cx;
            let dy = fy - self.swatch_cy;
            if dx * dx + dy * dy <= limit_sq {
                return Some(i);
            }
        }
        None
    }

    fn hit_slider(&self, x: i32, y: i32) -> bool {
        let fx = x as f32 + 0.5;
        let fy = y as f32 + 0.5;
        let pad = 10.0 * self.scale;
        fx >= self.track_left - pad
            && fx <= self.track_right + pad
            && (fy - self.slider_cy).abs() <= 12.0 * self.scale
    }

    fn opacity_from_x(&self, x: i32) -> u8 {
        let span = (self.track_right - self.track_left).max(1.0);
        let t = ((x as f32 + 0.5 - self.track_left) / span).clamp(0.0, 1.0);
        (f32::from(MIN_OPACITY) + t * f32::from(100 - MIN_OPACITY)).round() as u8
    }

    fn thumb_x(&self, opacity: u8) -> f32 {
        let t =
            f32::from(opacity.clamp(MIN_OPACITY, 100) - MIN_OPACITY) / f32::from(100 - MIN_OPACITY);
        self.track_left + t * (self.track_right - self.track_left)
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => unsafe {
            let params = (*(lp as *const CREATESTRUCTW)).lpCreateParams;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
        },
        WM_NCDESTROY => unsafe {
            ACTIVE.with(|cell| {
                let mut active = cell.borrow_mut();
                if active.hwnd == hwnd {
                    active.hwnd = null_mut();
                }
            });
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<Popup>;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
        },
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            if with_popup(hwnd, |popup| paint_popup(hwnd, popup)).is_some() {
                return 0;
            }
        }
        WM_ACTIVATE => {
            if (wp & 0xffff) as u32 == WA_INACTIVE {
                let note = with_popup(hwnd, |popup| {
                    if popup.picking_color {
                        None
                    } else {
                        Some(popup.note)
                    }
                })
                .flatten();
                if let Some(note) = note {
                    record_closed(note);
                    // Let Windows finish activating the clicked window before closing.
                    unsafe {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                }
                return 0;
            }
        }
        WM_KEYDOWN => {
            let key = wp as u16;
            if key == VK_ESCAPE {
                unsafe {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
            if matches!(key, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
                let step = if unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0 {
                    1
                } else {
                    5
                };
                let delta: i32 = if matches!(key, VK_LEFT | VK_DOWN) {
                    -step
                } else {
                    step
                };
                let update = with_popup(hwnd, |popup| {
                    let next =
                        (i32::from(popup.opacity) + delta).clamp(i32::from(MIN_OPACITY), 100) as u8;
                    if next != popup.opacity {
                        popup.opacity = next;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                            UpdateWindow(hwnd);
                        }
                        Some((popup.note, next))
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some((note, opacity)) = update {
                    app::set_note_opacity(note, opacity, true);
                }
                return 0;
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            let update = with_popup(hwnd, |popup| {
                let metrics = Metrics::new(popup.dpi);
                if popup.dragging_slider {
                    let next = metrics.opacity_from_x(x);
                    if next != popup.opacity {
                        popup.opacity = next;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                            UpdateWindow(hwnd);
                        }
                        return Some((popup.note, next));
                    }
                } else {
                    let hover = metrics.hit_swatch(x, y);
                    if hover != popup.hover_swatch {
                        popup.hover_swatch = hover;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                        }
                    }
                }
                None
            })
            .flatten();
            if let Some((note, opacity)) = update {
                app::set_note_opacity(note, opacity, false);
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            enum Action {
                None,
                Pastel(HWND, u8),
                Custom(HWND, u32),
                Slider(HWND, u8),
            }
            let action = with_popup(hwnd, |popup| {
                let metrics = Metrics::new(popup.dpi);
                if let Some(index) = metrics.hit_swatch(x, y) {
                    if index < PASTEL_SWATCHES.len() {
                        let theme = PASTEL_SWATCHES[index].theme;
                        popup.color = editor::Palette::theme(theme).paper;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                        }
                        return Action::Pastel(popup.note, theme);
                    }
                    popup.picking_color = true;
                    return Action::Custom(popup.note, popup.color);
                }
                if metrics.hit_slider(x, y) {
                    popup.dragging_slider = true;
                    let opacity = metrics.opacity_from_x(x);
                    popup.opacity = opacity;
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, null(), 0);
                        UpdateWindow(hwnd);
                    }
                    return Action::Slider(popup.note, opacity);
                }
                Action::None
            })
            .unwrap_or(Action::None);

            match action {
                Action::Pastel(note, theme) => app::set_note_theme(note, theme),
                Action::Custom(note, initial) => {
                    unsafe {
                        DestroyWindow(hwnd);
                    }
                    if let Some(color) = pick_custom_color(note, initial) {
                        app::set_note_custom_color(note, color);
                    }
                }
                Action::Slider(note, opacity) => app::set_note_opacity(note, opacity, false),
                Action::None => (),
            }
            return 0;
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let commit = with_popup(hwnd, |popup| {
                if popup.dragging_slider {
                    popup.dragging_slider = false;
                    Some((popup.note, popup.opacity))
                } else {
                    None
                }
            })
            .flatten();
            unsafe {
                if msg == WM_LBUTTONUP && GetCapture() == hwnd {
                    ReleaseCapture();
                }
            }
            if let Some((note, opacity)) = commit {
                app::set_note_opacity(note, opacity, true);
            }
            return 0;
        }
        WM_SETCURSOR => {
            if lp as u16 as u32 == HTCLIENT
                && let Some(hand) = with_popup(hwnd, |popup| {
                    let mut cursor = POINT::default();
                    unsafe {
                        GetCursorPos(&mut cursor);
                        ScreenToClient(hwnd, &mut cursor);
                    }
                    let metrics = Metrics::new(popup.dpi);
                    popup.dragging_slider
                        || metrics.hit_swatch(cursor.x, cursor.y).is_some()
                        || metrics.hit_slider(cursor.x, cursor.y)
                })
            {
                let cursor = if hand { IDC_HAND } else { IDC_ARROW };
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), cursor));
                }
                return 1;
            }
        }
        _ => (),
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn color_parts(color: u32) -> (u8, u8, u8) {
    (
        (color & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        ((color >> 16) & 0xff) as u8,
    )
}

fn pack_bgra(r: u8, g: u8, b: u8) -> u32 {
    u32::from(b) | (u32::from(g) << 8) | (u32::from(r) << 16) | 0xff00_0000
}

fn blend_over(dst: u32, src: (u8, u8, u8), alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return pack_bgra(src.0, src.1, src.2);
    }
    let db = dst & 0xff;
    let dg = (dst >> 8) & 0xff;
    let dr = (dst >> 16) & 0xff;
    let inv = 255 - a;
    let mix = |s: u8, d: u32| -> u8 {
        let t = u32::from(s) * a + d * inv + 128;
        ((t + (t >> 8)) >> 8) as u8
    };
    pack_bgra(mix(src.0, dr), mix(src.1, dg), mix(src.2, db))
}

struct PopupTheme {
    bg: (u8, u8, u8),
    border: (u8, u8, u8),
    divider: (u8, u8, u8),
    selected_ring: (u8, u8, u8),
    hover_ring: (u8, u8, u8),
    track: (u8, u8, u8),
    track_fill: (u8, u8, u8),
    thumb_border: (u8, u8, u8),
    thumb_fill: (u8, u8, u8),
    text: u32,
}

fn is_dark_color(color: u32) -> bool {
    let (r, g, b) = color_parts(color);
    (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000 < 128
}

fn popup_theme(note_color: u32) -> PopupTheme {
    if is_dark_color(note_color) {
        PopupTheme {
            bg: (36, 38, 43),
            border: (68, 71, 78),
            divider: (58, 61, 68),
            selected_ring: (218, 222, 230),
            hover_ring: (120, 124, 134),
            track: (68, 71, 78),
            track_fill: (148, 156, 170),
            thumb_border: (186, 192, 204),
            thumb_fill: (239, 240, 243),
            text: rgb(239, 240, 243),
        }
    } else {
        PopupTheme {
            bg: (250, 250, 250),
            border: (214, 216, 220),
            divider: (228, 229, 232),
            selected_ring: (68, 70, 74),
            hover_ring: (185, 188, 194),
            track: (208, 210, 214),
            track_fill: (140, 144, 152),
            thumb_border: (122, 126, 134),
            thumb_fill: (255, 255, 255),
            text: rgb(41, 41, 40),
        }
    }
}

struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
}

impl Canvas<'_> {
    fn circle(&mut self, cx: f32, cy: f32, radius: f32, color: (u8, u8, u8)) {
        let min_x = (cx - radius - 1.5).floor().max(0.0) as i32;
        let max_x = (cx + radius + 1.5).ceil().min(self.width as f32 - 1.0) as i32;
        let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
        let max_y = (cy + radius + 1.5).ceil().min(self.height as f32 - 1.0) as i32;
        let outer_lim_sq = (radius + 0.5) * (radius + 0.5);
        let inner_r = (radius - 0.5).max(0.0);
        let inner_lim_sq = inner_r * inner_r;
        let solid = pack_bgra(color.0, color.1, color.2);
        for y in min_y..=max_y {
            let row = y as usize * self.width as usize;
            let dy = y as f32 + 0.5 - cy;
            let dy_sq = dy * dy;
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dist_sq = dx * dx + dy_sq;
                if dist_sq >= outer_lim_sq {
                    continue;
                }
                let idx = row + x as usize;
                if dist_sq <= inner_lim_sq {
                    self.pixels[idx] = solid;
                } else {
                    let alpha = (radius + 0.5 - dist_sq.sqrt()).clamp(0.0, 1.0);
                    self.pixels[idx] = blend_over(self.pixels[idx], color, alpha);
                }
            }
        }
    }

    fn ring(&mut self, cx: f32, cy: f32, inner: f32, outer: f32, color: (u8, u8, u8)) {
        let min_x = (cx - outer - 1.5).floor().max(0.0) as i32;
        let max_x = (cx + outer + 1.5).ceil().min(self.width as f32 - 1.0) as i32;
        let min_y = (cy - outer - 1.5).floor().max(0.0) as i32;
        let max_y = (cy + outer + 1.5).ceil().min(self.height as f32 - 1.0) as i32;
        let outer_lim_sq = (outer + 0.5) * (outer + 0.5);
        let inner_skip = (inner - 0.5).max(0.0);
        let inner_lim_sq = inner_skip * inner_skip;
        for y in min_y..=max_y {
            let row = y as usize * self.width as usize;
            let dy = y as f32 + 0.5 - cy;
            let dy_sq = dy * dy;
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dist_sq = dx * dx + dy_sq;
                if dist_sq >= outer_lim_sq || dist_sq <= inner_lim_sq {
                    continue;
                }
                let dist = dist_sq.sqrt();
                let a_outer = (outer + 0.5 - dist).clamp(0.0, 1.0);
                let a_inner = (dist - (inner - 0.5)).clamp(0.0, 1.0);
                let alpha = a_outer.min(a_inner);
                if alpha > 0.0 {
                    let idx = row + x as usize;
                    self.pixels[idx] = blend_over(self.pixels[idx], color, alpha);
                }
            }
        }
    }

    fn capsule(&mut self, x0: f32, x1: f32, cy: f32, radius: f32, color: (u8, u8, u8)) {
        let left = x0.min(x1);
        let right = x0.max(x1);
        let min_x = (left - radius - 1.5).floor().max(0.0) as i32;
        let max_x = (right + radius + 1.5).ceil().min(self.width as f32 - 1.0) as i32;
        let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
        let max_y = (cy + radius + 1.5).ceil().min(self.height as f32 - 1.0) as i32;
        for y in min_y..=max_y {
            let row = y as usize * self.width as usize;
            let dy = y as f32 + 0.5 - cy;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let clamped = px.clamp(left, right);
                let dx = px - clamped;
                let dist = (dx * dx + dy * dy).sqrt();
                let alpha = (radius + 0.5 - dist).clamp(0.0, 1.0);
                if alpha > 0.0 {
                    let idx = row + x as usize;
                    self.pixels[idx] = blend_over(self.pixels[idx], color, alpha);
                }
            }
        }
    }

    fn plus(&mut self, cx: f32, cy: f32, arm: f32, half_thick: f32, color: (u8, u8, u8)) {
        let min_x = (cx - arm - 1.5).floor().max(0.0) as i32;
        let max_x = (cx + arm + 1.5).ceil().min(self.width as f32 - 1.0) as i32;
        let min_y = (cy - arm - 1.5).floor().max(0.0) as i32;
        let max_y = (cy + arm + 1.5).ceil().min(self.height as f32 - 1.0) as i32;
        for y in min_y..=max_y {
            let row = y as usize * self.width as usize;
            let dy = (y as f32 + 0.5 - cy).abs();
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5 - cx).abs();
                let h_bar = (arm + 0.5 - dx)
                    .clamp(0.0, 1.0)
                    .min((half_thick + 0.5 - dy).clamp(0.0, 1.0));
                let v_bar = (arm + 0.5 - dy)
                    .clamp(0.0, 1.0)
                    .min((half_thick + 0.5 - dx).clamp(0.0, 1.0));
                let alpha = h_bar.max(v_bar);
                if alpha > 0.0 {
                    let idx = row + x as usize;
                    self.pixels[idx] = blend_over(self.pixels[idx], color, alpha);
                }
            }
        }
    }
}

fn paint_popup(hwnd: HWND, popup: &mut Popup) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(hwnd, &mut ps) };
    if dc.is_null() {
        return;
    }
    let metrics = Metrics::new(popup.dpi);
    let (w, h) = (metrics.width, metrics.height);
    let dpi = popup.dpi;
    let color = popup.color;
    let opacity = popup.opacity;
    let hover_swatch = popup.hover_swatch;
    let font = popup.font;
    let theme = popup_theme(color);

    let Some((mem_dc, pixels)) = popup.ensure_buffer(dc, w, h) else {
        unsafe {
            EndPaint(hwnd, &ps);
        }
        return;
    };
    pixels.fill(pack_bgra(theme.bg.0, theme.bg.1, theme.bg.2));

    // Subtle 1px outer border
    let border = pack_bgra(theme.border.0, theme.border.1, theme.border.2);
    for x in 0..w as usize {
        pixels[x] = border;
        pixels[(h as usize - 1) * w as usize + x] = border;
    }
    for y in 0..h as usize {
        pixels[y * w as usize] = border;
        pixels[y * w as usize + w as usize - 1] = border;
    }

    let s = metrics.scale;
    let mut canvas = Canvas {
        pixels,
        width: w,
        height: h,
    };
    // Draw 5 pastel swatches + 1 custom swatch
    for i in 0..6 {
        let cx = metrics.swatch_cxs[i];
        let cy = metrics.swatch_cy;
        let (fill, ring, selected, is_custom) = if i < PASTEL_SWATCHES.len() {
            let swatch = &PASTEL_SWATCHES[i];
            (
                swatch.fill,
                swatch.border,
                color == editor::Palette::theme(swatch.theme).paper,
                false,
            )
        } else {
            let custom = color & 0x00ff_ffff;
            let rim = if is_dark_color(custom) {
                mix_color(custom, rgb(255, 255, 255), 42)
            } else {
                mix_color(custom, rgb(0, 0, 0), 38)
            };
            (
                custom,
                rim,
                !PASTEL_SWATCHES
                    .iter()
                    .any(|swatch| editor::Palette::theme(swatch.theme).paper == custom),
                true,
            )
        };

        if selected {
            canvas.ring(
                cx,
                cy,
                metrics.swatch_r + 2.2 * s,
                metrics.swatch_r + 4.1 * s,
                theme.selected_ring,
            );
        } else if hover_swatch == Some(i) {
            canvas.ring(
                cx,
                cy,
                metrics.swatch_r + 2.0 * s,
                metrics.swatch_r + 3.5 * s,
                theme.hover_ring,
            );
        }

        canvas.circle(cx, cy, metrics.swatch_r, color_parts(ring));
        canvas.circle(
            cx,
            cy,
            (metrics.swatch_r - 1.4 * s).max(1.0),
            color_parts(fill),
        );

        if is_custom {
            let glyph = if is_dark_color(fill) {
                (232, 234, 238)
            } else {
                (64, 66, 70)
            };
            canvas.plus(cx, cy, 4.2 * s, 0.85 * s, glyph);
        }
    }

    // Opacity slider track & thumb
    let thumb_x = metrics.thumb_x(opacity);
    let track_r = 2.2 * s;
    canvas.capsule(
        metrics.track_left,
        metrics.track_right,
        metrics.slider_cy,
        track_r,
        theme.track,
    );
    canvas.capsule(
        metrics.track_left,
        thumb_x,
        metrics.slider_cy,
        track_r,
        theme.track_fill,
    );
    let thumb_r = 7.5 * s;
    canvas.circle(thumb_x, metrics.slider_cy, thumb_r, theme.thumb_border);
    canvas.circle(
        thumb_x,
        metrics.slider_cy,
        (thumb_r - 1.9 * s).max(1.0),
        theme.thumb_fill,
    );

    // Horizontal divider
    let div_left = scale(14, dpi).max(1);
    let div_right = (w - scale(14, dpi)).min(w - 1);
    let div_color = pack_bgra(theme.divider.0, theme.divider.1, theme.divider.2);
    if metrics.divider_y > 0 && metrics.divider_y < h {
        let row = metrics.divider_y as usize * w as usize;
        canvas.pixels[row + div_left as usize..row + div_right as usize].fill(div_color);
    }

    let label_rect = RECT {
        left: scale(16, dpi),
        top: scale(60, dpi),
        right: w - scale(16, dpi),
        bottom: scale(82, dpi),
    };
    draw_text(
        mem_dc,
        font,
        "Opacity",
        label_rect,
        theme.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let pct = format!("{opacity}%");
    draw_text(
        mem_dc,
        font,
        &pct,
        label_rect,
        theme.text,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
    );

    unsafe {
        BitBlt(dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swatch_and_slider_metrics_hit_testing() {
        let metrics = Metrics::new(96);
        assert_eq!(PASTEL_SWATCHES.len(), 5);
        for (i, &cx) in metrics.swatch_cxs.iter().enumerate() {
            assert_eq!(
                metrics.hit_swatch(cx.round() as i32, metrics.swatch_cy.round() as i32),
                Some(i)
            );
        }
        assert_eq!(metrics.hit_swatch(0, 0), None);
        assert!(metrics.hit_slider(metrics.track_left as i32, metrics.slider_cy as i32));
        assert!(metrics.hit_slider(metrics.track_right as i32, metrics.slider_cy as i32));
        assert!(!metrics.hit_slider(metrics.track_left as i32, 0));

        assert_eq!(metrics.opacity_from_x(-10), MIN_OPACITY);
        assert_eq!(metrics.opacity_from_x(metrics.width + 10), 100);
        let mid_x = ((metrics.track_left + metrics.track_right) * 0.5).round() as i32;
        assert_eq!(metrics.opacity_from_x(mid_x), 60);
    }

    #[test]
    fn popup_theme_matches_dark_and_light_notes() {
        let dark = popup_theme(editor::Palette::theme(2).paper);
        assert!(dark.bg.0 < 64 && dark.bg.1 < 64 && dark.bg.2 < 64);
        assert_eq!(dark.text, rgb(239, 240, 243));

        let light = popup_theme(editor::Palette::theme(1).paper);
        assert!(light.bg.0 > 240 && light.bg.1 > 240 && light.bg.2 > 240);
        assert_eq!(light.text, rgb(41, 41, 40));
    }
}
