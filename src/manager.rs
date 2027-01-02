use crate::{
    app::{self, with_app},
    editor::{Brushes, Palette, mix_color},
    icons::Icons,
    search::{self, SearchQuery},
    storage::{self, DEFAULT_CUSTOM_COLOR},
    tags,
    win::*,
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::{OsString, c_void},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::Once,
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Storage::FileSystem::FileTimeToLocalFileTime,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
        },
        UI::{
            Controls::Dialogs::{CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW},
            Controls::*,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::*,
            Shell::{
                FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
                SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{GUID, HRESULT},
    w,
};

const MANAGER: *const u16 = w!("tackmd.Manager");
const FORM: *const u16 = w!("tackmd.Form");
const PROMPT: *const u16 = w!("tackmd.Prompt");
const FORM_VISUALS_PROP: *const u16 = w!("tackmd.FormVisuals");
const REFRESH: u32 = WM_APP + 20;
const REFRESH_TIMER: usize = 20;
const DRAG_SCROLL_TIMER: usize = 21;

const FILTER: u16 = 101;
const VALUE: u16 = 120;
const BROWSE: u16 = 121;
const CHECK: u16 = 122;
const LABEL: u16 = 123;
const TASKBAR_CHECK: u16 = 124;
const PREVIEW_LABEL: u16 = 125;
const PREVIEW_MINUS: u16 = 126;
const PREVIEW_LINES: u16 = 127;
const PREVIEW_PLUS: u16 = 128;
const SETTINGS_DIALOG_W: i32 = 540;
const SETTINGS_DIALOG_H: i32 = 268;

fn card_height(preview_lines: u8, dpi: u32) -> i32 {
    let s = |v| scale(v, dpi);
    if preview_lines == 0 {
        s(72)
    } else {
        s(66) + i32::from(preview_lines) * s(19) + s(14)
    }
}

fn search_card_height(snippet_lines: u8, dpi: u32) -> i32 {
    let s = |v| scale(v, dpi);
    if snippet_lines == 0 {
        card_height(0, dpi)
    } else {
        s(66) + i32::from(snippet_lines) * s(19) + s(30)
    }
}

// Dark UI palette matching the tackmd Note manager visual design.
const BG_TOOLBAR: u32 = rgb(32, 32, 35);
const BG_SIDEBAR: u32 = rgb(26, 26, 29);
const BG_CANVAS: u32 = rgb(23, 23, 25);
const BG_STATUS: u32 = rgb(28, 28, 30);
const BG_DIALOG: u32 = rgb(30, 30, 34);
const BG_FOOTER: u32 = rgb(24, 24, 27);
const BORDER_SUBTLE: u32 = rgb(52, 52, 56);

const BTN_BG: u32 = rgb(43, 43, 47);
const BTN_HOVER: u32 = rgb(55, 55, 60);
const BTN_PRESS: u32 = rgb(35, 35, 39);
const BTN_BORDER: u32 = rgb(72, 72, 78);

const ACCENT_BG: u32 = rgb(40, 106, 214);
const ACCENT_HOVER: u32 = rgb(52, 120, 230);
const ACCENT_PRESS: u32 = rgb(32, 88, 184);
const ACCENT_BORDER: u32 = rgb(86, 148, 248);

const DANGER_BG: u32 = rgb(196, 56, 62);
const DANGER_HOVER: u32 = rgb(216, 72, 78);
const DANGER_PRESS: u32 = rgb(168, 44, 50);
const DANGER_BORDER: u32 = rgb(228, 96, 102);

const SEARCH_BG: u32 = rgb(38, 38, 41);
const SEARCH_BORDER: u32 = rgb(68, 68, 74);
const SEARCH_FOCUS: u32 = rgb(76, 139, 245);

const TEXT_PRIMARY: u32 = rgb(238, 238, 242);
const TEXT_MUTED: u32 = rgb(162, 162, 172);
const TEXT_DIM: u32 = rgb(138, 138, 148);

const TAG_SEL_BG: u32 = rgb(27, 72, 118);
const TAG_HOVER_BG: u32 = rgb(39, 39, 44);
const TAG_SEL_MUTED: u32 = rgb(176, 204, 236);

const CARD_SEL_RING: u32 = rgb(78, 154, 248);

const SCROLL_THUMB: u32 = rgb(76, 76, 84);
const SCROLL_THUMB_HOVER: u32 = rgb(104, 104, 114);

pub fn register() -> io::Result<()> {
    enable_dark_menus();
    let instance = unsafe { GetModuleHandleW(null()) };
    let app_icon = unsafe { LoadIconW(instance, crate::win::APP_ICON) };
    for (class, proc, icon, style) in [
        (
            MANAGER,
            manager_proc as WNDPROCFunction,
            app_icon,
            CS_DBLCLKS,
        ),
        (
            FORM,
            form_proc as WNDPROCFunction,
            null_mut(),
            0,
        ),
        (
            PROMPT,
            prompt_proc as WNDPROCFunction,
            null_mut(),
            0,
        ),
    ] {
        let spec = WNDCLASSW {
            style,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: icon,
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: null_mut(),
            lpszClassName: class,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&spec) } == 0 {
            return Err(last_error());
        }
    }
    Ok(())
}

type WNDPROCFunction = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub fn open() {
    enable_dark_menus();
    let Some(existing) = with_app(|app| app.manager) else {
        return;
    };
    if !existing.is_null() {
        unsafe {
            if IsIconic(existing) != 0 {
                ShowWindow(existing, SW_RESTORE);
            } else {
                ShowWindow(existing, SW_SHOW);
            }
            SetForegroundWindow(existing);
        }
        return;
    }
    let controller = with_app(|app| app.controller).unwrap();
    let window = create_manager_window(MANAGER);
    if window.is_null() {
        error(controller, last_error());
        return;
    }
    apply_dark_chrome(window);
    with_app(|app| app.manager = window);
    refresh(window, None);
    unsafe {
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
    }
}

fn create_manager_window(class: *const u16) -> HWND {
    // Keep the manager unowned and flagged as an app window so it always shows a taskbar icon,
    // independent of the normal-mode note taskbar setting.
    let title = wide("tackmd · Note manager");
    let mut cursor = POINT::default();
    unsafe {
        GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info);
        let area = info.rcWork;
        let mut dpi_x = 96;
        let mut dpi_y = 96;
        windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(
            monitor,
            windows_sys::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dpi_x,
            &mut dpi_y,
        );
        let width = scale(860, dpi_x);
        let height = scale(600, dpi_y);
        let x = area.left + (area.right - area.left - width).max(0) / 2;
        let y = area.top + (area.bottom - area.top - height).max(0) / 2;
        CreateWindowExW(
            WS_EX_CONTROLPARENT | WS_EX_APPWINDOW,
            class,
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }
}

pub fn refresh_soon(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, REFRESH, 0, 0);
        }
    }
}

pub fn invalidate_path(hwnd: HWND, path: &Path) {
    if !hwnd.is_null() {
        with_manager(hwnd, |state| {
            state.dirty_paths.insert(path.to_owned());
        });
    }
}

fn enable_dark_menus() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
        type FlushMenuThemesFn = unsafe extern "system" fn();
        unsafe {
            let lib = LoadLibraryW(w!("uxtheme.dll"));
            if lib.is_null() {
                return;
            }
            if let Some(proc) = GetProcAddress(lib, 135usize as *const u8) {
                let set_mode: SetPreferredAppModeFn = std::mem::transmute(proc);
                let _ = set_mode(2); // ForceDark for modern dark context menus
            }
            if let Some(proc) = GetProcAddress(lib, 136usize as *const u8) {
                let flush: FlushMenuThemesFn = std::mem::transmute(proc);
                flush();
            }
            FreeLibrary(lib);
        }
    });
}

fn apply_dark_chrome(hwnd: HWND) {
    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
    type AllowDarkModeForWindowFn = unsafe extern "system" fn(HWND, i32) -> i32;
    unsafe {
        if let Some(ux) = Some(LoadLibraryW(w!("uxtheme.dll"))).filter(|h| !h.is_null()) {
            if let Some(proc) = GetProcAddress(ux, 133usize as *const u8) {
                let allow_dark: AllowDarkModeForWindowFn = std::mem::transmute(proc);
                let _ = allow_dark(hwnd, 1);
            }
            FreeLibrary(ux);
        }
        let lib = LoadLibraryW(w!("dwmapi.dll"));
        if lib.is_null() {
            return;
        }
        if let Some(proc) = GetProcAddress(lib, c"DwmSetWindowAttribute".as_ptr().cast()) {
            let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(proc);
            let dark: i32 = 1;
            let _ = set_attr(hwnd, 20, (&dark as *const i32).cast(), 4);
            let _ = set_attr(hwnd, 19, (&dark as *const i32).cast(), 4);
            let caption = BG_TOOLBAR;
            let text = TEXT_PRIMARY;
            let border = BORDER_SUBTLE;
            let _ = set_attr(hwnd, 35, (&caption as *const u32).cast(), 4);
            let _ = set_attr(hwnd, 36, (&text as *const u32).cast(), 4);
            let _ = set_attr(hwnd, 34, (&border as *const u32).cast(), 4);
        }
        FreeLibrary(lib);
    }
}

fn create_dialog_window(
    class: *const u16,
    title: &str,
    owner: HWND,
    client_w: i32,
    client_h: i32,
    params: *const c_void,
) -> HWND {
    let title = wide(title);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME;
    unsafe {
        let monitor = if !owner.is_null() && IsWindow(owner) != 0 && IsWindowVisible(owner) != 0 {
            MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST)
        } else {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info);
        let area = info.rcWork;
        let mut dpi_x = 96;
        let mut dpi_y = 96;
        windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(
            monitor,
            windows_sys::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dpi_x,
            &mut dpi_y,
        );
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(client_w, dpi_x),
            bottom: scale(client_h, dpi_y),
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi_x);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;

        let (x, y) = if !owner.is_null() && IsWindow(owner) != 0 && IsWindowVisible(owner) != 0 {
            let owner_rect = window_rect(owner);
            let cx = owner_rect.left + (owner_rect.right - owner_rect.left - width) / 2;
            let cy = owner_rect.top + (owner_rect.bottom - owner_rect.top - height) / 2;
            (
                cx.clamp(area.left, (area.right - width).max(area.left)),
                cy.clamp(area.top, (area.bottom - height).max(area.top)),
            )
        } else {
            (
                area.left + (area.right - area.left - width).max(0) / 2,
                area.top + (area.bottom - area.top - height).max(0) / 2,
            )
        };
        let hwnd = CreateWindowExW(
            ex_style,
            class,
            title.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            params,
        );
        if !hwnd.is_null() {
            apply_dark_chrome(hwnd);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, 0);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, 0);
        }
        hwnd
    }
}

fn child(parent: HWND, class: *const u16, text: &str, style: u32, ex: u32, id: u16) -> HWND {
    let text = wide(text);
    unsafe {
        CreateWindowExW(
            ex,
            class,
            text.as_ptr(),
            style | WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            parent,
            usize::from(id) as HMENU,
            GetModuleHandleW(null()),
            null(),
        )
    }
}

fn button(parent: HWND, text: &str, id: u16, style: u32) -> HWND {
    child(parent, w!("BUTTON"), text, WS_TABSTOP | style, 0, id)
}

fn set_text(hwnd: HWND, label: &str) {
    let text = wide(label);
    unsafe {
        SetWindowTextW(hwnd, text.as_ptr());
    }
}

fn text(hwnd: HWND) -> String {
    unsafe {
        let size = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0; size as usize + 1];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), size + 1);
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn item(hwnd: HWND, id: u16) -> HWND {
    unsafe { GetDlgItem(hwnd, i32::from(id)) }
}

fn move_control(hwnd: HWND, id: u16, x: i32, y: i32, width: i32, height: i32) {
    unsafe {
        MoveWindow(item(hwnd, id), x, y, width.max(0), height.max(0), 1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SortOrder {
    #[default]
    Recent,
    NameAsc,
    NameDesc,
    OpenFirst,
}

impl SortOrder {
    fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::NameAsc => "Name A\u{2013}Z",
            Self::NameDesc => "Name Z\u{2013}A",
            Self::OpenFirst => "Open first",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
enum TagFilter {
    #[default]
    All,
    Tag(String),
    Untagged,
}

#[derive(Clone)]
struct NoteEntry {
    path: PathBuf,
    title: String,
    tags: Vec<String>,
    color: u32,
    open: bool,
    pinned: bool,
    preview: String,
    folded: String,
    live_rev: Option<u64>,
    modified: Option<SystemTime>,
    timestamp: String,
}

#[derive(Clone)]
struct TagRow {
    filter: TagFilter,
    label: String,
    count: usize,
    total_count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    NewNoteBtn,
    NewTagBtn,
    SearchClear,
    SettingsBtn,
    SortBtn,
    TagRow(usize),
    CardPin(usize),
    Card(usize),
    GridScrollbar,
}

struct CardLayout {
    visible_idx: usize,
    rect: RECT,
    pin_rect: RECT,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CardPlacement {
    col: usize,
    top: i32,
    bottom: i32,
}

#[derive(Clone, Copy)]
struct CachedPreviewLine {
    start: u32,
    end: u32,
    ellipsis: bool,
}

#[derive(Default)]
struct Layout {
    toolbar_rect: RECT,
    new_note_btn: RECT,
    new_tag_btn: RECT,
    search_box: RECT,
    search_edit: RECT,
    search_clear: RECT,
    settings_btn: RECT,
    sidebar_rect: RECT,
    sidebar_list_rect: RECT,
    tag_rows: Vec<(usize, RECT)>,
    sidebar_content_h: i32,
    main_rect: RECT,
    sort_btn: RECT,
    grid_rect: RECT,
    cards: Vec<CardLayout>,
    card_placements: Vec<CardPlacement>,
    preview_lines: Vec<CachedPreviewLine>,
    preview_ranges: Vec<(u32, u32)>,
    grid_cols: usize,
    grid_pad_x: i32,
    grid_card_w: i32,
    grid_gap: i32,
    grid_content_h: i32,
    grid_scroll_track: RECT,
    grid_scroll_thumb: RECT,
    status_rect: RECT,
    resize_grip: RECT,
}

struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl Default for BackBuffer {
    fn default() -> Self {
        Self {
            dc: null_mut(),
            bitmap: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }
}

impl BackBuffer {
    fn begin(&mut self, target: HDC, width: i32, height: i32) -> Option<HDC> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(target);
            }
            if self.dc.is_null() {
                return None;
            }
            if self.bitmap.is_null() || self.width != width || self.height != height {
                self.release_bitmap();
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = null_mut();
                let bmp = CreateDIBSection(
                    self.dc,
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
                SelectObject(self.dc, bmp);
                self.bitmap = bmp;
                self.bits = bits.cast();
                self.width = width;
                self.height = height;
            }
            Some(self.dc)
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        if self.bits.is_null() || self.width <= 0 || self.height <= 0 {
            return &mut [];
        }
        unsafe {
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize)
        }
    }

    fn end(&self, target: HDC, width: i32, height: i32) {
        self.end_rect(
            target,
            RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
        );
    }

    fn end_rect(&self, target: HDC, rect: RECT) {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if !self.dc.is_null() && w > 0 && h > 0 {
            unsafe {
                BitBlt(
                    target,
                    rect.left,
                    rect.top,
                    w,
                    h,
                    self.dc,
                    rect.left,
                    rect.top,
                    SRCCOPY,
                );
            }
        }
    }

    fn release_bitmap(&mut self) {
        if !self.bitmap.is_null() {
            unsafe {
                DeleteObject(self.bitmap);
            }
            self.bitmap = null_mut();
            self.bits = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.release_bitmap();
        if !self.dc.is_null() {
            unsafe {
                DeleteDC(self.dc);
            }
        }
    }
}

struct ManagerFonts {
    dpi: u32,
    ui: HFONT,
    ui_semibold: HFONT,
    section: HFONT,
    small: HFONT,
    pill: HFONT,
    card_title: HFONT,
    card_body: HFONT,
    card_body_bold: HFONT,
    card_body_h: i32,
    card_body_bold_h: i32,
}

impl Default for ManagerFonts {
    fn default() -> Self {
        Self {
            dpi: 0,
            ui: null_mut(),
            ui_semibold: null_mut(),
            section: null_mut(),
            small: null_mut(),
            pill: null_mut(),
            card_title: null_mut(),
            card_body: null_mut(),
            card_body_bold: null_mut(),
            card_body_h: 0,
            card_body_bold_h: 0,
        }
    }
}

impl ManagerFonts {
    fn ensure(&mut self, dpi: u32) {
        if self.dpi == dpi && !self.ui.is_null() {
            return;
        }
        self.release();
        self.dpi = dpi;
        self.ui = make_font(scale(14, dpi), 400);
        self.ui_semibold = make_font(scale(14, dpi), 600);
        self.section = make_font(scale(11, dpi), 600);
        self.small = make_font(scale(12, dpi), 400);
        self.pill = self.small;
        self.card_title = make_font(scale(17, dpi), 700);
        self.card_body = make_font(scale(14, dpi), 400);
        self.card_body_bold = make_font(scale(14, dpi), 700);
        self.card_body_h = font_line_height(self.card_body, scale(16, dpi));
        self.card_body_bold_h = font_line_height(self.card_body_bold, scale(16, dpi));
    }

    fn release(&mut self) {
        self.pill = null_mut();
        for slot in [
            &mut self.ui,
            &mut self.ui_semibold,
            &mut self.section,
            &mut self.small,
            &mut self.card_title,
            &mut self.card_body,
            &mut self.card_body_bold,
        ] {
            if !slot.is_null() {
                unsafe {
                    DeleteObject(*slot);
                }
                *slot = null_mut();
            }
        }
        self.card_body_h = 0;
        self.card_body_bold_h = 0;
    }
}

struct ControlFont {
    dpi: u32,
    weight: i32,
    font: HFONT,
}

impl ControlFont {
    fn new(weight: i32) -> Self {
        Self {
            dpi: 0,
            weight,
            font: null_mut(),
        }
    }

    fn get(&mut self, dpi: u32) -> HFONT {
        if self.dpi != dpi || self.font.is_null() {
            if !self.font.is_null() {
                unsafe {
                    DeleteObject(self.font);
                }
            }
            self.dpi = dpi;
            self.font = make_font(scale(14, dpi), self.weight);
        }
        self.font
    }
}

impl Drop for ControlFont {
    fn drop(&mut self) {
        if !self.font.is_null() {
            unsafe {
                DeleteObject(self.font);
            }
        }
    }
}

impl Drop for ManagerFonts {
    fn drop(&mut self) {
        self.release();
    }
}

fn make_font(height_px: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -height_px.max(1),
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
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        )
    }
}

fn font_line_height(font: HFONT, fallback: i32) -> i32 {
    if font.is_null() {
        return fallback;
    }
    unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() {
            return fallback;
        }
        let prev = SelectObject(dc, font);
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm) != 0;
        SelectObject(dc, prev);
        ReleaseDC(null_mut(), dc);
        if ok && tm.tmHeight > 0 {
            tm.tmHeight
        } else {
            fallback
        }
    }
}

fn centered_edit_bounds(box_rect: RECT, font: HFONT, dpi: u32) -> (i32, i32) {
    let box_h = (box_rect.bottom - box_rect.top).max(1);
    // Size the EDIT control to the font's full tmHeight so its CS_PARENTDC caret stays within WS_CLIPCHILDREN bounds.
    let edit_h = font_line_height(font, scale(20, dpi)).min(box_h);
    let top = box_rect.top + (box_h - edit_h) / 2;
    (top, edit_h)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragSelectMode {
    Replace,
    Add,
    Toggle,
}

struct MarqueeDrag {
    start_client_x: i32,
    start_client_y: i32,
    last_client_x: i32,
    last_client_y: i32,
    start_x: i32,
    start_y: i32,
    cur_x: i32,
    cur_y: i32,
    base_selected: BTreeSet<PathBuf>,
    base_anchor: Option<usize>,
    base_focus: Option<usize>,
    mode: DragSelectMode,
    origin_card: Option<usize>,
    active: bool,
    scroll_timer: bool,
}

struct Manager {
    root: PathBuf,
    notes: Vec<NoteEntry>,
    dirty_paths: BTreeSet<PathBuf>,
    tag_rows: Vec<TagRow>,
    visible: Vec<usize>,
    active_tag: TagFilter,
    query_text: String,
    query: SearchQuery,
    scope_total: usize,
    sort: SortOrder,
    selected: BTreeSet<PathBuf>,
    anchor: Option<usize>,
    focus_idx: Option<usize>,
    sidebar_scroll: i32,
    grid_scroll: i32,
    hover: Option<HitTarget>,
    pressed: Option<HitTarget>,
    tracking_mouse: bool,
    dragging_scroll: Option<(i32, i32)>,
    drag_select: Option<MarqueeDrag>,
    last_marquee_rect: Option<RECT>,
    search_body_cache: BTreeMap<PathBuf, (Option<SystemTime>, Option<u64>, String)>,
    wide_buf: Vec<u16>,
    pill_buf: Vec<(RECT, String)>,
    pill_ranges: Vec<(usize, usize)>,
    layout: Layout,
    buffer: BackBuffer,
    fonts: ManagerFonts,
    icons: Icons,
    brushes: Brushes,
    orig_edit_proc: Option<WNDPROCFunction>,
    search_focused: bool,
    custom_colors: [u32; 16],
    preview_lines: u8,
    cached_preview_lines: u8,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            notes: Vec::new(),
            dirty_paths: BTreeSet::new(),
            tag_rows: Vec::new(),
            visible: Vec::new(),
            active_tag: TagFilter::All,
            query_text: String::new(),
            query: SearchQuery::default(),
            scope_total: 0,
            sort: SortOrder::Recent,
            selected: BTreeSet::new(),
            anchor: None,
            focus_idx: None,
            sidebar_scroll: 0,
            grid_scroll: 0,
            hover: None,
            pressed: None,
            tracking_mouse: false,
            dragging_scroll: None,
            drag_select: None,
            last_marquee_rect: None,
            search_body_cache: BTreeMap::new(),
            wide_buf: Vec::new(),
            pill_buf: Vec::new(),
            pill_ranges: Vec::new(),
            layout: Layout::default(),
            buffer: BackBuffer::default(),
            fonts: ManagerFonts::default(),
            icons: Icons::default(),
            brushes: Brushes::default(),
            orig_edit_proc: None,
            search_focused: false,
            preview_lines: storage::DEFAULT_PREVIEW_LINES,
            cached_preview_lines: storage::DEFAULT_PREVIEW_LINES,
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

fn with_manager<T>(hwnd: HWND, use_state: impl FnOnce(&mut Manager) -> T) -> Option<T> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Manager>;
    if ptr.is_null() {
        return None;
    }
    let mut state = unsafe { &*ptr }.try_borrow_mut().ok()?;
    Some(use_state(&mut state))
}

unsafe extern "system" fn search_edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let parent = unsafe { GetParent(hwnd) };
    let orig = with_manager(parent, |state| state.orig_edit_proc).flatten();
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = msg == WM_SETFOCUS;
            with_manager(parent, |s| s.search_focused = focused);
            if let Some(proc) = orig {
                let res = unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) };
                let box_rect = with_manager(parent, |s| s.layout.search_box);
                if let Some(r) = box_rect {
                    unsafe {
                        InvalidateRect(parent, &r, 0);
                    }
                }
                if text(hwnd).is_empty() {
                    unsafe {
                        InvalidateRect(hwnd, null(), 1);
                        if focused {
                            UpdateWindow(hwnd);
                        }
                    }
                }
                return res;
            }
        }
        WM_ERASEBKGND => {
            let dc = wp as HDC;
            if !dc.is_null()
                && let Some(brush) = with_manager(parent, |s| s.brushes.brush(SEARCH_BG))
            {
                let rect = client_rect(hwnd);
                unsafe {
                    FillRect(dc, &rect, brush);
                }
                return 1;
            }
        }
        WM_SETTEXT => {
            if let Some(proc) = orig {
                let res = unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) };
                unsafe {
                    InvalidateRect(hwnd, null(), 1);
                }
                return res;
            }
        }
        WM_KEYDOWN => {
            if wp as u16 == VK_ESCAPE {
                if !text(hwnd).is_empty() {
                    set_text(hwnd, "");
                } else {
                    unsafe {
                        SetFocus(parent);
                    }
                }
                return 0;
            }
            if wp as u16 == VK_RETURN {
                let first = with_manager(parent, |s| {
                    s.visible.first().map(|&idx| s.notes[idx].path.clone())
                })
                .flatten();
                if let Some(path) = first {
                    let _ = with_app(|app| app.show_note(&path, true));
                    refresh(parent, None);
                }
                return 0;
            }
            if matches!(wp as u16, 0x41 | 0x46)
                && unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0
            {
                unsafe {
                    SendMessageW(hwnd, EM_SETSEL, 0, -1);
                }
                return 0;
            }
        }
        WM_CHAR if matches!(wp as u16, 1 | 6 | 13 | 27) => {
            return 0;
        }
        WM_PAINT => {
            if let Some(proc) = orig {
                let res = unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) };
                let focused = with_manager(parent, |s| s.search_focused)
                    .unwrap_or_else(|| unsafe { GetFocus() == hwnd });
                if text(hwnd).is_empty() && !focused {
                    let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
                    let custom_dc = wp as HDC;
                    let dc = if !custom_dc.is_null() {
                        custom_dc
                    } else {
                        unsafe { GetDC(hwnd) }
                    };
                    if !dc.is_null() {
                        let rect = client_rect(hwnd);
                        let font = with_manager(parent, |s| {
                            s.fonts.ensure(dpi);
                            s.fonts.ui
                        })
                        .unwrap_or(null_mut());
                        let saved = unsafe { SaveDC(dc) };
                        if !font.is_null() {
                            unsafe {
                                SelectObject(dc, font);
                            }
                        }
                        unsafe {
                            SetBkMode(dc, TRANSPARENT as i32);
                            SetTextColor(dc, TEXT_MUTED);
                        }
                        let mut label = wide("Search");
                        let mut draw_rect = rect;
                        unsafe {
                            DrawTextW(
                                dc,
                                label.as_mut_ptr(),
                                -1,
                                &mut draw_rect,
                                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                            );
                            RestoreDC(dc, saved);
                            if custom_dc.is_null() {
                                ReleaseDC(hwnd, dc);
                            }
                        }
                    }
                }
                return res;
            }
        }
        _ => (),
    }
    if let Some(proc) = orig {
        unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
}

unsafe extern "system" fn manager_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let mut manager = Manager::default();
            manager.preview_lines = with_app(|app| app.store.preview_lines)
                .unwrap_or(storage::DEFAULT_PREVIEW_LINES);
            let search = child(
                hwnd,
                w!("EDIT"),
                "",
                ES_AUTOHSCROLL as u32 | WS_TABSTOP,
                0,
                FILTER,
            );
            let orig = unsafe {
                SetWindowLongPtrW(search, GWLP_WNDPROC, search_edit_proc as *const () as isize)
            };
            if orig != 0 {
                manager.orig_edit_proc =
                    Some(unsafe { std::mem::transmute::<isize, WNDPROCFunction>(orig) });
            }
            unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    Box::into_raw(Box::new(RefCell::new(manager))) as isize,
                );
            }
            apply_search_font(hwnd);
            recompute_layout(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            unsafe {
                SetTextColor(dc, TEXT_PRIMARY);
                SetBkColor(dc, SEARCH_BG);
            }
            if let Some(brush) = with_manager(hwnd, |s| s.brushes.brush(SEARCH_BG)) {
                return brush as LRESULT;
            }
        }
        WM_COMMAND => {
            let id = wp as u16;
            let notice = (wp >> 16) as u16 as u32;
            if id == FILTER && notice == EN_CHANGE {
                with_manager(hwnd, |state| {
                    state.grid_scroll = 0;
                });
                populate(hwnd);
                invalidate_search(hwnd);
            }
            return 0;
        }
        WM_PAINT => {
            paint_manager(hwnd);
            return 0;
        }
        WM_SIZE => {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return 0;
        }
        WM_NCHITTEST => {
            let result = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            if result == HTCLIENT as LRESULT && unsafe { IsZoomed(hwnd) == 0 } {
                let (sx, sy) = point(lp);
                let mut pt = POINT { x: sx, y: sy };
                unsafe {
                    ScreenToClient(hwnd, &mut pt);
                }
                let over_grip = with_manager(hwnd, |s| unsafe {
                    PtInRect(&s.layout.resize_grip, pt) != 0
                })
                .unwrap_or(false);
                if over_grip {
                    return HTBOTTOMRIGHT as LRESULT;
                }
            }
            return result;
        }
        WM_SETCURSOR => {
            if (lp as u16) as u32 == HTCLIENT {
                let mut pt = POINT::default();
                unsafe {
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                }
                let (hit, over_search_input, drag_active) = with_manager(hwnd, |s| {
                    let drag_active = s.drag_select.as_ref().is_some_and(|d| d.active);
                    let hit = hit_test(s, hwnd, pt.x, pt.y);
                    let over_search = hit.is_none()
                        && unsafe { PtInRect(&s.layout.search_box, pt) != 0 }
                        && pt.x >= s.layout.search_edit.left;
                    (hit, over_search, drag_active)
                })
                .unwrap_or((None, false, false));
                let cursor_id = if drag_active {
                    IDC_ARROW
                } else {
                    match hit {
                        Some(
                            HitTarget::NewNoteBtn
                            | HitTarget::NewTagBtn
                            | HitTarget::SearchClear
                            | HitTarget::SettingsBtn
                            | HitTarget::SortBtn
                            | HitTarget::TagRow(_)
                            | HitTarget::CardPin(_),
                        ) => IDC_HAND,
                        None if over_search_input => IDC_IBEAM,
                        _ => IDC_ARROW,
                    }
                };
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), cursor_id));
                }
                return 1;
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            on_mouse_move(hwnd, x, y);
            return 0;
        }
        WM_MOUSELEAVE => {
            let dirty = with_manager(hwnd, |s| {
                s.tracking_mouse = false;
                s.hover.take().map(|prev| target_rect(s, prev))
            })
            .flatten();
            if let Some(rect) = dirty {
                unsafe {
                    InvalidateRect(hwnd, &rect, 0);
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            on_left_down(hwnd, x, y);
            return 0;
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            on_left_up(hwnd, x, y);
            return 0;
        }
        WM_CAPTURECHANGED => {
            let changed = with_manager(hwnd, |s| {
                let mut dirty = s.dragging_scroll.take().is_some();
                if let Some(drag) = s.drag_select.take() {
                    if drag.scroll_timer {
                        unsafe {
                            KillTimer(hwnd, DRAG_SCROLL_TIMER);
                        }
                    }
                    dirty = true;
                }
                if s.pressed.take().is_some() {
                    dirty = true;
                }
                dirty
            })
            .unwrap_or(false);
            if changed {
                recompute_layout(hwnd);
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = point(lp);
            on_left_double_click(hwnd, x, y);
            return 0;
        }
        WM_RBUTTONUP => {
            let (x, y) = point(lp);
            on_right_click(hwnd, x, y);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = (wp >> 16) as i16 as i32;
            let (sx, sy) = point(lp);
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                ScreenToClient(hwnd, &mut pt);
            }
            on_wheel(hwnd, pt.x, pt.y, delta);
            return 0;
        }
        WM_KEYDOWN => {
            if on_key_down(hwnd, wp as u16) {
                return 0;
            }
        }
        REFRESH => {
            unsafe {
                SetTimer(hwnd, REFRESH_TIMER, 150, None);
            }
            return 0;
        }
        WM_TIMER if wp == REFRESH_TIMER => {
            unsafe {
                KillTimer(hwnd, REFRESH_TIMER);
            }
            refresh(hwnd, None);
            return 0;
        }
        WM_TIMER if wp == DRAG_SCROLL_TIMER => {
            on_drag_scroll_timer(hwnd);
            return 0;
        }
        WM_GETMINMAXINFO => {
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
            let bounds = unsafe { &mut *(lp as *mut MINMAXINFO) };
            bounds.ptMinTrackSize.x = scale(560, dpi);
            bounds.ptMinTrackSize.y = scale(360, dpi);
        }
        WM_DPICHANGED => {
            dpi_change_manager(hwnd, lp);
            return 0;
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            return 0;
        }
        WM_NCDESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<Manager>;
            if !ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
            with_app(|app| {
                if app.manager == hwnd {
                    app.manager = null_mut();
                }
            });
        }
        _ => (),
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn apply_search_font(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let font = with_manager(hwnd, |s| {
        s.fonts.ensure(dpi);
        s.fonts.ui
    });
    if let Some(font) = font {
        let search = item(hwnd, FILTER);
        if !search.is_null() {
            unsafe {
                SendMessageW(search, WM_SETFONT, font as WPARAM, 1);
            }
        }
    }
}

fn dpi_change_manager(hwnd: HWND, lp: LPARAM) {
    let rect = unsafe { &*(lp as *const RECT) };
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    apply_search_font(hwnd);
    recompute_layout(hwnd);
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn invalidate_search(hwnd: HWND) {
    if let Some(rect) = with_manager(hwnd, |s| s.layout.search_box) {
        unsafe {
            InvalidateRect(hwnd, &rect, 0);
        }
    }
}

fn sync_closed_entry(
    full: &Path,
    path: PathBuf,
    cache: &mut BTreeMap<PathBuf, NoteEntry>,
    modified: Option<SystemTime>,
    preview_lines: u8,
    now: SystemTime,
) -> NoteEntry {
    if let Some(mut cached) = cache.remove(&path)
        && !cached.open
        && cached.modified.is_some()
        && cached.modified == modified
    {
        cached.timestamp = modified
            .map(|t| format_timestamp(t, now))
            .unwrap_or_default();
        return cached;
    }
    let text = fs::read_to_string(full).unwrap_or_default();
    let note_state = storage::state_from_text(&text).unwrap_or_default();
    build_note_entry(
        path,
        &text,
        note_state,
        false,
        None,
        modified,
        preview_lines,
        now,
    )
}

fn format_empty_state(notes_empty: bool, query: &SearchQuery) -> String {
    if notes_empty {
        "No notes yet. Click + New Note to create one.".to_owned()
    } else if query.is_active() {
        format!("No notes match '{}'", query.raw_trimmed)
    } else {
        "No notes match the current filter.".to_owned()
    }
}

fn format_footer_status(
    visible_len: usize,
    scope_total: usize,
    selected_len: usize,
    query_active: bool,
) -> String {
    if query_active {
        let noun = if scope_total == 1 { "Note" } else { "Notes" };
        format!("{visible_len} of {scope_total} {noun} | Selected: {selected_len}")
    } else {
        let noun = if visible_len == 1 { "Note" } else { "Notes" };
        format!("{visible_len} {noun} | Selected: {selected_len}")
    }
}

fn build_note_entry(
    path: PathBuf,
    text: &str,
    note_state: storage::State,
    open: bool,
    live_rev: Option<u64>,
    modified: Option<SystemTime>,
    preview_lines: u8,
    now: SystemTime,
) -> NoteEntry {
    let title = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let tags = tags::from_text(text);
    let preview = extract_preview(text, preview_lines);
    let folded = search::build_folded_entry(&title, text);
    let timestamp = modified
        .map(|t| format_timestamp(t, now))
        .unwrap_or_default();
    NoteEntry {
        path,
        title,
        tags,
        color: note_state.color,
        open,
        pinned: note_state.pinned,
        preview,
        folded,
        live_rev,
        modified,
        timestamp,
    }
}

fn refresh(hwnd: HWND, select_path: Option<PathBuf>) {
    unsafe {
        KillTimer(hwnd, REFRESH_TIMER);
    }
    let Some((root, saved_tags, preview_lines)) = with_app(|app| {
        (
            app.store.root.clone(),
            app.store.saved_tags.clone(),
            app.store.preview_lines,
        )
    }) else {
        return;
    };
    let paths = match storage::note_files(&root) {
        Ok(paths) => paths,
        Err(err) => {
            error(hwnd, err);
            return;
        }
    };
    let (prev_root, prev_preview_lines, prev_notes, dirty_paths) = with_manager(hwnd, |state| {
        (
            state.root.clone(),
            state.cached_preview_lines,
            std::mem::take(&mut state.notes),
            std::mem::take(&mut state.dirty_paths),
        )
    })
    .unwrap_or_default();
    let mut cache: BTreeMap<PathBuf, NoteEntry> =
        if prev_root == root && prev_preview_lines == preview_lines {
            prev_notes
                .into_iter()
                .filter(|entry| !dirty_paths.contains(&entry.path))
                .map(|entry| (entry.path.clone(), entry))
                .collect()
        } else {
            BTreeMap::new()
        };

    let now = SystemTime::now();
    let notes: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let full = root.join(&path);
            let live_meta = with_app(|app| app.live_note_meta(&path)).flatten();
            let modified = fs::metadata(&full).ok().and_then(|m| m.modified().ok());
            if let Some((live_state, live_rev)) = live_meta {
                if let Some(mut cached) = cache.remove(&path)
                    && cached.open
                    && cached.live_rev == Some(live_rev)
                {
                    cached.color = live_state.color;
                    cached.pinned = live_state.pinned;
                    cached.modified = modified;
                    cached.timestamp = modified
                        .map(|t| format_timestamp(t, now))
                        .unwrap_or_default();
                    return cached;
                }
                let snapshot = with_app(|app| app.live_note_snapshot(&path)).flatten();
                let text = snapshot
                    .as_ref()
                    .map(|(_, body)| body.clone())
                    .or_else(|| fs::read_to_string(&full).ok())
                    .unwrap_or_default();
                let note_state = snapshot.as_ref().map_or(live_state, |(s, _)| *s);
                return build_note_entry(
                    path,
                    &text,
                    note_state,
                    true,
                    Some(live_rev),
                    modified,
                    preview_lines,
                    now,
                );
            }
            sync_closed_entry(&full, path, &mut cache, modified, preview_lines, now)
        })
        .collect();

    with_manager(hwnd, |state| {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for tag in saved_tags {
            counts.entry(tag).or_insert(0);
        }
        let mut untagged_count = 0usize;
        for note in &notes {
            if note.tags.is_empty() {
                untagged_count += 1;
            } else {
                for tag in &note.tags {
                    *counts.entry(tag.clone()).or_insert(0) += 1;
                }
            }
        }
        state.tag_rows.clear();
        state.tag_rows.push(TagRow {
            filter: TagFilter::All,
            label: "All notes".to_owned(),
            count: notes.len(),
            total_count: notes.len(),
        });
        for (tag, count) in counts {
            state.tag_rows.push(TagRow {
                filter: TagFilter::Tag(tag.clone()),
                label: tag,
                count,
                total_count: count,
            });
        }
        state.tag_rows.push(TagRow {
            filter: TagFilter::Untagged,
            label: "untagged".to_owned(),
            count: untagged_count,
            total_count: untagged_count,
        });

        let active_exists = state
            .tag_rows
            .iter()
            .any(|row| row.filter == state.active_tag);
        if !active_exists {
            state.active_tag = TagFilter::All;
        }
        state.root = root;
        state.preview_lines = preview_lines;
        state.cached_preview_lines = preview_lines;
        state.notes = notes;
        if state.query_text.is_empty() {
            state.search_body_cache.clear();
        } else {
            let valid: BTreeSet<_> = state.notes.iter().map(|n| &n.path).collect();
            state
                .search_body_cache
                .retain(|p, _| valid.contains(p) && !dirty_paths.contains(p));
        }
        if let Some(path) = select_path {
            state.selected.clear();
            state.selected.insert(path);
        } else {
            let valid: BTreeSet<_> = state.notes.iter().map(|n| n.path.clone()).collect();
            state.selected.retain(|p| valid.contains(p));
        }
    });

    populate(hwnd);
}

fn apply_filter(state: &mut Manager) {
    state.query = search::parse_query(&state.query_text);
    if !state.query.has_positives() {
        state.search_body_cache.clear();
    }
    state.visible.clear();
    state.scope_total = 0;

    let mut all_matches = 0usize;
    let mut untagged_matches = 0usize;
    let mut tag_matches: BTreeMap<String, usize> = BTreeMap::new();

    for (i, note) in state.notes.iter().enumerate() {
        let matches_tag = match &state.active_tag {
            TagFilter::All => true,
            TagFilter::Untagged => note.tags.is_empty(),
            TagFilter::Tag(tag) => note.tags.contains(tag),
        };
        if matches_tag {
            state.scope_total += 1;
        }
        if search::matches_note(&note.folded, &state.query) {
            all_matches += 1;
            if note.tags.is_empty() {
                untagged_matches += 1;
            } else {
                for tag in &note.tags {
                    *tag_matches.entry(tag.clone()).or_insert(0) += 1;
                }
            }
            if matches_tag {
                state.visible.push(i);
            }
        }
    }

    for row in &mut state.tag_rows {
        row.count = match &row.filter {
            TagFilter::All => all_matches,
            TagFilter::Untagged => untagged_matches,
            TagFilter::Tag(tag) => tag_matches.get(tag).copied().unwrap_or(0),
        };
    }

    sort_visible(state);
    if state.selected.len() == 1
        && let Some(selected_path) = state.selected.iter().next()
    {
        if let Some(vis_idx) = state
            .visible
            .iter()
            .position(|&idx| &state.notes[idx].path == selected_path)
        {
            if state.focus_idx.is_some() {
                state.focus_idx = Some(vis_idx);
            }
            if state.anchor.is_some() {
                state.anchor = Some(vis_idx);
            }
        } else {
            state.focus_idx = None;
            state.anchor = None;
        }
    }
}

fn populate(hwnd: HWND) {
    let search = item(hwnd, FILTER);
    let query_text = if search.is_null() {
        String::new()
    } else {
        text(search)
    };
    with_manager(hwnd, |state| {
        state.query_text = query_text;
        apply_filter(state);
    });
    recompute_layout(hwnd);
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|c| c.to_ascii_lowercase())
            .cmp(b.bytes().map(|c| c.to_ascii_lowercase()));
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

fn sort_visible(state: &mut Manager) {
    let sort = state.sort;
    let notes = &state.notes;
    state.visible.sort_by(|&a, &b| {
        let na = &notes[a];
        let nb = &notes[b];
        let ord = nb.pinned.cmp(&na.pinned).then_with(|| match sort {
            SortOrder::Recent => nb.modified.cmp(&na.modified),
            SortOrder::NameAsc => cmp_ignore_case(&na.title, &nb.title),
            SortOrder::NameDesc => cmp_ignore_case(&nb.title, &na.title),
            SortOrder::OpenFirst => nb
                .open
                .cmp(&na.open)
                .then_with(|| nb.modified.cmp(&na.modified)),
        });
        ord.then_with(|| cmp_ignore_case(&na.title, &nb.title))
            .then_with(|| na.title.cmp(&nb.title))
    });
}

fn union_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn inflate_rect(r: RECT, pad: i32) -> RECT {
    RECT {
        left: r.left - pad,
        top: r.top - pad,
        right: r.right + pad,
        bottom: r.bottom + pad,
    }
}

fn target_rect(state: &Manager, target: HitTarget) -> RECT {
    let l = &state.layout;
    let r = match target {
        HitTarget::NewNoteBtn => l.new_note_btn,
        HitTarget::NewTagBtn => l.new_tag_btn,
        HitTarget::SearchClear => l.search_clear,
        HitTarget::SettingsBtn => l.settings_btn,
        HitTarget::SortBtn => l.sort_btn,
        HitTarget::TagRow(idx) => l
            .tag_rows
            .iter()
            .find(|&&(i, _)| i == idx)
            .map_or(l.sidebar_list_rect, |&(_, rect)| rect),
        HitTarget::CardPin(vis_idx) | HitTarget::Card(vis_idx) => l
            .cards
            .iter()
            .find(|c| c.visible_idx == vis_idx)
            .map_or(l.grid_rect, |c| c.rect),
        HitTarget::GridScrollbar => l.grid_scroll_track,
    };
    inflate_rect(r, 4)
}

fn update_scroll_positions(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let rect = client_rect(hwnd);
    if rect.right <= 0 || rect.bottom <= 0 {
        return;
    }
    let w = rect.right;
    let s = |v| scale(v, dpi);
    with_manager(hwnd, |state| {
        let l = &mut state.layout;
        let sidebar_w = l.sidebar_rect.right;
        let row_h = s(30);
        let row_gap = s(2);
        let side_view_h = (l.sidebar_list_rect.bottom - l.sidebar_list_rect.top).max(0);
        state.sidebar_scroll = state
            .sidebar_scroll
            .clamp(0, (l.sidebar_content_h - side_view_h).max(0));
        l.tag_rows.clear();
        for idx in 0..state.tag_rows.len() {
            let y =
                l.sidebar_list_rect.top + idx as i32 * (row_h + row_gap) - state.sidebar_scroll;
            let row_rect = RECT {
                left: s(8),
                top: y,
                right: sidebar_w - s(9),
                bottom: y + row_h,
            };
            if row_rect.bottom > l.sidebar_list_rect.top && row_rect.top < l.sidebar_list_rect.bottom
            {
                l.tag_rows.push((idx, row_rect));
            }
        }

        let grid_view_h = (l.grid_rect.bottom - l.grid_rect.top).max(0);
        state.grid_scroll = state
            .grid_scroll
            .clamp(0, (l.grid_content_h - grid_view_h).max(0));
        l.cards.clear();
        for (vis_idx, placement) in l.card_placements.iter().enumerate() {
            let x = l.grid_rect.left + l.grid_pad_x + placement.col as i32 * (l.grid_card_w + l.grid_gap);
            let y = l.grid_rect.top + placement.top - state.grid_scroll;
            let card_rect = RECT {
                left: x,
                top: y,
                right: x + l.grid_card_w,
                bottom: y + (placement.bottom - placement.top),
            };
            if card_rect.bottom > l.grid_rect.top && card_rect.top < l.grid_rect.bottom {
                let pin_rect = RECT {
                    left: card_rect.right - s(34),
                    top: card_rect.top + s(8),
                    right: card_rect.right - s(8),
                    bottom: card_rect.top + s(34),
                };
                l.cards.push(CardLayout {
                    visible_idx: vis_idx,
                    rect: card_rect,
                    pin_rect,
                });
            }
        }

        if l.grid_content_h > grid_view_h && grid_view_h > s(24) {
            l.grid_scroll_track = RECT {
                left: w - s(11),
                top: l.grid_rect.top + s(4),
                right: w - s(3),
                bottom: l.grid_rect.bottom - s(4),
            };
            let track_h = l.grid_scroll_track.bottom - l.grid_scroll_track.top;
            let thumb_h = ((track_h as i64 * grid_view_h as i64) / l.grid_content_h as i64)
                .clamp(i64::from(s(24)), i64::from(track_h)) as i32;
            let max_scroll = (l.grid_content_h - grid_view_h).max(1);
            let thumb_y = l.grid_scroll_track.top
                + ((track_h - thumb_h) as i64 * state.grid_scroll as i64 / max_scroll as i64)
                    as i32;
            l.grid_scroll_thumb = RECT {
                left: w - s(9),
                top: thumb_y,
                right: w - s(4),
                bottom: thumb_y + thumb_h,
            };
        } else {
            l.grid_scroll_track = RECT::default();
            l.grid_scroll_thumb = RECT::default();
        }

        if state.tracking_mouse && state.dragging_scroll.is_none() && state.drag_select.is_none() {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 } {
                state.hover = hit_test(state, hwnd, pt.x, pt.y);
            }
        }
    });
}

fn recompute_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let rect = client_rect(hwnd);
    if rect.right <= 0 || rect.bottom <= 0 {
        return;
    }

    let search_edit_rect = with_manager(hwnd, |state| {
        let edit_rect = recompute_layout_for(state, rect.right, rect.bottom, dpi);
        if state.tracking_mouse && state.dragging_scroll.is_none() {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 } {
                state.hover = hit_test(state, hwnd, pt.x, pt.y);
            }
        }
        edit_rect
    });

    if let Some(r) = search_edit_rect {
        move_control(hwnd, FILTER, r.left, r.top, r.right - r.left, r.bottom - r.top);
    }
}

fn recompute_layout_for(state: &mut Manager, w: i32, h: i32, dpi: u32) -> RECT {
    let s = |v| scale(v, dpi);
    state.fonts.ensure(dpi);
    let l = &mut state.layout;
    let toolbar_h = s(48);
    let status_h = s(28);
    let sidebar_w = (w / 4).clamp(s(175), s(232));

        l.toolbar_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: toolbar_h,
        };
        l.new_note_btn = RECT {
            left: s(14),
            top: s(8),
            right: s(122),
            bottom: s(40),
        };
        l.new_tag_btn = RECT {
            left: s(132),
            top: s(8),
            right: s(232),
            bottom: s(40),
        };
        l.settings_btn = RECT {
            left: w - s(46),
            top: s(8),
            right: w - s(14),
            bottom: s(40),
        };
        let search_w = (w / 3).clamp(s(170), s(280));
        let search_right = l.settings_btn.left - s(10);
        let search_left = (search_right - search_w).max(l.new_tag_btn.right + s(14));
        l.search_box = RECT {
            left: search_left,
            top: s(8),
            right: search_right,
            bottom: s(40),
        };
        l.search_clear = RECT {
            left: (search_right - s(28)).max(search_left + s(28)),
            top: s(8),
            right: search_right,
            bottom: s(40),
        };
        let (edit_top, edit_h) = centered_edit_bounds(l.search_box, state.fonts.ui, dpi);
        l.search_edit = RECT {
            left: search_left + s(30),
            top: edit_top,
            right: (l.search_clear.left - s(2)).max(search_left + s(32)),
            bottom: edit_top + edit_h,
        };

        let body_top = toolbar_h + 1;
        let body_bottom = (h - status_h - 1).max(body_top);
        l.sidebar_rect = RECT {
            left: 0,
            top: body_top,
            right: sidebar_w,
            bottom: h,
        };
        l.sidebar_list_rect = RECT {
            left: 0,
            top: body_top + s(36),
            right: sidebar_w - 1,
            bottom: h - s(6),
        };

        let row_h = s(30);
        let row_gap = s(2);
        let total_tag_h = state.tag_rows.len() as i32 * (row_h + row_gap);
        let side_view_h = (l.sidebar_list_rect.bottom - l.sidebar_list_rect.top).max(0);
        l.sidebar_content_h = total_tag_h;
        state.sidebar_scroll = state
            .sidebar_scroll
            .clamp(0, (total_tag_h - side_view_h).max(0));

        l.tag_rows.clear();
        for idx in 0..state.tag_rows.len() {
            let y = l.sidebar_list_rect.top + idx as i32 * (row_h + row_gap) - state.sidebar_scroll;
            let row_rect = RECT {
                left: s(8),
                top: y,
                right: sidebar_w - s(9),
                bottom: y + row_h,
            };
            if row_rect.bottom > l.sidebar_list_rect.top && row_rect.top < l.sidebar_list_rect.bottom
            {
                l.tag_rows.push((idx, row_rect));
            }
        }
        l.sidebar_content_h = total_tag_h;

        l.main_rect = RECT {
            left: sidebar_w + 1,
            top: body_top,
            right: w,
            bottom: body_bottom,
        };
        let header_h = s(38);
        l.sort_btn = RECT {
            left: (w - s(144)).max(l.main_rect.left + s(90)),
            top: body_top + s(6),
            right: w - s(14),
            bottom: body_top + s(32),
        };
        l.grid_rect = RECT {
            left: l.main_rect.left,
            top: body_top + header_h,
            right: w,
            bottom: body_bottom,
        };

        let pad_x = s(16);
        let pad_top = s(4);
        let pad_bottom = s(16);
        let gap = s(12);
        let scroll_gutter = s(12);
        let avail_w = (l.grid_rect.right - l.grid_rect.left - pad_x * 2 - scroll_gutter).max(s(180));
        let cols = (((avail_w + gap) / (s(220) + gap)).clamp(1, 5)) as usize;
        let card_w = (avail_w - (cols as i32 - 1) * gap) / cols as i32;
        let preview_avail_w = (card_w - s(14) * 2).max(1);

        let heights = compute_card_heights(
            &state.notes,
            &state.visible,
            &state.query,
            state.fonts.card_body,
            state.fonts.card_body_bold,
            preview_avail_w,
            state.preview_lines,
            dpi,
            &mut l.preview_lines,
            &mut l.preview_ranges,
            &mut state.wide_buf,
        );
        let (placements, total_grid_h) = place_masonry_cards(&heights, cols, pad_top, gap, pad_bottom);

        let grid_view_h = (l.grid_rect.bottom - l.grid_rect.top).max(0);
        state.grid_scroll = state
            .grid_scroll
            .clamp(0, (total_grid_h - grid_view_h).max(0));

        l.grid_cols = cols;
        l.grid_pad_x = pad_x;
        l.grid_card_w = card_w;
        l.grid_gap = gap;
        l.grid_content_h = total_grid_h;
        l.card_placements = placements;
        l.cards.clear();
        for (vis_idx, placement) in l.card_placements.iter().enumerate() {
            let x = l.grid_rect.left + pad_x + placement.col as i32 * (card_w + gap);
            let y = l.grid_rect.top + placement.top - state.grid_scroll;
            let card_rect = RECT {
                left: x,
                top: y,
                right: x + card_w,
                bottom: y + (placement.bottom - placement.top),
            };
            if card_rect.bottom > l.grid_rect.top && card_rect.top < l.grid_rect.bottom {
                let pin_rect = RECT {
                    left: card_rect.right - s(34),
                    top: card_rect.top + s(8),
                    right: card_rect.right - s(8),
                    bottom: card_rect.top + s(34),
                };
                l.cards.push(CardLayout {
                    visible_idx: vis_idx,
                    rect: card_rect,
                    pin_rect,
                });
            }
        }

        if total_grid_h > grid_view_h && grid_view_h > s(24) {
            l.grid_scroll_track = RECT {
                left: w - s(11),
                top: l.grid_rect.top + s(4),
                right: w - s(3),
                bottom: l.grid_rect.bottom - s(4),
            };
            let track_h = l.grid_scroll_track.bottom - l.grid_scroll_track.top;
            let thumb_h = ((track_h as i64 * grid_view_h as i64) / total_grid_h as i64)
                .clamp(i64::from(s(24)), i64::from(track_h)) as i32;
            let max_scroll = (total_grid_h - grid_view_h).max(1);
            let thumb_y = l.grid_scroll_track.top
                + ((track_h - thumb_h) as i64 * state.grid_scroll as i64 / max_scroll as i64)
                    as i32;
            l.grid_scroll_thumb = RECT {
                left: w - s(9),
                top: thumb_y,
                right: w - s(4),
                bottom: thumb_y + thumb_h,
            };
        } else {
            l.grid_scroll_track = RECT::default();
            l.grid_scroll_thumb = RECT::default();
        }

        l.status_rect = RECT {
            left: l.main_rect.left,
            top: body_bottom + 1,
            right: w,
            bottom: h,
        };
        l.resize_grip = RECT {
            left: w - s(18),
            top: h - s(18),
            right: w,
            bottom: h,
        };

    l.search_edit
}

fn hit_test(state: &Manager, _hwnd: HWND, x: i32, y: i32) -> Option<HitTarget> {
    let pt = POINT { x, y };
    let l = &state.layout;
    let in_rect = |r: RECT| unsafe { PtInRect(&r, pt) != 0 };

    if in_rect(l.new_note_btn) {
        return Some(HitTarget::NewNoteBtn);
    }
    if in_rect(l.new_tag_btn) {
        return Some(HitTarget::NewTagBtn);
    }
    if in_rect(l.search_clear) {
        return Some(HitTarget::SearchClear);
    }
    if in_rect(l.settings_btn) {
        return Some(HitTarget::SettingsBtn);
    }
    if in_rect(l.sort_btn) {
        return Some(HitTarget::SortBtn);
    }
    if in_rect(l.sidebar_list_rect) {
        for &(idx, rect) in &l.tag_rows {
            if in_rect(rect) {
                return Some(HitTarget::TagRow(idx));
            }
        }
    }
    if in_rect(l.grid_scroll_track) {
        return Some(HitTarget::GridScrollbar);
    }
    if in_rect(l.grid_rect) {
        for card in &l.cards {
            if in_rect(card.pin_rect) {
                return Some(HitTarget::CardPin(card.visible_idx));
            }
            if in_rect(card.rect) {
                return Some(HitTarget::Card(card.visible_idx));
            }
        }
    }
    None
}

fn card_content_rect(l: &Layout, placement: CardPlacement) -> RECT {
    let x = l.grid_pad_x + placement.col as i32 * (l.grid_card_w + l.grid_gap);
    RECT {
        left: x,
        top: placement.top,
        right: x + l.grid_card_w,
        bottom: placement.bottom,
    }
}

fn marquee_content_rect(drag: &MarqueeDrag) -> RECT {
    RECT {
        left: drag.start_x.min(drag.cur_x),
        top: drag.start_y.min(drag.cur_y),
        right: drag.start_x.max(drag.cur_x),
        bottom: drag.start_y.max(drag.cur_y),
    }
}

fn marquee_client_rect(l: &Layout, grid_scroll: i32, drag: &MarqueeDrag) -> RECT {
    let r = marquee_content_rect(drag);
    RECT {
        left: l.grid_rect.left + r.left,
        top: l.grid_rect.top + r.top - grid_scroll,
        right: l.grid_rect.left + r.right,
        bottom: l.grid_rect.top + r.bottom - grid_scroll,
    }
}

fn rects_intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

fn apply_drag_selection(state: &mut Manager) {
    let Some(drag) = state.drag_select.as_ref() else {
        return;
    };
    let marquee = marquee_content_rect(drag);
    let mut next = match drag.mode {
        DragSelectMode::Replace => BTreeSet::new(),
        DragSelectMode::Add | DragSelectMode::Toggle => drag.base_selected.clone(),
    };
    let mut first_hit = None;
    let mut last_hit = None;
    for (vis_idx, &placement) in state.layout.card_placements.iter().enumerate() {
        if !rects_intersect(card_content_rect(&state.layout, placement), marquee) {
            continue;
        }
        let Some(&note_idx) = state.visible.get(vis_idx) else {
            continue;
        };
        let path = state.notes[note_idx].path.clone();
        match drag.mode {
            DragSelectMode::Replace | DragSelectMode::Add => {
                next.insert(path);
            }
            DragSelectMode::Toggle => {
                if !next.remove(&path) {
                    next.insert(path);
                }
            }
        }
        if first_hit.is_none() {
            first_hit = Some(vis_idx);
        }
        last_hit = Some(vis_idx);
    }
    state.selected = next;
    if drag.mode == DragSelectMode::Replace {
        state.anchor = first_hit;
        state.focus_idx = last_hit;
    } else if last_hit.is_some() {
        state.focus_idx = last_hit;
        if state.anchor.is_none() {
            state.anchor = first_hit;
        }
    }
}

fn update_drag_scroll_timer(hwnd: HWND, drag: &mut MarqueeDrag, grid_rect: RECT, y: i32) {
    let outside = drag.active && (y < grid_rect.top || y > grid_rect.bottom);
    if outside && !drag.scroll_timer {
        unsafe {
            SetTimer(hwnd, DRAG_SCROLL_TIMER, 25, None);
        }
        drag.scroll_timer = true;
    } else if !outside && drag.scroll_timer {
        unsafe {
            KillTimer(hwnd, DRAG_SCROLL_TIMER);
        }
        drag.scroll_timer = false;
    }
}

fn on_drag_scroll_timer(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |v| scale(v, dpi);
    let changed = with_manager(hwnd, |state| {
        let grid_rect = state.layout.grid_rect;
        let grid_w = (grid_rect.right - grid_rect.left).max(0);
        let grid_h = (grid_rect.bottom - grid_rect.top).max(0);
        let max_scroll = (state.layout.grid_content_h - grid_h).max(0);
        let (last_x, last_y) = match state.drag_select.as_ref().filter(|d| d.active) {
            Some(drag) => (drag.last_client_x, drag.last_client_y),
            None => {
                if let Some(drag) = &mut state.drag_select {
                    drag.scroll_timer = false;
                }
                unsafe {
                    KillTimer(hwnd, DRAG_SCROLL_TIMER);
                }
                return false;
            }
        };
        let delta = if last_y < grid_rect.top {
            let over = (grid_rect.top - last_y).max(1);
            -((over / 2).clamp(s(6), s(36)))
        } else if last_y > grid_rect.bottom {
            let over = (last_y - grid_rect.bottom).max(1);
            (over / 2).clamp(s(6), s(36))
        } else {
            if let Some(drag) = &mut state.drag_select {
                drag.scroll_timer = false;
            }
            unsafe {
                KillTimer(hwnd, DRAG_SCROLL_TIMER);
            }
            return false;
        };
        let next_scroll = (state.grid_scroll + delta).clamp(0, max_scroll);
        if next_scroll == state.grid_scroll {
            return false;
        }
        state.grid_scroll = next_scroll;
        if let Some(drag) = &mut state.drag_select {
            drag.cur_x = (last_x - grid_rect.left).clamp(0, grid_w);
            drag.cur_y = (last_y - grid_rect.top + state.grid_scroll)
                .clamp(0, state.layout.grid_content_h.max(grid_h));
        }
        apply_drag_selection(state);
        true
    })
    .unwrap_or(false);
    if changed {
        update_scroll_positions(hwnd);
        let dirty = with_manager(hwnd, |state| {
            let l = &state.layout;
            union_rect(l.grid_rect, l.status_rect)
        });
        if let Some(rect) = dirty {
            unsafe {
                InvalidateRect(hwnd, &rect, 0);
            }
        } else {
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
    }
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let threshold = scale(4, dpi).max(4);
    enum MoveAction {
        None,
        ScrollGrid,
        Marquee { dirty: RECT },
        Hover(RECT),
    }
    let action = with_manager(hwnd, |state| {
        if !state.tracking_mouse {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                TrackMouseEvent(&mut tme);
            }
            state.tracking_mouse = true;
        }
        if let Some((start_y, start_scroll)) = state.dragging_scroll {
            let track = state.layout.grid_scroll_track;
            let thumb = state.layout.grid_scroll_thumb;
            let track_h = (track.bottom - track.top - (thumb.bottom - thumb.top)).max(1);
            let grid_view_h = (state.layout.grid_rect.bottom - state.layout.grid_rect.top).max(0);
            let max_scroll = (state.layout.grid_content_h - grid_view_h).max(0);
            let dy = y - start_y;
            let next = (start_scroll + (dy as i64 * max_scroll as i64 / track_h as i64) as i32)
                .clamp(0, max_scroll);
            if next != state.grid_scroll {
                state.grid_scroll = next;
                return MoveAction::ScrollGrid;
            }
            return MoveAction::None;
        }
        if state.drag_select.is_some() {
            let grid_rect = state.layout.grid_rect;
            let grid_w = (grid_rect.right - grid_rect.left).max(0);
            let grid_h = (grid_rect.bottom - grid_rect.top).max(0);
            let max_y = state.layout.grid_content_h.max(grid_h);
            let mut became_active = false;
            if let Some(drag) = &mut state.drag_select {
                drag.last_client_x = x;
                drag.last_client_y = y;
                if !drag.active {
                    let dist = (x - drag.start_client_x)
                        .abs()
                        .max((y - drag.start_client_y).abs());
                    if dist >= threshold {
                        drag.active = true;
                        became_active = true;
                    }
                }
                if drag.active {
                    drag.cur_x = (x - grid_rect.left).clamp(0, grid_w);
                    drag.cur_y = (y - grid_rect.top + state.grid_scroll).clamp(0, max_y);
                    update_drag_scroll_timer(hwnd, drag, grid_rect, y);
                } else {
                    return MoveAction::None;
                }
            }
            let mut dirty = state.drag_select.as_ref().map_or(grid_rect, |d| {
                inflate_rect(marquee_client_rect(&state.layout, state.grid_scroll, d), 2)
            });
            if let Some(prev_m) = state.last_marquee_rect {
                dirty = union_rect(dirty, inflate_rect(prev_m, 2));
            }
            if became_active {
                if let Some(p) = state.pressed.take() {
                    dirty = union_rect(dirty, target_rect(state, p));
                }
                if let Some(h) = state.hover.take() {
                    dirty = union_rect(dirty, target_rect(state, h));
                }
            }
            let prev_sel = state.selected.clone();
            apply_drag_selection(state);
            if state.selected != prev_sel {
                dirty = union_rect(dirty, state.layout.status_rect);
                for card in &state.layout.cards {
                    let path = &state.notes[state.visible[card.visible_idx]].path;
                    if prev_sel.contains(path) != state.selected.contains(path) {
                        dirty = union_rect(dirty, inflate_rect(card.rect, 4));
                    }
                }
            }
            return MoveAction::Marquee { dirty };
        }
        let next_hover = hit_test(state, hwnd, x, y);
        if next_hover != state.hover {
            let prev_hover = std::mem::replace(&mut state.hover, next_hover);
            let mut dirty = None;
            if let Some(prev) = prev_hover {
                dirty = Some(target_rect(state, prev));
            }
            if let Some(next) = next_hover {
                let nr = target_rect(state, next);
                dirty = Some(match dirty {
                    Some(d) => union_rect(d, nr),
                    None => nr,
                });
            }
            if let Some(r) = dirty {
                return MoveAction::Hover(r);
            }
        }
        MoveAction::None
    })
    .unwrap_or(MoveAction::None);

    match action {
        MoveAction::None => (),
        MoveAction::ScrollGrid => {
            update_scroll_positions(hwnd);
            if let Some(dirty) = with_manager(hwnd, |s| {
                union_rect(s.layout.grid_rect, s.layout.grid_scroll_track)
            }) {
                unsafe {
                    InvalidateRect(hwnd, &dirty, 0);
                }
            }
        }
        MoveAction::Marquee { dirty } | MoveAction::Hover(dirty) => unsafe {
            InvalidateRect(hwnd, &dirty, 0);
        },
    }
}

fn on_left_down(hwnd: HWND, x: i32, y: i32) {
    enum DownFocus {
        Manager,
        Search,
        Keep,
    }

    let (drag_started, down_focus) = with_manager(hwnd, |state| {
        let hit = hit_test(state, hwnd, x, y);
        state.pressed = hit;
        let down_focus = if hit == Some(HitTarget::SearchClear) {
            DownFocus::Keep
        } else if hit.is_none()
            && unsafe { PtInRect(&state.layout.search_box, POINT { x, y }) != 0 }
        {
            DownFocus::Search
        } else {
            DownFocus::Manager
        };
        if hit == Some(HitTarget::GridScrollbar) {
            let thumb = state.layout.grid_scroll_thumb;
            if y >= thumb.top && y <= thumb.bottom {
                state.dragging_scroll = Some((y, state.grid_scroll));
            } else {
                let track = state.layout.grid_scroll_track;
                let thumb_h = thumb.bottom - thumb.top;
                let usable = (track.bottom - track.top - thumb_h).max(1);
                let grid_view_h =
                    (state.layout.grid_rect.bottom - state.layout.grid_rect.top).max(0);
                let max_scroll = (state.layout.grid_content_h - grid_view_h).max(0);
                let pos = (y - track.top - thumb_h / 2).clamp(0, usable);
                state.grid_scroll =
                    ((pos as i64 * max_scroll as i64) / usable as i64) as i32;
                state.dragging_scroll = Some((y, state.grid_scroll));
            }
            unsafe {
                SetCapture(hwnd);
            }
            return (true, down_focus);
        }
        let in_grid = unsafe { PtInRect(&state.layout.grid_rect, POINT { x, y }) != 0 };
        let origin_card = match hit {
            Some(HitTarget::Card(vis_idx)) => Some(vis_idx),
            _ => None,
        };
        if in_grid && (hit.is_none() || origin_card.is_some()) {
            let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;
            let mode = if ctrl {
                DragSelectMode::Toggle
            } else if shift {
                DragSelectMode::Add
            } else {
                DragSelectMode::Replace
            };
            let base_selected = state.selected.clone();
            let base_anchor = state.anchor;
            let base_focus = state.focus_idx;
            if origin_card.is_none() && mode == DragSelectMode::Replace && !state.selected.is_empty()
            {
                state.selected.clear();
                state.anchor = None;
                state.focus_idx = None;
            }
            let grid_rect = state.layout.grid_rect;
            let gx = x - grid_rect.left;
            let gy = y - grid_rect.top + state.grid_scroll;
            state.drag_select = Some(MarqueeDrag {
                start_client_x: x,
                start_client_y: y,
                last_client_x: x,
                last_client_y: y,
                start_x: gx,
                start_y: gy,
                cur_x: gx,
                cur_y: gy,
                base_selected,
                base_anchor,
                base_focus,
                mode,
                origin_card,
                active: false,
                scroll_timer: false,
            });
            unsafe {
                SetCapture(hwnd);
            }
            return (true, down_focus);
        }
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
        (false, down_focus)
    })
    .unwrap_or((false, DownFocus::Manager));

    if drag_started {
        update_scroll_positions(hwnd);
        if let Some(dirty) = with_manager(hwnd, |s| {
            union_rect(s.layout.grid_rect, s.layout.status_rect)
        }) {
            unsafe {
                InvalidateRect(hwnd, &dirty, 0);
            }
        }
    }
    match down_focus {
        DownFocus::Manager => unsafe {
            SetFocus(hwnd);
        },
        DownFocus::Search => {
            let search = item(hwnd, FILTER);
            if !search.is_null() {
                unsafe {
                    SetFocus(search);
                }
            }
        }
        DownFocus::Keep => {}
    }
}

fn on_left_up(hwnd: HWND, x: i32, y: i32) {
    enum Pending {
        None,
        NewNote,
        NewTag,
        ClearSearch,
        Settings,
        SortMenu(POINT),
        SelectTag(TagFilter),
        TogglePin(PathBuf),
    }

    let action = with_manager(hwnd, |state| {
        if state.dragging_scroll.take().is_some() {
            unsafe {
                ReleaseCapture();
            }
            state.pressed = None;
            return Pending::None;
        }
        if let Some(drag) = state.drag_select.take() {
            if drag.scroll_timer {
                unsafe {
                    KillTimer(hwnd, DRAG_SCROLL_TIMER);
                }
            }
            unsafe {
                ReleaseCapture();
            }
            let pressed = state.pressed.take();
            if drag.active {
                return Pending::None;
            }
            let hit = hit_test(state, hwnd, x, y);
            if pressed == hit
                && let Some(vis_idx) = drag.origin_card
                && hit == Some(HitTarget::Card(vis_idx))
            {
                select_card(state, vis_idx);
            }
            return Pending::None;
        }
        let pressed = state.pressed.take();
        let hit = hit_test(state, hwnd, x, y);
        if pressed != hit {
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return Pending::None;
        }
        match hit {
            Some(HitTarget::NewNoteBtn) => Pending::NewNote,
            Some(HitTarget::NewTagBtn) => Pending::NewTag,
            Some(HitTarget::SearchClear) => Pending::ClearSearch,
            Some(HitTarget::SettingsBtn) => Pending::Settings,
            Some(HitTarget::SortBtn) => {
                let mut pt = POINT {
                    x: state.layout.sort_btn.left,
                    y: state.layout.sort_btn.bottom + 2,
                };
                unsafe {
                    ClientToScreen(hwnd, &mut pt);
                }
                Pending::SortMenu(pt)
            }
            Some(HitTarget::TagRow(idx)) => {
                if let Some(row) = state.tag_rows.get(idx) {
                    Pending::SelectTag(row.filter.clone())
                } else {
                    Pending::None
                }
            }
            Some(HitTarget::CardPin(vis_idx)) => {
                if let Some(&note_idx) = state.visible.get(vis_idx) {
                    Pending::TogglePin(state.notes[note_idx].path.clone())
                } else {
                    Pending::None
                }
            }
            Some(HitTarget::Card(vis_idx)) => {
                select_card(state, vis_idx);
                Pending::None
            }
            _ => Pending::None,
        }
    })
    .unwrap_or(Pending::None);

    match action {
        Pending::None => {
            if let Some(dirty) = with_manager(hwnd, |s| {
                let mut d = s
                    .last_marquee_rect
                    .take()
                    .map(|r| inflate_rect(r, 2));
                if s.hover.is_some() {
                    let hr = target_rect(s, s.hover.unwrap());
                    d = Some(d.map_or(hr, |cur| union_rect(cur, hr)));
                }
                d.unwrap_or_else(|| union_rect(s.layout.grid_rect, s.layout.status_rect))
            }) {
                unsafe {
                    InvalidateRect(hwnd, &dirty, 0);
                }
            }
        }
        Pending::NewNote => create_new_note(hwnd),
        Pending::NewTag => create_new_tag(hwnd),
        Pending::ClearSearch => {
            let search = item(hwnd, FILTER);
            set_text(search, "");
            unsafe {
                SetFocus(search);
            }
        }
        Pending::Settings => settings(hwnd),
        Pending::SortMenu(pt) => show_sort_menu(hwnd, pt),
        Pending::SelectTag(filter) => {
            with_manager(hwnd, |state| {
                state.active_tag = filter;
                state.grid_scroll = 0;
            });
            populate(hwnd);
        }
        Pending::TogglePin(path) => toggle_pinned(hwnd, &[path]),
    }
}

fn select_card(state: &mut Manager, vis_idx: usize) {
    let Some(&note_idx) = state.visible.get(vis_idx) else {
        return;
    };
    let path = state.notes[note_idx].path.clone();
    let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
    let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;

    if shift {
        let anchor = state.anchor.unwrap_or(vis_idx);
        let (lo, hi) = (anchor.min(vis_idx), anchor.max(vis_idx));
        if !ctrl {
            state.selected.clear();
        }
        for i in lo..=hi {
            if let Some(&idx) = state.visible.get(i) {
                state.selected.insert(state.notes[idx].path.clone());
            }
        }
        state.focus_idx = Some(vis_idx);
    } else if ctrl {
        if !state.selected.remove(&path) {
            state.selected.insert(path);
        }
        state.anchor = Some(vis_idx);
        state.focus_idx = Some(vis_idx);
    } else {
        state.selected.clear();
        state.selected.insert(path);
        state.anchor = Some(vis_idx);
        state.focus_idx = Some(vis_idx);
    }
}

fn on_left_double_click(hwnd: HWND, x: i32, y: i32) {
    enum DoubleClick {
        ForwardDown,
        Open(PathBuf),
        Ignore,
    }

    let action = with_manager(hwnd, |state| match hit_test(state, hwnd, x, y) {
        Some(HitTarget::Card(vis_idx)) => state
            .visible
            .get(vis_idx)
            .map_or(DoubleClick::Ignore, |&idx| {
                DoubleClick::Open(state.notes[idx].path.clone())
            }),
        Some(HitTarget::CardPin(_)) => DoubleClick::ForwardDown,
        _ => DoubleClick::Ignore,
    })
    .unwrap_or(DoubleClick::Ignore);

    match action {
        DoubleClick::ForwardDown => on_left_down(hwnd, x, y),
        DoubleClick::Open(path) => {
            let result = with_app(|app| app.show_note(&path, true))
                .unwrap_or_else(|| Err(last_error()));
            if let Err(err) = result {
                error(hwnd, err);
            } else {
                refresh(hwnd, None);
            }
        }
        DoubleClick::Ignore => (),
    }
}

fn on_right_click(hwnd: HWND, x: i32, y: i32) {
    enum Context {
        Card(Vec<PathBuf>, bool, bool),
        Tag(String, usize),
        None,
    }

    let ctx = with_manager(hwnd, |state| {
        match hit_test(state, hwnd, x, y) {
            Some(HitTarget::Card(vis_idx)) | Some(HitTarget::CardPin(vis_idx)) => {
                if let Some(&note_idx) = state.visible.get(vis_idx) {
                    let path = state.notes[note_idx].path.clone();
                    if !state.selected.contains(&path) {
                        state.selected.clear();
                        state.selected.insert(path);
                        state.anchor = Some(vis_idx);
                        state.focus_idx = Some(vis_idx);
                    }
                    let paths: Vec<_> = state.selected.iter().cloned().collect();
                    let any_closed = paths.iter().any(|p| {
                        state
                            .notes
                            .iter()
                            .find(|n| &n.path == p)
                            .is_some_and(|n| !n.open)
                    });
                    let any_unpinned = paths.iter().any(|p| {
                        state
                            .notes
                            .iter()
                            .find(|n| &n.path == p)
                            .is_some_and(|n| !n.pinned)
                    });
                    return Context::Card(paths, any_closed, any_unpinned);
                }
                Context::None
            }
            Some(HitTarget::TagRow(idx)) => {
                if let Some(row) = state.tag_rows.get(idx) {
                    if let TagFilter::Tag(tag) = &row.filter {
                        return Context::Tag(tag.clone(), row.total_count);
                    }
                }
                Context::None
            }
            _ => Context::None,
        }
    })
    .unwrap_or(Context::None);

    let mut pt = POINT { x, y };
    unsafe {
        ClientToScreen(hwnd, &mut pt);
    }

    match ctx {
        Context::Card(paths, any_closed, any_unpinned) => {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            show_card_context_menu(hwnd, pt, &paths, any_closed, any_unpinned);
        }
        Context::Tag(tag, count) => {
            show_tag_context_menu(hwnd, pt, &tag, count);
        }
        Context::None => (),
    }
}

fn on_wheel(hwnd: HWND, x: i32, y: i32, delta: i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let step = scale(42, dpi) * (-delta) / 120;
    let (scroll_changed, dirty_rect) = with_manager(hwnd, |state| {
        let pt = POINT { x, y };
        if unsafe { PtInRect(&state.layout.sidebar_rect, pt) != 0 } {
            let view_h =
                (state.layout.sidebar_list_rect.bottom - state.layout.sidebar_list_rect.top).max(0);
            let max_scroll = (state.layout.sidebar_content_h - view_h).max(0);
            let next = (state.sidebar_scroll + step).clamp(0, max_scroll);
            if next != state.sidebar_scroll {
                state.sidebar_scroll = next;
                return (true, state.layout.sidebar_list_rect);
            }
        } else {
            let view_h = (state.layout.grid_rect.bottom - state.layout.grid_rect.top).max(0);
            let max_scroll = (state.layout.grid_content_h - view_h).max(0);
            let next = (state.grid_scroll + step).clamp(0, max_scroll);
            if next != state.grid_scroll {
                state.grid_scroll = next;
                let dirty = union_rect(state.layout.grid_rect, state.layout.grid_scroll_track);
                return (true, dirty);
            }
        }
        (false, RECT::default())
    })
    .unwrap_or((false, RECT::default()));

    if scroll_changed {
        update_scroll_positions(hwnd);
        unsafe {
            InvalidateRect(hwnd, &dirty_rect, 0);
        }
    }
}

fn on_key_down(hwnd: HWND, vk: u16) -> bool {
    let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
    if ctrl && vk == b'F' as u16 {
        let search = item(hwnd, FILTER);
        unsafe {
            SetFocus(search);
            SendMessageW(search, EM_SETSEL, 0, -1);
        }
        return true;
    }
    if ctrl && vk == b'N' as u16 {
        create_new_note(hwnd);
        return true;
    }
    if ctrl && vk == b'T' as u16 {
        create_new_tag(hwnd);
        return true;
    }
    if ctrl && vk == b'A' as u16 {
        with_manager(hwnd, |state| {
            state.selected.clear();
            for &idx in &state.visible {
                state.selected.insert(state.notes[idx].path.clone());
            }
            if !state.visible.is_empty() {
                state.anchor = Some(0);
                state.focus_idx = Some(0);
            }
        });
        recompute_layout(hwnd);
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
        return true;
    }
    if vk == VK_ESCAPE {
        let cancelled_drag = with_manager(hwnd, |state| {
            let Some(drag) = state.drag_select.take() else {
                return false;
            };
            if drag.scroll_timer {
                unsafe {
                    KillTimer(hwnd, DRAG_SCROLL_TIMER);
                }
            }
            if drag.active {
                state.selected = drag.base_selected;
                state.anchor = drag.base_anchor;
                state.focus_idx = drag.base_focus;
            }
            state.pressed = None;
            unsafe {
                ReleaseCapture();
            }
            true
        })
        .unwrap_or(false);
        if cancelled_drag {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return true;
        }
        let cleared = with_manager(hwnd, |state| {
            if state.selected.is_empty() {
                false
            } else {
                state.selected.clear();
                state.anchor = None;
                state.focus_idx = None;
                true
            }
        })
        .unwrap_or(false);
        if cleared {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return true;
        }
        let search = item(hwnd, FILTER);
        if !text(search).is_empty() {
            set_text(search, "");
            return true;
        }
        return false;
    }
    if vk == VK_RETURN {
        let paths = selected_paths(hwnd);
        if !paths.is_empty() {
            for path in &paths {
                let _ = with_app(|app| app.show_note(path, true));
            }
            refresh(hwnd, None);
            return true;
        }
    }
    if vk == VK_DELETE {
        let paths = selected_paths(hwnd);
        if !paths.is_empty() {
            delete_notes(hwnd, &paths);
            return true;
        }
    }
    if vk == VK_F2 {
        let paths = selected_paths(hwnd);
        if paths.len() == 1 {
            rename_note(hwnd, &paths[0]);
            return true;
        }
    }
    if matches!(vk, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END) {
        let moved = with_manager(hwnd, |state| {
            let count = state.visible.len();
            if count == 0 {
                return false;
            }
            let cur = state.focus_idx.unwrap_or(0).min(count - 1);
            let next = if state.layout.card_placements.len() == count {
                navigate_masonry(&state.layout.card_placements, state.layout.grid_cols, cur, vk)
            } else {
                cur
            };
            state.focus_idx = Some(next);
            state.anchor = Some(next);
            state.selected.clear();
            state
                .selected
                .insert(state.notes[state.visible[next]].path.clone());
            true
        })
        .unwrap_or(false);
        if moved {
            ensure_focus_visible(hwnd);
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return true;
        }
    }
    false
}

fn ensure_focus_visible(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let pad_bottom = scale(16, dpi);
    with_manager(hwnd, |state| {
        let Some(vis_idx) = state.focus_idx else {
            return;
        };
        let Some(card) = state.layout.card_placements.get(vis_idx) else {
            return;
        };
        let top = card.top;
        let bottom = card.bottom + pad_bottom;
        let view_h = (state.layout.grid_rect.bottom - state.layout.grid_rect.top).max(0);
        if top < state.grid_scroll {
            state.grid_scroll = top.max(0);
        } else if bottom > state.grid_scroll + view_h {
            state.grid_scroll = (bottom - view_h).max(0);
        }
    });
}

fn selected_paths(hwnd: HWND) -> Vec<PathBuf> {
    with_manager(hwnd, |s| s.selected.iter().cloned().collect()).unwrap_or_default()
}

fn create_new_note(hwnd: HWND) {
    let inherited = with_manager(hwnd, |state| match &state.active_tag {
        TagFilter::Tag(tag) => Some(tag.clone()),
        _ => None,
    })
    .flatten();
    let result = with_app(|app| app.new_note(None, inherited.as_slice()))
        .unwrap_or_else(|| Err(last_error()));
    match result {
        Ok(path) => refresh(hwnd, Some(path)),
        Err(err) => error(hwnd, err),
    }
}

fn create_new_tag(hwnd: HWND) {
    let Some((value, _)) = form(hwnd, "New tag", "Tag name", "", None) else {
        return;
    };
    let parsed = match tags::parse(&value) {
        Ok(tags) if !tags.is_empty() => tags,
        Ok(_) => return,
        Err(err) => {
            error(hwnd, err);
            return;
        }
    };
    let first = parsed[0].clone();
    let result = with_app(|app| {
        let mut saved = app.store.saved_tags.clone();
        for tag in parsed {
            if !saved.contains(&tag) {
                saved.push(tag);
            }
        }
        app.store.save_tags(saved)
    })
    .unwrap_or_else(|| Err(last_error()));
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        with_manager(hwnd, |state| {
            state.active_tag = TagFilter::Tag(first);
            state.grid_scroll = 0;
        });
        refresh(hwnd, None);
    }
}

fn toggle_pinned(hwnd: HWND, paths: &[PathBuf]) {
    let result = with_app(|app| {
        let any_unpinned = paths.iter().any(|p| !app.is_pinned(p));
        for path in paths {
            app.set_note_pinned(path, any_unpinned)?;
        }
        Ok::<_, io::Error>(())
    })
    .unwrap_or_else(|| Err(last_error()));
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, None);
    }
}

fn toggle_open(hwnd: HWND, paths: &[PathBuf]) {
    let result = with_app(|app| {
        let any_closed = paths.iter().any(|p| !app.is_open(p));
        for path in paths {
            if any_closed {
                if !app.is_open(path) {
                    app.show_note(path, paths.len() == 1)?;
                }
            } else if app.is_open(path) {
                app.hide_note(path, false)?;
            }
        }
        Ok::<_, io::Error>(())
    })
    .unwrap_or_else(|| Err(last_error()));
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, None);
    }
}

fn edit_note_tags(hwnd: HWND, paths: &[PathBuf]) {
    let initial = if paths.len() == 1 {
        with_manager(hwnd, |state| {
            state
                .notes
                .iter()
                .find(|note| note.path == paths[0])
                .map(|note| tags::label(&note.tags))
        })
        .flatten()
        .unwrap_or_default()
    } else {
        String::new()
    };
    let Some((value, _)) = form(
        hwnd,
        "Edit tags",
        "Tags separated by spaces or commas",
        &initial,
        None,
    ) else {
        return;
    };
    let result = tags::parse(&value).and_then(|tags| {
        with_app(|app| {
            for path in paths {
                app.edit_tags(path, &tags)?;
            }
            Ok(())
        })
        .unwrap_or_else(|| Err(last_error()))
    });
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, None);
    }
}

fn rename_note(hwnd: HWND, path: &Path) {
    let old_name = path.file_stem().unwrap_or_default().to_string_lossy();
    let Some((name, _)) = form(hwnd, "Rename", "Name", &old_name, None) else {
        return;
    };
    let name = name.strip_suffix(".md").unwrap_or(&name);
    let mut new_selected = None;
    let result = storage::name(name).and_then(|clean| {
        let new = PathBuf::from(format!("{clean}.md"));
        if new != path {
            with_app(|app| app.rename(path, &new)).unwrap_or_else(|| Err(last_error()))?;
            new_selected = Some(new);
        }
        Ok(())
    });
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, new_selected);
    }
}

fn delete_notes(hwnd: HWND, paths: &[PathBuf]) {
    let (title, prompt) = if paths.len() == 1 {
        (
            "Delete note",
            format!("Delete \u{2018}{}\u{2019}?", paths[0].display()),
        )
    } else {
        (
            "Delete notes",
            format!("Delete {} selected notes?", paths.len()),
        )
    };
    if !confirm_dialog(
        hwnd,
        title,
        &prompt,
        Some("This permanently removes the file from disk."),
        "Delete",
        true,
    ) {
        return;
    }
    let result = with_app(|app| {
        for path in paths {
            app.delete(path)?;
        }
        Ok(())
    })
    .unwrap_or_else(|| Err(last_error()));
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, None);
    }
}

fn apply_color_to_notes(hwnd: HWND, paths: &[PathBuf], color: u32) {
    let result = with_app(|app| {
        for path in paths {
            app.set_note_color(path, color)?;
        }
        Ok(())
    })
    .unwrap_or_else(|| Err(last_error()));
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, None);
    }
}

fn choose_custom_color(hwnd: HWND, paths: &[PathBuf]) {
    let initial = with_manager(hwnd, |s| {
        paths
            .first()
            .and_then(|p| s.notes.iter().find(|n| &n.path == p))
            .map_or(DEFAULT_CUSTOM_COLOR, |n| n.color)
    })
    .unwrap_or(DEFAULT_CUSTOM_COLOR);

    let mut custom = with_manager(hwnd, |s| s.custom_colors).unwrap_or([DEFAULT_CUSTOM_COLOR; 16]);
    let mut dialog = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd,
        rgbResult: initial,
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    let picked = unsafe { ChooseColorW(&mut dialog) != 0 };
    with_manager(hwnd, |s| s.custom_colors = custom);
    if picked {
        apply_color_to_notes(hwnd, paths, dialog.rgbResult);
    }
}

fn show_sort_menu(hwnd: HWND, pt: POINT) {
    let current = with_manager(hwnd, |s| s.sort).unwrap_or(SortOrder::Recent);
    let flag = |order| if current == order { MF_CHECKED } else { 0 };
    let cmd = popup(
        hwnd,
        pt.x,
        pt.y,
        &[
            (1, "Recent", flag(SortOrder::Recent)),
            (2, "Name (A\u{2013}Z)", flag(SortOrder::NameAsc)),
            (3, "Name (Z\u{2013}A)", flag(SortOrder::NameDesc)),
            (4, "Open first", flag(SortOrder::OpenFirst)),
        ],
    );
    let next = match cmd {
        1 => SortOrder::Recent,
        2 => SortOrder::NameAsc,
        3 => SortOrder::NameDesc,
        4 => SortOrder::OpenFirst,
        _ => return,
    };
    with_manager(hwnd, |s| {
        s.sort = next;
        s.grid_scroll = 0;
    });
    populate(hwnd);
}

fn show_card_context_menu(
    hwnd: HWND,
    pt: POINT,
    paths: &[PathBuf],
    any_closed: bool,
    any_unpinned: bool,
) {
    const CMD_SHOW: usize = 1;
    const CMD_PIN: usize = 2;
    const CMD_TAGS: usize = 3;
    const CMD_RENAME: usize = 4;
    const CMD_DELETE: usize = 5;
    const CMD_THEME_BASE: usize = 50;
    const CMD_CUSTOM: usize = 57;

    let cmd = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let color_sub = CreatePopupMenu();
        for (id, label) in [
            (CMD_THEME_BASE, "Yellow"),
            (CMD_THEME_BASE + 1, "Light"),
            (CMD_THEME_BASE + 2, "Dark"),
            (CMD_THEME_BASE + 3, "Pink"),
            (CMD_THEME_BASE + 4, "Green"),
            (CMD_THEME_BASE + 5, "Blue"),
            (CMD_THEME_BASE + 6, "Purple"),
            (CMD_CUSTOM, "Custom\u{2026}"),
        ] {
            let text = wide(label);
            AppendMenuW(color_sub, MF_STRING, id, text.as_ptr());
        }

        let open_label = if paths.len() == 1 {
            if any_closed {
                "Show on desktop"
            } else {
                "Hide from desktop"
            }
        } else if any_closed {
            "Show selected"
        } else {
            "Hide selected"
        };
        let pin_label = if paths.len() == 1 {
            if any_unpinned {
                "Pin"
            } else {
                "Unpin"
            }
        } else if any_unpinned {
            "Pin selected"
        } else {
            "Unpin selected"
        };
        let open_w = wide(open_label);
        let pin_w = wide(pin_label);
        let tags_w = wide("Edit tags\u{2026}");
        let rename_w = wide("Rename\u{2026}");
        let color_w = wide("Color");
        let del_w = wide(if paths.len() == 1 {
            "Delete".to_owned()
        } else {
            format!("Delete {} notes", paths.len())
        });

        AppendMenuW(menu, MF_STRING, CMD_SHOW, open_w.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_PIN, pin_w.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_TAGS, tags_w.as_ptr());
        if paths.len() == 1 {
            AppendMenuW(menu, MF_STRING, CMD_RENAME, rename_w.as_ptr());
        }
        AppendMenuW(menu, MF_POPUP, color_sub as usize, color_w.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_DELETE, del_w.as_ptr());

        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null_mut(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        command as usize
    };

    match cmd {
        CMD_SHOW => toggle_open(hwnd, paths),
        CMD_PIN => toggle_pinned(hwnd, paths),
        CMD_TAGS => edit_note_tags(hwnd, paths),
        CMD_RENAME if paths.len() == 1 => rename_note(hwnd, &paths[0]),
        CMD_THEME_BASE..=56 => {
            apply_color_to_notes(hwnd, paths, app::theme_color((cmd - CMD_THEME_BASE) as u8))
        }
        CMD_CUSTOM => choose_custom_color(hwnd, paths),
        CMD_DELETE => delete_notes(hwnd, paths),
        _ => (),
    }
}

fn show_tag_context_menu(hwnd: HWND, pt: POINT, tag: &str, count: usize) {
    let remove_label = if count == 0 {
        "Remove tag"
    } else {
        "Remove tag from all notes\u{2026}"
    };
    let cmd = popup(
        hwnd,
        pt.x,
        pt.y,
        &[
            (1, "New note with tag", 0),
            (2, "Rename tag\u{2026}", 0),
            (3, remove_label, 0),
        ],
    );
    match cmd {
        1 => {
            with_manager(hwnd, |s| s.active_tag = TagFilter::Tag(tag.to_owned()));
            create_new_note(hwnd);
        }
        2 => {
            let Some((value, _)) = form(hwnd, "Rename tag", "New tag name", tag, None) else {
                return;
            };
            let parsed = match tags::parse(&value) {
                Ok(parsed) if parsed.len() == 1 => parsed.into_iter().next().unwrap(),
                Ok(_) => {
                    error(hwnd, "Enter a single tag name.");
                    return;
                }
                Err(err) => {
                    error(hwnd, err);
                    return;
                }
            };
            if parsed == tag {
                return;
            }
            let result = with_app(|app| app.rename_or_remove_tag(tag, Some(&parsed)))
                .unwrap_or_else(|| Err(last_error()));
            if let Err(err) = result {
                error(hwnd, err);
            } else {
                with_manager(hwnd, |s| s.active_tag = TagFilter::Tag(parsed));
                refresh(hwnd, None);
            }
        }
        3 => {
            if count > 0
                && !confirm_dialog(
                    hwnd,
                    "Remove tag",
                    &format!("Remove #{tag} from {count} note(s)?"),
                    Some("Notes themselves are kept; only the tag is removed."),
                    "Remove",
                    true,
                )
            {
                return;
            }
            let result = with_app(|app| app.rename_or_remove_tag(tag, None))
                .unwrap_or_else(|| Err(last_error()));
            if let Err(err) = result {
                error(hwnd, err);
            } else {
                refresh(hwnd, None);
            }
        }
        _ => (),
    }
}

struct SnippetRun {
    text: String,
    highlighted: bool,
    x: i32,
    y: i32,
}

struct PreparedCardSearch {
    title_shown: String,
    title_highlights: Vec<RECT>,
    snippet_lines: Vec<SnippetRun>,
    snippet_highlights: Vec<RECT>,
    match_count_label: Option<String>,
}

fn fit_single_line_ellipsis<'a>(
    dc: HDC,
    font: HFONT,
    text: &'a str,
    avail_w: i32,
) -> (Cow<'a, str>, usize) {
    if text.is_empty() || avail_w <= 0 {
        return (Cow::Borrowed(""), 0);
    }
    if measure_text(dc, font, text) <= avail_w {
        return (Cow::Borrowed(text), text.len());
    }
    let ell_w = measure_text(dc, font, "\u{2026}");
    let target_w = (avail_w - ell_w).max(0);
    let mut kept = 0usize;
    for (idx, ch) in text.char_indices() {
        let end = idx + ch.len_utf8();
        if measure_text(dc, font, &text[..end]) <= target_w {
            kept = end;
        } else {
            break;
        }
    }
    let mut out = text[..kept].to_owned();
    out.push('\u{2026}');
    (Cow::Owned(out), kept)
}

fn prepare_card_search(
    dc: HDC,
    fonts: &ManagerFonts,
    note: &NoteEntry,
    card: &CardLayout,
    query: &SearchQuery,
    dpi: u32,
    search_body_cache: &mut BTreeMap<PathBuf, (Option<SystemTime>, Option<u64>, String)>,
    load_note_text: &mut impl FnMut(&NoteEntry) -> Option<String>,
) -> PreparedCardSearch {
    let s = |v| scale(v, dpi);
    let pad_x = s(14);
    let title_rect = RECT {
        left: card.rect.left + pad_x,
        top: card.rect.top + s(10),
        right: card.pin_rect.left - s(4),
        bottom: card.rect.top + s(34),
    };
    let title_avail_w = (title_rect.right - title_rect.left).max(1);
    let (title_hl, _) = search::find_orig_highlights(&note.title, query);
    let (title_shown_cow, kept_title_bytes) =
        fit_single_line_ellipsis(dc, fonts.card_title, &note.title, title_avail_w);
    let title_shown = title_shown_cow.into_owned();
    let mut title_highlights = Vec::new();
    for r in title_hl {
        if r.start >= kept_title_bytes {
            continue;
        }
        let end = r.end.min(kept_title_bytes);
        let x0 = title_rect.left + measure_text(dc, fonts.card_title, &title_shown[..r.start]);
        let x1 = title_rect.left + measure_text(dc, fonts.card_title, &title_shown[..end]);
        if x1 > x0 {
            title_highlights.push(RECT {
                left: (x0 - s(2)).max(title_rect.left),
                top: title_rect.top + s(2),
                right: (x1 + s(2)).min(title_rect.right),
                bottom: title_rect.bottom - s(2),
            });
        }
    }

    if !search::has_body_match(&note.folded, query) {
        return PreparedCardSearch {
            title_shown,
            title_highlights,
            snippet_lines: Vec::new(),
            snippet_highlights: Vec::new(),
            match_count_label: None,
        };
    }

    let cached_body = search_body_cache
        .get(&note.path)
        .filter(|(mod_t, rev, _)| *mod_t == note.modified && *rev == note.live_rev)
        .map(|(_, _, body)| body.as_str());
    let loaded_body;
    let display_body: &str = if let Some(cached) = cached_body {
        cached
    } else {
        loaded_body = if let Some(raw) = load_note_text(note) {
            search::extract_searchable_body(&raw)
        } else if !note.preview.is_empty()
            && search::has_body_match(&search::build_folded_from_parts("", &note.preview), query)
        {
            note.preview.clone()
        } else {
            search::split_folded(&note.folded).1.to_owned()
        };
        search_body_cache.insert(
            note.path.clone(),
            (note.modified, note.live_rev, loaded_body.clone()),
        );
        &loaded_body
    };

    let snip_left = card.rect.left + pad_x;
    let snip_top = card.rect.top + s(66);
    let snip_right = card.rect.right - pad_x;
    let snip_bottom = card.rect.bottom - s(26);
    let avail_w = (snip_right - snip_left).max(1);
    let line_h = s(19).max(1);
    let max_lines = ((snip_bottom - snip_top) / line_h).clamp(1, 3) as usize;

    let Some(snippet) = search::build_body_snippet(display_body, query, avail_w, max_lines, |chunk| {
        measure_text(dc, fonts.card_body_bold, chunk)
    }) else {
        return PreparedCardSearch {
            title_shown,
            title_highlights,
            snippet_lines: Vec::new(),
            snippet_highlights: Vec::new(),
            match_count_label: None,
        };
    };

    let match_count_label = Some(if snippet.total_matches == 1 {
        "1 match".to_owned()
    } else {
        format!("{} matches", snippet.total_matches)
    });

    let line_ranges = search::plan_snippet_line_ranges(&snippet.text, avail_w, max_lines, |chunk| {
        measure_text(dc, fonts.card_body_bold, chunk)
    });
    let mut snippet_lines = Vec::new();
    let mut snippet_highlights = Vec::new();

    for (line_idx, line_range) in line_ranges.into_iter().enumerate() {
        let y = snip_top + line_idx as i32 * line_h;
        if y >= snip_bottom {
            break;
        }
        let mut x = snip_left;
        let mut cursor = line_range.start;
        for h in &snippet.highlights {
            if h.end <= cursor {
                continue;
            }
            if h.start >= line_range.end {
                break;
            }
            if h.start > cursor {
                let seg = &snippet.text[cursor..h.start];
                let w = measure_text(dc, fonts.card_body, seg);
                snippet_lines.push(SnippetRun {
                    text: seg.to_owned(),
                    highlighted: false,
                    x,
                    y,
                });
                x += w;
            }
            let hl_start = h.start.max(cursor);
            let hl_end = h.end.min(line_range.end);
            if hl_start < hl_end {
                let seg = &snippet.text[hl_start..hl_end];
                let w = measure_text(dc, fonts.card_body_bold, seg);
                if w > 0 {
                    snippet_highlights.push(RECT {
                        left: (x - s(1)).max(snip_left),
                        top: y + s(1),
                        right: (x + w + s(1)).min(snip_right),
                        bottom: (y + line_h - s(1)).min(snip_bottom),
                    });
                }
                snippet_lines.push(SnippetRun {
                    text: seg.to_owned(),
                    highlighted: true,
                    x,
                    y,
                });
                x += w;
                cursor = hl_end;
            }
        }
        if cursor < line_range.end {
            let seg = &snippet.text[cursor..line_range.end];
            snippet_lines.push(SnippetRun {
                text: seg.to_owned(),
                highlighted: false,
                x,
                y,
            });
        }
    }

    PreparedCardSearch {
        title_shown,
        title_highlights,
        snippet_lines,
        snippet_highlights,
        match_count_label,
    }
}

fn paint_manager(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let target = unsafe { BeginPaint(hwnd, &mut paint) };
    if target.is_null() {
        return;
    }
    let rect = client_rect(hwnd);
    let width = rect.right;
    let height = rect.bottom;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let search_focused = unsafe { GetFocus() == item(hwnd, FILTER) };
    let search_has_text = !text(item(hwnd, FILTER)).is_empty();

    with_manager(hwnd, |state| {
        let root_dir = state.root.clone();
        render_manager_with_loader(
            state,
            target,
            width,
            height,
            paint.rcPaint,
            dpi,
            state.search_focused || search_focused,
            search_has_text,
            &mut |note| {
                if note.open {
                    if let Some(Some((_, text))) =
                        with_app(|app| app.live_note_snapshot(&note.path))
                    {
                        return Some(text);
                    }
                }
                if !root_dir.as_os_str().is_empty() {
                    fs::read_to_string(root_dir.join(&note.path)).ok()
                } else {
                    None
                }
            },
        );
    });

    unsafe {
        EndPaint(hwnd, &paint);
    }
}

#[cfg(test)]
fn render_manager(
    state: &mut Manager,
    target: HDC,
    width: i32,
    height: i32,
    dpi: u32,
    search_focused: bool,
    search_has_text: bool,
) {
    let root_dir = state.root.clone();
    render_manager_with_loader(
        state,
        target,
        width,
        height,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        dpi,
        search_focused,
        search_has_text,
        &mut |note| {
            if !root_dir.as_os_str().is_empty() {
                fs::read_to_string(root_dir.join(&note.path)).ok()
            } else {
                None
            }
        },
    );
}

fn intersect_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn render_manager_with_loader(
    state: &mut Manager,
    target: HDC,
    width: i32,
    height: i32,
    raw_clip: RECT,
    dpi: u32,
    search_focused: bool,
    search_has_text: bool,
    load_note_text: &mut impl FnMut(&NoteEntry) -> Option<String>,
) {
    let full = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    let clip = intersect_rect(raw_clip, full);
    if clip.left >= clip.right || clip.top >= clip.bottom {
        return;
    }
    let s = |v| scale(v, dpi);
    state.fonts.ensure(dpi);
    let Some(dc) = state.buffer.begin(target, width, height) else {
        return;
    };

    let prepared_cards: Vec<Option<PreparedCardSearch>> = if state.query.has_positives() {
        state
            .layout
            .cards
            .iter()
            .map(|card| {
                if !rects_intersect(inflate_rect(card.rect, 4), clip) {
                    return None;
                }
                let note = &state.notes[state.visible[card.visible_idx]];
                Some(prepare_card_search(
                    dc,
                    &state.fonts,
                    note,
                    card,
                    &state.query,
                    dpi,
                    &mut state.search_body_cache,
                    load_note_text,
                ))
            })
            .collect()
    } else {
        Vec::new()
    };

    state.pill_buf.clear();
    state.pill_ranges.clear();
    state.pill_ranges.resize(state.layout.cards.len(), (0, 0));

        // Phase 1: Anti-aliased pixel fills, borders, cards, pills, and dividers.
        {
            let prev_pill_font = unsafe { SelectObject(dc, state.fonts.pill) };
            let pixels = state.buffer.pixels();
            let l = &state.layout;
            fill_rect_px(pixels, width, height, intersect_rect(l.toolbar_rect, clip), BG_TOOLBAR);
            fill_rect_px(pixels, width, height, intersect_rect(l.sidebar_rect, clip), BG_SIDEBAR);
            fill_rect_px(pixels, width, height, intersect_rect(l.main_rect, clip), BG_CANVAS);
            fill_rect_px(pixels, width, height, intersect_rect(l.status_rect, clip), BG_STATUS);

            // Structural 1px dividers
            fill_rect_px(
                pixels,
                width,
                height,
                intersect_rect(
                    RECT {
                        left: 0,
                        top: l.toolbar_rect.bottom,
                        right: width,
                        bottom: l.toolbar_rect.bottom + 1,
                    },
                    clip,
                ),
                BORDER_SUBTLE,
            );
            fill_rect_px(
                pixels,
                width,
                height,
                intersect_rect(
                    RECT {
                        left: l.sidebar_rect.right,
                        top: l.sidebar_rect.top,
                        right: l.sidebar_rect.right + 1,
                        bottom: l.sidebar_rect.bottom,
                    },
                    clip,
                ),
                BORDER_SUBTLE,
            );
            fill_rect_px(
                pixels,
                width,
                height,
                intersect_rect(
                    RECT {
                        left: l.main_rect.left,
                        top: l.status_rect.top - 1,
                        right: width,
                        bottom: l.status_rect.top,
                    },
                    clip,
                ),
                BORDER_SUBTLE,
            );

            // Toolbar buttons
            let btn_bg = |target: HitTarget| {
                if state.pressed == Some(target) {
                    BTN_PRESS
                } else if state.hover == Some(target) {
                    BTN_HOVER
                } else {
                    BTN_BG
                }
            };
            let radius = s(5) as f32;
            if rects_intersect(inflate_rect(l.new_note_btn, 2), clip) {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.new_note_btn,
                    radius,
                    btn_bg(HitTarget::NewNoteBtn),
                    Some((BTN_BORDER, 1.0)),
                );
            }
            if rects_intersect(inflate_rect(l.new_tag_btn, 2), clip) {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.new_tag_btn,
                    radius,
                    btn_bg(HitTarget::NewTagBtn),
                    Some((BTN_BORDER, 1.0)),
                );
            }
            if rects_intersect(inflate_rect(l.search_box, 2), clip) {
                let search_border = if search_focused {
                    SEARCH_FOCUS
                } else {
                    SEARCH_BORDER
                };
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.search_box,
                    radius,
                    SEARCH_BG,
                    Some((search_border, if search_focused { 1.5 } else { 1.0 })),
                );
                fill_rect_px(
                    pixels,
                    width,
                    height,
                    intersect_rect(
                        RECT {
                            left: l.search_clear.left,
                            top: l.search_box.top + s(4),
                            right: l.search_clear.left + 1,
                            bottom: l.search_box.bottom - s(4),
                        },
                        clip,
                    ),
                    BORDER_SUBTLE,
                );
                if search_has_text && state.hover == Some(HitTarget::SearchClear) {
                    let r = RECT {
                        left: l.search_clear.left + s(4),
                        top: l.search_clear.top + s(4),
                        right: l.search_clear.right - s(4),
                        bottom: l.search_clear.bottom - s(4),
                    };
                    fill_round_rect_px(pixels, width, height, Some(clip), r, s(4) as f32, BTN_HOVER, None);
                }
            }
            if (state.hover == Some(HitTarget::SettingsBtn)
                || state.pressed == Some(HitTarget::SettingsBtn))
                && rects_intersect(inflate_rect(l.settings_btn, 2), clip)
            {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.settings_btn,
                    radius,
                    btn_bg(HitTarget::SettingsBtn),
                    None,
                );
            }

            // Sort dropdown pill on hover
            if (state.hover == Some(HitTarget::SortBtn) || state.pressed == Some(HitTarget::SortBtn))
                && rects_intersect(inflate_rect(l.sort_btn, 2), clip)
            {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.sort_btn,
                    s(4) as f32,
                    BTN_HOVER,
                    None,
                );
            }

            // Sidebar tag rows
            let side_clip = intersect_rect(l.sidebar_list_rect, clip);
            if side_clip.left < side_clip.right && side_clip.top < side_clip.bottom {
                for &(idx, row_rect) in &l.tag_rows {
                    if !rects_intersect(row_rect, side_clip) {
                        continue;
                    }
                    let selected = state.tag_rows[idx].filter == state.active_tag;
                    let hovered = state.hover == Some(HitTarget::TagRow(idx));
                    if selected {
                        fill_round_rect_px(
                            pixels,
                            width,
                            height,
                            Some(side_clip),
                            row_rect,
                            s(4) as f32,
                            TAG_SEL_BG,
                            None,
                        );
                    } else if hovered {
                        fill_round_rect_px(
                            pixels,
                            width,
                            height,
                            Some(side_clip),
                            row_rect,
                            s(4) as f32,
                            TAG_HOVER_BG,
                            None,
                        );
                    }
                }
            }

            // Note cards
            let grid_clip = intersect_rect(l.grid_rect, clip);
            if grid_clip.left < grid_clip.right && grid_clip.top < grid_clip.bottom {
                for (card_slot, card) in l.cards.iter().enumerate() {
                    if !rects_intersect(inflate_rect(card.rect, 3), grid_clip) {
                        continue;
                    }
                    let note = &state.notes[state.visible[card.visible_idx]];
                    let is_selected = state.selected.contains(&note.path);
                    let is_hovered = matches!(
                        state.hover,
                        Some(HitTarget::Card(i)) | Some(HitTarget::CardPin(i)) if i == card.visible_idx
                    );
                    let palette = Palette::custom(note.color);
                    let dark_card = is_dark(palette.paper);
                    let border = if is_selected {
                        Some((CARD_SEL_RING, 2.2))
                    } else if is_hovered {
                        Some((
                            if dark_card {
                                mix_color(palette.paper, rgb(255, 255, 255), 104)
                            } else {
                                mix_color(palette.paper, rgb(255, 255, 255), 110)
                            },
                            1.5,
                        ))
                    } else {
                        Some((
                            if dark_card {
                                mix_color(palette.paper, rgb(255, 255, 255), 42)
                            } else {
                                mix_color(palette.paper, rgb(0, 0, 0), 28)
                            },
                            1.0,
                        ))
                    };
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        Some(grid_clip),
                        card.rect,
                        s(7) as f32,
                        palette.paper,
                        border,
                    );

                    // Hover background for pin button
                    if state.hover == Some(HitTarget::CardPin(card.visible_idx)) {
                        let pin_bg = if dark_card {
                            mix_color(palette.paper, rgb(255, 255, 255), 38)
                        } else {
                            mix_color(palette.paper, rgb(0, 0, 0), 26)
                        };
                        fill_round_rect_px(
                            pixels,
                            width,
                            height,
                            Some(grid_clip),
                            card.pin_rect,
                            s(4) as f32,
                            pin_bg,
                            None,
                        );
                    }

                    // Tag pill backgrounds inside the card (computed once, reused in Phase 2)
                    let pill_bg = if dark_card {
                        mix_color(palette.paper, rgb(255, 255, 255), 38)
                    } else {
                        mix_color(palette.paper, rgb(0, 0, 0), 28)
                    };
                    let pill_y = card.rect.top + s(38);
                    let pill_h = s(22);
                    let ts_w = s(56);
                    let pills_max_x = card.rect.right - s(14) - ts_w - s(6);
                    let mut px = card.rect.left + s(14);
                    let start = state.pill_buf.len();
                    let pill_count = if note.tags.is_empty() { 1 } else { note.tags.len() };
                    for pill_idx in 0..pill_count {
                        let label = if note.tags.is_empty() {
                            "#untagged".to_owned()
                        } else {
                            format!("#{}", note.tags[pill_idx])
                        };
                        let text_w = measure_selected_text(dc, &mut state.wide_buf, &label);
                        let pw = text_w + s(14);
                        if px + pw > pills_max_x {
                            if pill_idx > 0 {
                                let rem = format!("+{}", pill_count - pill_idx);
                                let rw = measure_selected_text(dc, &mut state.wide_buf, &rem) + s(12);
                                if px + rw <= pills_max_x + s(12) {
                                    let pr = RECT {
                                        left: px,
                                        top: pill_y,
                                        right: px + rw,
                                        bottom: pill_y + pill_h,
                                    };
                                    fill_round_rect_px(
                                        pixels,
                                        width,
                                        height,
                                        Some(grid_clip),
                                        pr,
                                        s(4) as f32,
                                        pill_bg,
                                        None,
                                    );
                                    state.pill_buf.push((pr, rem));
                                }
                            }
                            break;
                        }
                        let pr = RECT {
                            left: px,
                            top: pill_y,
                            right: px + pw,
                            bottom: pill_y + pill_h,
                        };
                        fill_round_rect_px(
                            pixels,
                            width,
                            height,
                            Some(grid_clip),
                            pr,
                            s(4) as f32,
                            pill_bg,
                            None,
                        );
                        state.pill_buf.push((pr, label));
                        px += pw + s(6);
                    }
                    state.pill_ranges[card_slot] = (start, state.pill_buf.len());

                    // Translucent search match highlights behind title and body snippet runs
                    if let Some(Some(prep)) = prepared_cards.get(card_slot) {
                        let (tr, tg, tb, ta) = highlight_tint(palette.paper);
                        let hl_radius = s(3) as f32;
                        for &hr in prep
                            .title_highlights
                            .iter()
                            .chain(prep.snippet_highlights.iter())
                        {
                            tint_round_rect_px(
                                pixels,
                                width,
                                height,
                                Some(grid_clip),
                                hr,
                                hl_radius,
                                tr,
                                tg,
                                tb,
                                ta,
                            );
                        }
                    }
                }
            }

            // Grid scrollbar thumb
            if l.grid_scroll_thumb.bottom > l.grid_scroll_thumb.top
                && rects_intersect(l.grid_scroll_thumb, clip)
            {
                let thumb_color = if state.dragging_scroll.is_some()
                    || state.hover == Some(HitTarget::GridScrollbar)
                {
                    SCROLL_THUMB_HOVER
                } else {
                    SCROLL_THUMB
                };
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    Some(clip),
                    l.grid_scroll_thumb,
                    s(3) as f32,
                    thumb_color,
                    None,
                );
            }

            // Bottom-right resize grip dots (3x2 staircase matching vision.png)
            if rects_intersect(l.resize_grip, clip) {
                draw_resize_dots(pixels, width, height, l.resize_grip, dpi);
            }
            unsafe {
                SelectObject(dc, prev_pill_font);
            }
        }

        // Phase 2: ClearType text and antialiased Segoe Fluent/MDL2 icons.
        let saved = unsafe { SaveDC(dc) };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
        }

        let l = &state.layout;
        // Toolbar: + New Note
        state.icons.draw(
            dc,
            '\u{E710}',
            RECT {
                left: l.new_note_btn.left + s(9),
                top: l.new_note_btn.top,
                right: l.new_note_btn.left + s(27),
                bottom: l.new_note_btn.bottom,
            },
            13,
            dpi,
            TEXT_PRIMARY,
        );
        draw_text(
            dc,
            state.fonts.ui,
            "New Note",
            RECT {
                left: l.new_note_btn.left + s(32),
                top: l.new_note_btn.top,
                right: l.new_note_btn.right - s(8),
                bottom: l.new_note_btn.bottom,
            },
            TEXT_PRIMARY,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );

        // Toolbar: + New Tag
        state.icons.draw(
            dc,
            '\u{E710}',
            RECT {
                left: l.new_tag_btn.left + s(9),
                top: l.new_tag_btn.top,
                right: l.new_tag_btn.left + s(27),
                bottom: l.new_tag_btn.bottom,
            },
            13,
            dpi,
            TEXT_PRIMARY,
        );
        draw_text(
            dc,
            state.fonts.ui,
            "New Tag",
            RECT {
                left: l.new_tag_btn.left + s(32),
                top: l.new_tag_btn.top,
                right: l.new_tag_btn.right - s(8),
                bottom: l.new_tag_btn.bottom,
            },
            TEXT_PRIMARY,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );

        // Toolbar: Search magnifying glass & clear X
        state.icons.draw(
            dc,
            '\u{E721}',
            RECT {
                left: l.search_box.left + s(8),
                top: l.search_box.top,
                right: l.search_box.left + s(26),
                bottom: l.search_box.bottom,
            },
            13,
            dpi,
            TEXT_MUTED,
        );
        state.icons.draw(
            dc,
            '\u{E711}',
            l.search_clear,
            10,
            dpi,
            if search_has_text {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            },
        );

        // Toolbar: Settings gear
        state.icons.draw(
            dc,
            '\u{E713}',
            l.settings_btn,
            15,
            dpi,
            if state.hover == Some(HitTarget::SettingsBtn) {
                TEXT_PRIMARY
            } else {
                rgb(198, 198, 206)
            },
        );

        // Sidebar header: TAGS
        draw_text(
            dc,
            state.fonts.section,
            "TAGS",
            RECT {
                left: l.sidebar_rect.left + s(16),
                top: l.sidebar_rect.top + s(12),
                right: l.sidebar_rect.right - s(12),
                bottom: l.sidebar_rect.top + s(30),
            },
            TEXT_MUTED,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );

        // Sidebar tag rows
        let side_clip = intersect_rect(l.sidebar_list_rect, clip);
        if side_clip.left < side_clip.right && side_clip.top < side_clip.bottom {
            let side_saved = unsafe { SaveDC(dc) };
            unsafe {
                IntersectClipRect(
                    dc,
                    side_clip.left,
                    side_clip.top,
                    side_clip.right,
                    side_clip.bottom,
                );
            }
            for &(idx, row_rect) in &l.tag_rows {
                if !rects_intersect(row_rect, side_clip) {
                    continue;
                }
                let row = &state.tag_rows[idx];
                let selected = row.filter == state.active_tag;
                let zero = row.count == 0;
                let hash_color = if selected {
                    TAG_SEL_MUTED
                } else if zero {
                    rgb(108, 108, 118)
                } else {
                    TEXT_MUTED
                };
                let label_color = if selected {
                    if zero {
                        TAG_SEL_MUTED
                    } else {
                        rgb(255, 255, 255)
                    }
                } else if zero {
                    TEXT_DIM
                } else {
                    TEXT_PRIMARY
                };
                let count_color = if selected {
                    TAG_SEL_MUTED
                } else if zero {
                    rgb(114, 114, 124)
                } else {
                    TEXT_DIM
                };

                draw_text(
                    dc,
                    state.fonts.ui,
                    "#",
                    RECT {
                        left: row_rect.left + s(10),
                        top: row_rect.top,
                        right: row_rect.left + s(26),
                        bottom: row_rect.bottom,
                    },
                    hash_color,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
                let count_text = format!(" ({})", row.count);
                let label_font = if selected {
                    state.fonts.ui_semibold
                } else {
                    state.fonts.ui
                };
                let label_w = measure_text(dc, label_font, &row.label);
                let max_label_w = (row_rect.right - row_rect.left - s(70)).max(s(40));
                let shown_label_w = label_w.min(max_label_w);
                let label_left = row_rect.left + s(30);
                draw_text(
                    dc,
                    label_font,
                    &row.label,
                    RECT {
                        left: label_left,
                        top: row_rect.top,
                        right: label_left + shown_label_w + s(2),
                        bottom: row_rect.bottom,
                    },
                    label_color,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                draw_text(
                    dc,
                    state.fonts.small,
                    &count_text,
                    RECT {
                        left: label_left + shown_label_w + s(1),
                        top: row_rect.top,
                        right: row_rect.right - s(8),
                        bottom: row_rect.bottom,
                    },
                    count_color,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            unsafe {
                RestoreDC(dc, side_saved);
            }
        }

        // Main area header: NOTES (N) & Sort: Recent v
        let notes_hdr = format!("NOTES ({})", state.visible.len());
        draw_text(
            dc,
            state.fonts.section,
            &notes_hdr,
            RECT {
                left: l.main_rect.left + s(16),
                top: l.main_rect.top + s(10),
                right: l.sort_btn.left - s(8),
                bottom: l.main_rect.top + s(30),
            },
            TEXT_MUTED,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );
        let sort_label = format!("Sort: {}", state.sort.label());
        draw_text(
            dc,
            state.fonts.small,
            &sort_label,
            RECT {
                left: l.sort_btn.left + s(6),
                top: l.sort_btn.top,
                right: l.sort_btn.right - s(20),
                bottom: l.sort_btn.bottom,
            },
            if state.hover == Some(HitTarget::SortBtn) {
                TEXT_PRIMARY
            } else {
                rgb(200, 200, 208)
            },
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
        );
        state.icons.draw(
            dc,
            '\u{E70D}',
            RECT {
                left: l.sort_btn.right - s(18),
                top: l.sort_btn.top + s(1),
                right: l.sort_btn.right - s(4),
                bottom: l.sort_btn.bottom + s(1),
            },
            9,
            dpi,
            TEXT_MUTED,
        );

        // Card grid contents
        let grid_clip = intersect_rect(l.grid_rect, clip);
        if grid_clip.left < grid_clip.right && grid_clip.top < grid_clip.bottom {
            let grid_saved = unsafe { SaveDC(dc) };
            unsafe {
                IntersectClipRect(
                    dc,
                    grid_clip.left,
                    grid_clip.top,
                    grid_clip.right,
                    grid_clip.bottom,
                );
            }
            if state.visible.is_empty() {
                let empty_msg = format_empty_state(state.notes.is_empty(), &state.query);
                draw_text(
                    dc,
                    state.fonts.ui,
                    &empty_msg,
                    RECT {
                        left: l.grid_rect.left + s(24),
                        top: l.grid_rect.top,
                        right: l.grid_rect.right - s(24),
                        bottom: l.grid_rect.bottom,
                    },
                    TEXT_MUTED,
                    DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            for (card_slot, card) in l.cards.iter().enumerate() {
                if !rects_intersect(inflate_rect(card.rect, 3), grid_clip) {
                    continue;
                }
                let note = &state.notes[state.visible[card.visible_idx]];
                let palette = Palette::custom(note.color);
                let pad_x = s(14);
                let prep = prepared_cards.get(card_slot).and_then(|o| o.as_ref());

                // Card Title
                let title_rect = RECT {
                    left: card.rect.left + pad_x,
                    top: card.rect.top + s(10),
                    right: card.pin_rect.left - s(4),
                    bottom: card.rect.top + s(34),
                };
                if let Some(prep) = prep {
                    draw_text(
                        dc,
                        state.fonts.card_title,
                        &prep.title_shown,
                        title_rect,
                        palette.text,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                    );
                } else {
                    draw_text(
                        dc,
                        state.fonts.card_title,
                        &note.title,
                        title_rect,
                        palette.text,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }

                // Card Pushpin (pinned/unpinned state)
                if note.pinned {
                    state.icons.draw_composite(
                        dc,
                        ('\u{E840}', '\u{E842}'),
                        card.pin_rect,
                        14,
                        dpi,
                        palette.text,
                    );
                } else {
                    state
                        .icons
                        .draw(dc, '\u{E718}', card.pin_rect, 14, dpi, palette.muted);
                }

                // Card Tag pills + Timestamp (reusing geometry measured in Phase 1)
                let pill_y = card.rect.top + s(38);
                let pill_h = s(22);
                let ts_w = s(56);
                let pill_text_color = mix_color(palette.text, palette.paper, 14);
                let (pstart, pend) = state.pill_ranges[card_slot];
                for (pr, label) in &state.pill_buf[pstart..pend] {
                    draw_text(
                        dc,
                        state.fonts.pill,
                        label,
                        *pr,
                        pill_text_color,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                }
                draw_text(
                    dc,
                    state.fonts.small,
                    &note.timestamp,
                    RECT {
                        left: card.rect.right - pad_x - ts_w,
                        top: pill_y,
                        right: card.rect.right - pad_x,
                        bottom: pill_y + pill_h,
                    },
                    palette.muted,
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
                );

                if let Some(prep) = prep {
                    let body_color = mix_color(palette.text, palette.paper, 16);
                    let line_h = s(19).max(1);
                    for run in &prep.snippet_lines {
                        let (font, font_h) = if run.highlighted {
                            (state.fonts.card_body_bold, state.fonts.card_body_bold_h)
                        } else {
                            (state.fonts.card_body, state.fonts.card_body_h)
                        };
                        let color = if run.highlighted {
                            palette.text
                        } else {
                            body_color
                        };
                        draw_run_text(dc, font, font_h, &run.text, run.x, run.y, line_h, color, &mut state.wide_buf);
                    }
                    if let Some(count_label) = &prep.match_count_label {
                        draw_text(
                            dc,
                            state.fonts.small,
                            count_label,
                            RECT {
                                left: card.rect.left + pad_x,
                                top: card.rect.bottom - s(24),
                                right: card.rect.right - pad_x,
                                bottom: card.rect.bottom - s(8),
                            },
                            palette.muted,
                            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                        );
                    }
                } else if state.preview_lines > 0 && !note.preview.is_empty() {
                    // Card Body Preview using wrapped line ranges cached during layout.
                    let body_color = mix_color(palette.text, palette.paper, 16);
                    let cached = l
                        .preview_ranges
                        .get(card.visible_idx)
                        .map(|&(start, end)| &l.preview_lines[start as usize..end as usize]);
                    draw_preview_cached(
                        dc,
                        state.fonts.card_body,
                        &note.preview,
                        cached,
                        RECT {
                            left: card.rect.left + pad_x,
                            top: card.rect.top + s(66),
                            right: card.rect.right - pad_x,
                            bottom: card.rect.bottom - s(8),
                        },
                        body_color,
                        dpi,
                        &mut state.wide_buf,
                    );
                }
            }
            unsafe {
                RestoreDC(dc, grid_saved);
            }
        }

        // Status bar text & action pills
        if rects_intersect(l.status_rect, clip) {
            let status_text = format_footer_status(
                state.visible.len(),
                state.scope_total,
                state.selected.len(),
                state.query.is_active(),
            );
            draw_text(
                dc,
                state.fonts.small,
                &status_text,
                RECT {
                    left: l.status_rect.left + s(14),
                    top: l.status_rect.top,
                    right: l.resize_grip.left - s(8),
                    bottom: l.status_rect.bottom,
                },
                rgb(198, 198, 206),
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
            );
        }

        unsafe {
            RestoreDC(dc, saved);
        }
        if let Some(drag) = state.drag_select.as_ref().filter(|d| d.active) {
            unsafe {
                GdiFlush();
            }
            let marquee = marquee_client_rect(&state.layout, state.grid_scroll, drag);
            state.last_marquee_rect = Some(marquee);
            let pixels = state.buffer.pixels();
            draw_selection_marquee(
                pixels,
                width,
                height,
                intersect_rect(state.layout.grid_rect, clip),
                marquee,
            );
        } else {
            state.last_marquee_rect = None;
        }
        state.buffer.end_rect(target, clip);
}

fn is_dark(color: u32) -> bool {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    (299 * r + 587 * g + 114 * b) / 1000 < 128
}

fn measure_selected_text(dc: HDC, wide_buf: &mut Vec<u16>, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    wide_buf.clear();
    wide_buf.extend(text.encode_utf16());
    let mut size = SIZE::default();
    unsafe {
        GetTextExtentPoint32W(dc, wide_buf.as_ptr(), wide_buf.len() as i32, &mut size);
    }
    size.cx
}

fn with_wide<R>(text: &str, action: impl FnOnce(&[u16]) -> R) -> R {
    let mut stack = [0u16; 256];
    if text.len() <= stack.len() {
        let mut len = 0usize;
        for unit in text.encode_utf16() {
            stack[len] = unit;
            len += 1;
        }
        return action(&stack[..len]);
    }
    let heap: Vec<u16> = text.encode_utf16().collect();
    action(&heap)
}

fn measure_text(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    with_wide(text, |units| {
        let mut size = SIZE::default();
        unsafe {
            let prev = SelectObject(dc, font);
            GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
            SelectObject(dc, prev);
        }
        size.cx
    })
}

struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> Self {
        Self(unsafe { GetDC(null_mut()) })
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ReleaseDC(null_mut(), self.0);
            }
        }
    }
}

fn compute_card_heights(
    notes: &[NoteEntry],
    visible: &[usize],
    query: &SearchQuery,
    font: HFONT,
    bold_font: HFONT,
    preview_avail_w: i32,
    max_lines: u8,
    dpi: u32,
    out_lines: &mut Vec<CachedPreviewLine>,
    out_ranges: &mut Vec<(u32, u32)>,
    wide_buf: &mut Vec<u16>,
) -> Vec<i32> {
    out_lines.clear();
    out_ranges.clear();
    if query.has_positives() {
        let windows: Vec<Option<String>> = visible
            .iter()
            .map(|&idx| search::folded_body_snippet_window(&notes[idx].folded, query))
            .collect();
        let needs_measure = windows.iter().any(Option::is_some);
        let screen = needs_measure.then(ScreenDc::get);
        let dc = screen.as_ref().map_or(null_mut(), |s| s.0);
        let measure_font = if !bold_font.is_null() { bold_font } else { font };
        let prev_font = if !dc.is_null() && !measure_font.is_null() {
            unsafe { SelectObject(dc, measure_font) }
        } else {
            null_mut()
        };
        let safe_w = (preview_avail_w * 88 / 100).max(1);
        let heights = windows
            .into_iter()
            .map(|win| match win {
                None => card_height(0, dpi),
                Some(text) => {
                    let lines = if dc.is_null() {
                        3
                    } else {
                        count_preview_lines(&text, safe_w, 3, &mut |s| {
                            measure_selected_text(dc, wide_buf, s)
                        })
                        .clamp(1, 3)
                    };
                    search_card_height(lines, dpi)
                }
            })
            .collect();
        if !dc.is_null() && !prev_font.is_null() {
            unsafe {
                SelectObject(dc, prev_font);
            }
        }
        return heights;
    }

    if max_lines == 0 {
        return vec![card_height(0, dpi); visible.len()];
    }
    let needs_measure = max_lines > 1
        && visible
            .iter()
            .any(|&idx| !notes[idx].preview.trim().is_empty());
    let screen = needs_measure.then(ScreenDc::get);
    let dc = screen.as_ref().map_or(null_mut(), |s| s.0);
    let prev_font = if !dc.is_null() && !font.is_null() {
        unsafe { SelectObject(dc, font) }
    } else {
        null_mut()
    };
    let cap = usize::from(max_lines);
    out_ranges.reserve(visible.len());
    let heights = visible
        .iter()
        .map(|&idx| {
            let full = notes[idx].preview.as_str();
            let trimmed = full.trim();
            let base_offset = trimmed.as_ptr() as usize - full.as_ptr() as usize;
            let start_idx = out_lines.len() as u32;
            let lines = if trimmed.is_empty() {
                0
            } else if max_lines == 1 || dc.is_null() {
                out_lines.push(CachedPreviewLine {
                    start: base_offset as u32,
                    end: (base_offset + trimmed.len()) as u32,
                    ellipsis: true,
                });
                1
            } else {
                let segs = plan_preview_lines(trimmed, preview_avail_w, cap, cap, |s| {
                    measure_selected_text(dc, wide_buf, s)
                });
                let count = segs.len() as u8;
                for seg in segs {
                    let seg_offset = seg.text.as_ptr() as usize - full.as_ptr() as usize;
                    out_lines.push(CachedPreviewLine {
                        start: seg_offset as u32,
                        end: (seg_offset + seg.text.len()) as u32,
                        ellipsis: seg.ellipsis,
                    });
                }
                count
            };
            out_ranges.push((start_idx, out_lines.len() as u32));
            card_height(lines, dpi)
        })
        .collect();
    if !dc.is_null() && !prev_font.is_null() {
        unsafe {
            SelectObject(dc, prev_font);
        }
    }
    heights
}

fn count_preview_lines(
    text: &str,
    avail_w: i32,
    max_lines: u8,
    measure: &mut impl FnMut(&str) -> i32,
) -> u8 {
    let trimmed = text.trim();
    if max_lines == 0 || trimmed.is_empty() || avail_w <= 0 {
        return 0;
    }
    if max_lines == 1 {
        return 1;
    }
    let cap = usize::from(max_lines);
    plan_preview_lines(trimmed, avail_w, cap, cap, |s| measure(s)).len() as u8
}

fn place_masonry_cards(
    heights: &[i32],
    cols: usize,
    pad_top: i32,
    gap: i32,
    pad_bottom: i32,
) -> (Vec<CardPlacement>, i32) {
    let cols = cols.max(1);
    let mut col_y = vec![pad_top; cols];
    let mut placements = Vec::with_capacity(heights.len());
    for &card_h in heights {
        let (col, &top) = col_y
            .iter()
            .enumerate()
            .min_by_key(|&(c, &y)| (y, c))
            .unwrap();
        let bottom = top + card_h;
        col_y[col] = bottom + gap;
        placements.push(CardPlacement { col, top, bottom });
    }
    let total_h = if heights.is_empty() {
        0
    } else {
        let max_col_y = col_y.into_iter().max().unwrap_or(pad_top);
        (max_col_y - gap).max(0) + pad_bottom
    };
    (placements, total_h)
}

fn navigate_masonry(
    placements: &[CardPlacement],
    cols: usize,
    cur: usize,
    vk: u16,
) -> usize {
    if placements.is_empty() {
        return 0;
    }
    let count = placements.len();
    let cur = cur.min(count - 1);
    let cols = cols.max(1);
    let cur_p = placements[cur];
    let cur_mid = (cur_p.top + cur_p.bottom) / 2;

    let nearest_in_col = |target_col: usize| -> Option<usize> {
        placements
            .iter()
            .enumerate()
            .filter(|(_, p)| p.col == target_col)
            .min_by_key(|&(idx, p)| {
                let mid = (p.top + p.bottom) / 2;
                ((mid - cur_mid).abs(), (p.top - cur_p.top).abs(), idx)
            })
            .map(|(idx, _)| idx)
    };

    match vk {
        VK_HOME => 0,
        VK_END => count - 1,
        VK_UP => placements
            .iter()
            .enumerate()
            .filter(|(_, p)| p.col == cur_p.col && p.top < cur_p.top)
            .max_by_key(|&(idx, p)| (p.top, idx))
            .map_or(cur, |(idx, _)| idx),
        VK_DOWN => placements
            .iter()
            .enumerate()
            .filter(|(_, p)| p.col == cur_p.col && p.top > cur_p.top)
            .min_by_key(|&(idx, p)| (p.top, idx))
            .map_or(cur, |(idx, _)| idx),
        VK_LEFT => {
            if cur_p.col > 0 {
                nearest_in_col(cur_p.col - 1).unwrap_or_else(|| cur.saturating_sub(1))
            } else {
                cur.saturating_sub(1)
            }
        }
        VK_RIGHT => {
            if cur_p.col + 1 < cols {
                nearest_in_col(cur_p.col + 1).unwrap_or_else(|| (cur + 1).min(count - 1))
            } else {
                (cur + 1).min(count - 1)
            }
        }
        _ => cur,
    }
}

fn draw_text(dc: HDC, font: HFONT, text: &str, mut rect: RECT, color: u32, flags: u32) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    with_wide(text, |units| unsafe {
        let prev = SelectObject(dc, font);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            units.as_ptr(),
            units.len() as i32,
            &mut rect,
            flags,
        );
        SelectObject(dc, prev);
    });
}

#[derive(Debug, PartialEq, Eq)]
struct PreviewSegment<'a> {
    text: &'a str,
    ellipsis: bool,
}

fn fit_word_prefix(word: &str, avail_w: i32, measure: &mut impl FnMut(&str) -> i32) -> usize {
    let boundaries: Vec<usize> = word
        .char_indices()
        .skip(1)
        .map(|(i, _)| i)
        .chain(std::iter::once(word.len()))
        .collect();
    if boundaries.is_empty() {
        return 0;
    }
    let idx = boundaries.partition_point(|&end| measure(&word[..end]) <= avail_w);
    if idx == 0 {
        boundaries[0]
    } else {
        boundaries[idx - 1]
    }
}

fn plan_preview_lines<'a>(
    text: &'a str,
    avail_w: i32,
    max_lines: usize,
    max_visible_lines: usize,
    mut measure: impl FnMut(&str) -> i32,
) -> Vec<PreviewSegment<'a>> {
    let visible_cap = max_lines.min(max_visible_lines);
    if visible_cap == 0 || avail_w <= 0 {
        return Vec::new();
    }
    let mut rest = text.trim();
    let mut out = Vec::new();
    for line_idx in 0..visible_cap {
        if rest.is_empty() {
            break;
        }
        if line_idx + 1 == visible_cap {
            out.push(PreviewSegment {
                text: rest,
                ellipsis: true,
            });
            break;
        }
        let mut line_end = 0usize;
        let mut split_idx = 0usize;
        let mut offset = 0usize;
        for word in rest.split_inclusive(char::is_whitespace) {
            let candidate_end = offset + word.len();
            let trimmed = rest[..candidate_end].trim_end();
            if trimmed.is_empty() {
                split_idx = candidate_end;
            } else if measure(trimmed) <= avail_w {
                line_end = trimmed.len();
                split_idx = candidate_end;
            } else {
                break;
            }
            offset = candidate_end;
        }
        if line_end == 0 {
            let first_word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let limit = fit_word_prefix(&rest[..first_word_end], avail_w, &mut measure);
            if limit == 0 {
                out.push(PreviewSegment {
                    text: rest,
                    ellipsis: true,
                });
                break;
            }
            line_end = limit;
            split_idx = limit;
        }
        out.push(PreviewSegment {
            text: &rest[..line_end],
            ellipsis: false,
        });
        rest = rest[split_idx..].trim_start();
    }
    out
}

fn draw_preview_cached(
    dc: HDC,
    font: HFONT,
    text: &str,
    cached_lines: Option<&[CachedPreviewLine]>,
    rect: RECT,
    color: u32,
    dpi: u32,
    wide_buf: &mut Vec<u16>,
) {
    let Some(lines) = cached_lines else {
        return;
    };
    if lines.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let line_h = scale(19, dpi).max(1);
    let prev = unsafe { SelectObject(dc, font) };
    unsafe {
        SetTextColor(dc, color);
    }
    for (idx, line) in lines.iter().enumerate() {
        let top = rect.top + idx as i32 * line_h;
        if top >= rect.bottom {
            break;
        }
        let clipped_here = top + line_h >= rect.bottom;
        let seg_text = &text[line.start as usize..line.end as usize];
        wide_buf.clear();
        wide_buf.extend(seg_text.encode_utf16());
        if !line.ellipsis && !clipped_here {
            unsafe {
                TextOutW(dc, rect.left, top, wide_buf.as_ptr(), wide_buf.len() as i32);
            }
        } else {
            let mut line_rect = RECT {
                top,
                bottom: (top + line_h).min(rect.bottom),
                ..rect
            };
            unsafe {
                DrawTextW(
                    dc,
                    wide_buf.as_ptr(),
                    wide_buf.len() as i32,
                    &mut line_rect,
                    DT_SINGLELINE | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }
        if clipped_here {
            break;
        }
    }
    unsafe {
        SelectObject(dc, prev);
    }
}

fn to_dib_pixel(color: u32) -> u32 {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    0xff00_0000 | (r << 16) | (g << 8) | b
}

#[inline(always)]
fn blend_dib_fast(dst: u32, r: u32, g: u32, b: u32, a: u32) -> u32 {
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return 0xff00_0000 | (r << 16) | (g << 8) | b;
    }
    let inv = 255 - a;
    let rt = r * a + ((dst >> 16) & 0xff) * inv + 128;
    let nr = (rt + (rt >> 8)) >> 8;
    let gt = g * a + ((dst >> 8) & 0xff) * inv + 128;
    let ng = (gt + (gt >> 8)) >> 8;
    let bt = b * a + (dst & 0xff) * inv + 128;
    let nb = (bt + (bt >> 8)) >> 8;
    0xff00_0000 | (nr << 16) | (ng << 8) | nb
}

#[cfg(test)]
fn blend_dib(dst: u32, r: u32, g: u32, b: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    blend_dib_fast(dst, r, g, b, a)
}

fn draw_selection_marquee(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    clip: RECT,
    rect: RECT,
) {
    let x0 = rect.left.max(clip.left).max(0);
    let y0 = rect.top.max(clip.top).max(0);
    let x1 = rect.right.min(clip.right).min(width);
    let y1 = rect.bottom.min(clip.bottom).min(height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let r_ch = CARD_SEL_RING & 0xff;
    let g_ch = (CARD_SEL_RING >> 8) & 0xff;
    let b_ch = (CARD_SEL_RING >> 16) & 0xff;
    let edge_a = 217u32; // round(0.85 * 255)
    let fill_a = 46u32; // round(0.18 * 255)
    let stride = width as usize;
    let left_edge = x0 == rect.left;
    let right_edge = x1 == rect.right;
    let mid_x0 = (x0 + i32::from(left_edge)) as usize;
    let mid_x1 = (x1 - i32::from(right_edge)).max(x0 + i32::from(left_edge)) as usize;
    for y in y0..y1 {
        let row = y as usize * stride;
        if y == rect.top || y == rect.bottom - 1 {
            for px in &mut pixels[row + x0 as usize..row + x1 as usize] {
                *px = blend_dib_fast(*px, r_ch, g_ch, b_ch, edge_a);
            }
        } else {
            if left_edge {
                let idx = row + x0 as usize;
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, edge_a);
            }
            for px in &mut pixels[row + mid_x0..row + mid_x1] {
                *px = blend_dib_fast(*px, r_ch, g_ch, b_ch, fill_a);
            }
            if right_edge && x1 - 1 > x0 {
                let idx = row + (x1 - 1) as usize;
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, edge_a);
            }
        }
    }
}

fn fill_rect_px(pixels: &mut [u32], width: i32, height: i32, rect: RECT, color: u32) {
    let x0 = rect.left.max(0);
    let y0 = rect.top.max(0);
    let x1 = rect.right.min(width);
    let y1 = rect.bottom.min(height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let dib = to_dib_pixel(color);
    let w = width as usize;
    for y in y0..y1 {
        let row = y as usize * w;
        pixels[row + x0 as usize..row + x1 as usize].fill(dib);
    }
}

#[inline(always)]
fn blend_round_px(
    dst: u32,
    dist: f32,
    fr: u32,
    fg: u32,
    fb: u32,
    border_info: Option<(u32, u32, u32, f32)>,
) -> u32 {
    let outer_cov = (0.5 - dist).clamp(0.0, 1.0);
    if outer_cov <= 0.0 {
        return dst;
    }
    let mut out = dst;
    if let Some((br, bg, bb, bt)) = border_info {
        let inner_cov = (0.5 - (dist + bt)).clamp(0.0, 1.0);
        if inner_cov > 0.0 {
            out = blend_dib_fast(out, fr, fg, fb, (inner_cov * 255.0 + 0.5) as u32);
        }
        let ring_cov = (outer_cov - inner_cov).max(0.0);
        if ring_cov > 0.0 {
            out = blend_dib_fast(out, br, bg, bb, (ring_cov * 255.0 + 0.5) as u32);
        }
    } else {
        out = blend_dib_fast(out, fr, fg, fb, (outer_cov * 255.0 + 0.5) as u32);
    }
    out
}

fn fill_round_rect_px(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    clip: Option<RECT>,
    rect: RECT,
    radius: f32,
    fill: u32,
    border: Option<(u32, f32)>,
) {
    let rw = (rect.right - rect.left) as f32;
    let rh = (rect.bottom - rect.top) as f32;
    if rw <= 0.0 || rh <= 0.0 {
        return;
    }
    let r = radius.min(rw * 0.5).min(rh * 0.5).max(0.0);
    let (bx0, by0, bx1, by1) = match clip {
        Some(c) => (
            rect.left.max(c.left).max(0),
            rect.top.max(c.top).max(0),
            rect.right.min(c.right).min(width),
            rect.bottom.min(c.bottom).min(height),
        ),
        None => (
            rect.left.max(0),
            rect.top.max(0),
            rect.right.min(width),
            rect.bottom.min(height),
        ),
    };
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let fr = fill & 0xff;
    let fg = (fill >> 8) & 0xff;
    let fb = (fill >> 16) & 0xff;
    let fill_dib = to_dib_pixel(fill);
    let border_info = border.map(|(c, t)| (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff, t));

    let border_t = border_info.map_or(0.0, |(_, _, _, t)| t);
    let inset = (r.ceil() + border_t.ceil()).max(0.0) as i32;
    let ix0 = (rect.left + inset).clamp(bx0, bx1);
    let ix1 = (rect.right - inset).clamp(ix0, bx1);
    let iy0 = (rect.top + inset).clamp(by0, by1);
    let iy1 = (rect.bottom - inset).clamp(iy0, by1);

    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let half_w = rw * 0.5 - r;
    let half_h = rh * 0.5 - r;
    let stride = width as usize;

    let paint_cap_row = |pixels: &mut [u32], y: i32| {
        let row = y as usize * stride;
        let dy = (y as f32 + 0.5 - cy).abs() - half_h;
        let dy_pos = dy > 0.0;
        let dy_sq = dy * dy;
        for x in bx0..ix0 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let dist = if dx > 0.0 && dy_pos {
                (dx * dx + dy_sq).sqrt() - r
            } else {
                dx.max(dy) - r
            };
            let idx = row + x as usize;
            pixels[idx] = blend_round_px(pixels[idx], dist, fr, fg, fb, border_info);
        }
        if ix0 < ix1 {
            let dist = dy - r;
            if dist <= -border_t - 0.5 {
                pixels[row + ix0 as usize..row + ix1 as usize].fill(fill_dib);
            } else if dist < 0.5 {
                for px in &mut pixels[row + ix0 as usize..row + ix1 as usize] {
                    *px = blend_round_px(*px, dist, fr, fg, fb, border_info);
                }
            }
        }
        for x in ix1..bx1 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let dist = if dx > 0.0 && dy_pos {
                (dx * dx + dy_sq).sqrt() - r
            } else {
                dx.max(dy) - r
            };
            let idx = row + x as usize;
            pixels[idx] = blend_round_px(pixels[idx], dist, fr, fg, fb, border_info);
        }
    };

    for y in by0..iy0 {
        paint_cap_row(pixels, y);
    }
    for y in iy0..iy1 {
        let row = y as usize * stride;
        for x in bx0..ix0 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let idx = row + x as usize;
            pixels[idx] = blend_round_px(pixels[idx], dx - r, fr, fg, fb, border_info);
        }
        if ix0 < ix1 {
            pixels[row + ix0 as usize..row + ix1 as usize].fill(fill_dib);
        }
        for x in ix1..bx1 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let idx = row + x as usize;
            pixels[idx] = blend_round_px(pixels[idx], dx - r, fr, fg, fb, border_info);
        }
    }
    for y in iy1..by1 {
        paint_cap_row(pixels, y);
    }
}

fn draw_resize_dots(pixels: &mut [u32], width: i32, height: i32, grip: RECT, dpi: u32) {
    let dot = scale(2, dpi).max(2);
    let step = scale(4, dpi).max(4);
    let color = rgb(116, 116, 124);
    let rx = grip.right - scale(5, dpi);
    let by = grip.bottom - scale(5, dpi);
    for row in 0..3 {
        for col in 0..=row {
            let x = rx - (row - col) * step;
            let y = by - col * step;
            fill_rect_px(
                pixels,
                width,
                height,
                RECT {
                    left: x - dot,
                    top: y - dot,
                    right: x,
                    bottom: y,
                },
                color,
            );
        }
    }
}

fn draw_run_text(
    dc: HDC,
    font: HFONT,
    font_h: i32,
    text: &str,
    x: i32,
    top: i32,
    line_h: i32,
    color: u32,
    wide_buf: &mut Vec<u16>,
) {
    if text.is_empty() {
        return;
    }
    wide_buf.clear();
    wide_buf.extend(text.encode_utf16());
    let y = top + (line_h - font_h) / 2;
    unsafe {
        let prev = SelectObject(dc, font);
        SetTextColor(dc, color);
        TextOutW(dc, x, y, wide_buf.as_ptr(), wide_buf.len() as i32);
        SelectObject(dc, prev);
    }
}

fn highlight_tint(paper: u32) -> (u32, u32, u32, f32) {
    let paper = paper & 0x00ff_ffff;
    let r = paper & 0xff;
    let g = (paper >> 8) & 0xff;
    let b = (paper >> 16) & 0xff;
    if is_dark(paper) {
        let close = (r as i32 - 80).abs() + (g as i32 - 70).abs() + (b as i32 - 48).abs() < 75;
        if close {
            (255, 255, 255, 0.22)
        } else {
            (245, 190, 68, 0.20)
        }
    } else {
        let close = (r as i32 - 230).abs() + (g as i32 - 145).abs() + (b as i32 - 10).abs() < 95;
        if close {
            (0, 0, 0, 0.18)
        } else {
            (230, 145, 10, 0.28)
        }
    }
}

fn tint_round_rect_px(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    clip: Option<RECT>,
    rect: RECT,
    radius: f32,
    r_ch: u32,
    g_ch: u32,
    b_ch: u32,
    alpha: f32,
) {
    let rw = (rect.right - rect.left) as f32;
    let rh = (rect.bottom - rect.top) as f32;
    if rw <= 0.0 || rh <= 0.0 || alpha <= 0.0 {
        return;
    }
    let a255 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a255 == 0 {
        return;
    }
    let r = radius.min(rw * 0.5).min(rh * 0.5).max(0.0);
    let (bx0, by0, bx1, by1) = match clip {
        Some(c) => (
            rect.left.max(c.left).max(0),
            rect.top.max(c.top).max(0),
            rect.right.min(c.right).min(width),
            rect.bottom.min(c.bottom).min(height),
        ),
        None => (
            rect.left.max(0),
            rect.top.max(0),
            rect.right.min(width),
            rect.bottom.min(height),
        ),
    };
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    let inset = (r.ceil() + 0.5) as i32;
    let ix0 = (rect.left + inset).clamp(bx0, bx1);
    let ix1 = (rect.right - inset).clamp(ix0, bx1);
    let iy0 = (rect.top + inset).clamp(by0, by1);
    let iy1 = (rect.bottom - inset).clamp(iy0, by1);

    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let half_w = rw * 0.5 - r;
    let half_h = rh * 0.5 - r;
    let stride = width as usize;

    let tint_cap_row = |pixels: &mut [u32], y: i32| {
        let row = y as usize * stride;
        let dy = (y as f32 + 0.5 - cy).abs() - half_h;
        let dy_pos = dy > 0.0;
        let dy_sq = dy * dy;
        for x in bx0..ix0 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let dist = if dx > 0.0 && dy_pos {
                (dx * dx + dy_sq).sqrt() - r
            } else {
                dx.max(dy) - r
            };
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = row + x as usize;
                let ca = (alpha * cov * 255.0 + 0.5) as u32;
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, ca);
            }
        }
        if ix0 < ix1 {
            let cov = (0.5 - (dy - r)).clamp(0.0, 1.0);
            if cov > 0.0 {
                let ca = if cov >= 1.0 {
                    a255
                } else {
                    (alpha * cov * 255.0 + 0.5) as u32
                };
                for px in &mut pixels[row + ix0 as usize..row + ix1 as usize] {
                    *px = blend_dib_fast(*px, r_ch, g_ch, b_ch, ca);
                }
            }
        }
        for x in ix1..bx1 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let dist = if dx > 0.0 && dy_pos {
                (dx * dx + dy_sq).sqrt() - r
            } else {
                dx.max(dy) - r
            };
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = row + x as usize;
                let ca = (alpha * cov * 255.0 + 0.5) as u32;
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, ca);
            }
        }
    };

    for y in by0..iy0 {
        tint_cap_row(pixels, y);
    }
    for y in iy0..iy1 {
        let row = y as usize * stride;
        for x in bx0..ix0 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let cov = (0.5 - (dx - r)).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = row + x as usize;
                let ca = if cov >= 1.0 {
                    a255
                } else {
                    (alpha * cov * 255.0 + 0.5) as u32
                };
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, ca);
            }
        }
        for px in &mut pixels[row + ix0 as usize..row + ix1 as usize] {
            *px = blend_dib_fast(*px, r_ch, g_ch, b_ch, a255);
        }
        for x in ix1..bx1 {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w;
            let cov = (0.5 - (dx - r)).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = row + x as usize;
                let ca = if cov >= 1.0 {
                    a255
                } else {
                    (alpha * cov * 255.0 + 0.5) as u32
                };
                pixels[idx] = blend_dib_fast(pixels[idx], r_ch, g_ch, b_ch, ca);
            }
        }
    }
    for y in iy1..by1 {
        tint_cap_row(pixels, y);
    }
}

pub fn extract_preview(text: &str, preview_lines: u8) -> String {
    if preview_lines == 0 {
        return String::new();
    }
    let max_chars = usize::from(preview_lines) * 200;
    extract_preview_with_limit(text, max_chars)
}

fn extract_preview_with_limit(text: &str, max_chars: usize) -> String {
    let start = tags::body_start(text);
    let body = text.get(start..).unwrap_or("");
    let max_raw_bytes = (max_chars * 8).max(1024);
    let limit = body
        .char_indices()
        .take_while(|&(idx, _)| idx < max_raw_bytes)
        .last()
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let sample = &body[..limit];

    let mut out = String::new();
    let mut char_count = 0usize;
    for line in sample.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.trim_start_matches('#').trim_start();
        let cleaned = if cleaned.is_empty() { trimmed } else { cleaned };
        for word in cleaned.split_whitespace() {
            if !out.is_empty() {
                if char_count >= max_chars {
                    return out;
                }
                out.push(' ');
                char_count += 1;
            }
            out.push_str(word);
            char_count += word.chars().count();
        }
        if char_count >= max_chars {
            break;
        }
    }
    out
}

fn format_timestamp(modified: SystemTime, now: SystemTime) -> String {
    if let Ok(elapsed) = now.duration_since(modified) {
        let secs = elapsed.as_secs();
        if secs < 60 {
            return "Just now".to_owned();
        }
        if secs < 3600 {
            return format!("{}m ago", secs / 60);
        }
        if secs < 86_400 {
            return format!("{}h ago", secs / 3600);
        }
    }
    let Some((year, month, day)) = local_ymd(modified) else {
        return String::new();
    };
    let cur_year = local_ymd(now).map(|(y, _, _)| y);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon = MONTHS.get(month.saturating_sub(1) as usize).unwrap_or(&"");
    if cur_year == Some(year) {
        format!("{mon} {day}")
    } else {
        format!("{mon} {day}, {year}")
    }
}

fn local_ymd(time: SystemTime) -> Option<(i64, u32, u32)> {
    let unix_secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let ticks = (unix_secs + 11_644_473_600) * 10_000_000;
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME::default();
    if unsafe { FileTimeToLocalFileTime(&utc, &mut local) } == 0 {
        return None;
    }
    let local_ticks = (u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime);
    let local_unix = (local_ticks / 10_000_000) as i64 - 11_644_473_600;
    let days = local_unix.div_euclid(86_400);
    Some(civil_from_days(days))
}

// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[derive(Clone, Copy)]
struct SettingsOptions {
    resistant: bool,
    normal_taskbar: bool,
    preview_lines: u8,
}

struct Form {
    initial: String,
    label: String,
    options: Option<SettingsOptions>,
    result: Option<(String, SettingsOptions)>,
    done: bool,
}

#[derive(Default)]
struct FormVisuals {
    buffer: BackBuffer,
    fonts: ManagerFonts,
    brushes: Brushes,
    input_rect: RECT,
    preview_input_rect: RECT,
    footer_top: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonTone {
    Primary,
    Secondary,
    Danger,
}

struct StyledButton {
    orig: WNDPROCFunction,
    tone: ButtonTone,
    bg_around: u32,
    hover: bool,
    tracking: bool,
    buffer: BackBuffer,
    font: ControlFont,
}

struct StyledCheckbox {
    orig: WNDPROCFunction,
    bg_around: u32,
    hover: bool,
    tracking: bool,
    buffer: BackBuffer,
    font: ControlFont,
    icons: Icons,
}

struct StyledEdit {
    orig: WNDPROCFunction,
}

fn subclass_button(hwnd: HWND, tone: ButtonTone, bg_around: u32) {
    if hwnd.is_null() {
        return;
    }
    let weight = match tone {
        ButtonTone::Primary | ButtonTone::Danger => 600,
        ButtonTone::Secondary => 400,
    };
    unsafe {
        let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if orig == 0 {
            return;
        }
        let state = Box::new(RefCell::new(StyledButton {
            orig: std::mem::transmute::<isize, WNDPROCFunction>(orig),
            tone,
            bg_around,
            hover: false,
            tracking: false,
            buffer: BackBuffer::default(),
            font: ControlFont::new(weight),
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, styled_button_proc as *const () as isize);
    }
}

unsafe extern "system" fn styled_button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<StyledButton>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let orig = unsafe { (*ptr).borrow().orig };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_SETCURSOR => {
            if (lp as u16) as u32 == HTCLIENT {
                let cursor = if unsafe { IsWindowEnabled(hwnd) } != 0 {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), cursor));
                }
                return 1;
            }
        }
        WM_MOUSEMOVE => {
            let need_paint = {
                let mut state = unsafe { (*ptr).borrow_mut() };
                if !state.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        TrackMouseEvent(&mut tme);
                    }
                    state.tracking = true;
                }
                if !state.hover {
                    state.hover = true;
                    true
                } else {
                    false
                }
            };
            if need_paint {
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_MOUSELEAVE => {
            {
                let mut state = unsafe { (*ptr).borrow_mut() };
                state.tracking = false;
                state.hover = false;
            }
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_ENABLE | WM_SETFOCUS | WM_KILLFOCUS | BM_SETSTATE | BM_SETSTYLE | WM_SETTEXT
        | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CAPTURECHANGED | WM_KEYDOWN | WM_KEYUP => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            unsafe {
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
            }
            return res;
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let target = unsafe { BeginPaint(hwnd, &mut paint) };
            if !target.is_null() {
                let rect = client_rect(hwnd);
                let width = rect.right;
                let height = rect.bottom;
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let enabled = unsafe { IsWindowEnabled(hwnd) } != 0;
                let btn_state = unsafe { SendMessageW(hwnd, BM_GETSTATE, 0, 0) } as u32;
                let pressed = (btn_state & BST_PUSHED) != 0;
                let focused =
                    unsafe { GetFocus() == hwnd } || (btn_state & BST_FOCUS) != 0;
                let label = text(hwnd);

                let mut state = unsafe { (*ptr).borrow_mut() };
                let hover = state.hover;
                let tone = state.tone;
                let bg_around = state.bg_around;
                let font = state.font.get(dpi);
                if let Some(dc) = state.buffer.begin(target, width, height) {
                    let (fill, border, text_color) = if !enabled {
                        (rgb(42, 42, 47), rgb(56, 56, 62), TEXT_DIM)
                    } else {
                        match tone {
                            ButtonTone::Primary => (
                                if pressed {
                                    ACCENT_PRESS
                                } else if hover {
                                    ACCENT_HOVER
                                } else {
                                    ACCENT_BG
                                },
                                if focused {
                                    rgb(154, 200, 255)
                                } else {
                                    ACCENT_BORDER
                                },
                                rgb(255, 255, 255),
                            ),
                            ButtonTone::Danger => (
                                if pressed {
                                    DANGER_PRESS
                                } else if hover {
                                    DANGER_HOVER
                                } else {
                                    DANGER_BG
                                },
                                if focused {
                                    rgb(252, 168, 172)
                                } else {
                                    DANGER_BORDER
                                },
                                rgb(255, 255, 255),
                            ),
                            ButtonTone::Secondary => (
                                if pressed {
                                    BTN_PRESS
                                } else if hover {
                                    BTN_HOVER
                                } else {
                                    BTN_BG
                                },
                                if focused { SEARCH_FOCUS } else { BTN_BORDER },
                                TEXT_PRIMARY,
                            ),
                        }
                    };
                    let pixels = state.buffer.pixels();
                    fill_rect_px(pixels, width, height, rect, bg_around);
                    let border_width = if focused { 1.5 } else { 1.0 };
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        None,
                        RECT {
                            left: 0,
                            top: 0,
                            right: width,
                            bottom: height,
                        },
                        scale(5, dpi) as f32,
                        fill,
                        Some((border, border_width)),
                    );
                    let saved = unsafe { SaveDC(dc) };
                    unsafe {
                        SetBkMode(dc, TRANSPARENT as i32);
                    }
                    draw_text(
                        dc,
                        font,
                        &label,
                        rect,
                        text_color,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                    unsafe {
                        RestoreDC(dc, saved);
                    }
                    state.buffer.end(target, width, height);
                }
                unsafe {
                    EndPaint(hwnd, &paint);
                }
            }
            return 0;
        }
        WM_NCDESTROY => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            return res;
        }
        _ => (),
    }
    unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) }
}

fn subclass_checkbox(hwnd: HWND, bg_around: u32) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if orig == 0 {
            return;
        }
        let state = Box::new(RefCell::new(StyledCheckbox {
            orig: std::mem::transmute::<isize, WNDPROCFunction>(orig),
            bg_around,
            hover: false,
            tracking: false,
            buffer: BackBuffer::default(),
            font: ControlFont::new(400),
            icons: Icons::default(),
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        SetWindowLongPtrW(
            hwnd,
            GWLP_WNDPROC,
            styled_checkbox_proc as *const () as isize,
        );
    }
}

unsafe extern "system" fn styled_checkbox_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<StyledCheckbox>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let orig = unsafe { (*ptr).borrow().orig };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_SETCURSOR => {
            if (lp as u16) as u32 == HTCLIENT {
                let cursor = if unsafe { IsWindowEnabled(hwnd) } != 0 {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), cursor));
                }
                return 1;
            }
        }
        WM_MOUSEMOVE => {
            let need_paint = {
                let mut state = unsafe { (*ptr).borrow_mut() };
                if !state.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        TrackMouseEvent(&mut tme);
                    }
                    state.tracking = true;
                }
                if !state.hover {
                    state.hover = true;
                    true
                } else {
                    false
                }
            };
            if need_paint {
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_MOUSELEAVE => {
            {
                let mut state = unsafe { (*ptr).borrow_mut() };
                state.tracking = false;
                state.hover = false;
            }
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        BM_SETCHECK | WM_ENABLE | WM_SETFOCUS | WM_KILLFOCUS | WM_LBUTTONDOWN | WM_LBUTTONUP
        | WM_CAPTURECHANGED | WM_KEYDOWN | WM_KEYUP => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            unsafe {
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
            }
            return res;
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let target = unsafe { BeginPaint(hwnd, &mut paint) };
            if !target.is_null() {
                let rect = client_rect(hwnd);
                let width = rect.right;
                let height = rect.bottom;
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let s = |v| scale(v, dpi);
                let enabled = unsafe { IsWindowEnabled(hwnd) } != 0;
                let checked = unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) } == 1;
                let btn_state = unsafe { SendMessageW(hwnd, BM_GETSTATE, 0, 0) } as u32;
                let focused =
                    unsafe { GetFocus() == hwnd } || (btn_state & BST_FOCUS) != 0;
                let label = text(hwnd);

                let mut state = unsafe { (*ptr).borrow_mut() };
                let hover = state.hover && enabled;
                let bg_around = state.bg_around;
                let font = state.font.get(dpi);
                if let Some(dc) = state.buffer.begin(target, width, height) {
                    let box_sz = s(18);
                    let box_top = (height - box_sz) / 2;
                    let box_rect = RECT {
                        left: s(2),
                        top: box_top,
                        right: s(2) + box_sz,
                        bottom: box_top + box_sz,
                    };
                    let (box_fill, box_border, border_w) = if !enabled {
                        if checked {
                            (rgb(66, 70, 82), rgb(84, 88, 100), 1.0)
                        } else {
                            (rgb(34, 34, 38), rgb(64, 64, 70), 1.0)
                        }
                    } else if checked {
                        (
                            if hover { ACCENT_HOVER } else { ACCENT_BG },
                            if focused {
                                rgb(154, 200, 255)
                            } else {
                                ACCENT_BORDER
                            },
                            if focused { 1.5 } else { 1.0 },
                        )
                    } else {
                        (
                            if hover { rgb(48, 48, 54) } else { SEARCH_BG },
                            if focused {
                                SEARCH_FOCUS
                            } else if hover {
                                rgb(174, 174, 184)
                            } else {
                                rgb(126, 126, 136)
                            },
                            if focused { 1.5 } else { 1.0 },
                        )
                    };

                    let pixels = state.buffer.pixels();
                    fill_rect_px(pixels, width, height, rect, bg_around);
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        None,
                        box_rect,
                        s(4) as f32,
                        box_fill,
                        Some((box_border, border_w)),
                    );

                    let saved = unsafe { SaveDC(dc) };
                    unsafe {
                        SetBkMode(dc, TRANSPARENT as i32);
                    }
                    if checked {
                        let check_color = if enabled {
                            rgb(255, 255, 255)
                        } else {
                            rgb(174, 178, 188)
                        };
                        state
                            .icons
                            .draw(dc, '\u{E73E}', box_rect, 11, dpi, check_color);
                    }
                    draw_text(
                        dc,
                        font,
                        &label,
                        RECT {
                            left: box_rect.right + s(10),
                            top: 0,
                            right: width,
                            bottom: height,
                        },
                        if enabled { TEXT_PRIMARY } else { TEXT_DIM },
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    unsafe {
                        RestoreDC(dc, saved);
                    }
                    state.buffer.end(target, width, height);
                }
                unsafe {
                    EndPaint(hwnd, &paint);
                }
            }
            return 0;
        }
        WM_NCDESTROY => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            return res;
        }
        _ => (),
    }
    unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) }
}

fn subclass_form_edit(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if orig == 0 {
            return;
        }
        let state = Box::new(StyledEdit {
            orig: std::mem::transmute::<isize, WNDPROCFunction>(orig),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, form_edit_proc as *const () as isize);
    }
}

unsafe extern "system" fn form_edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut StyledEdit;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let orig = unsafe { (*ptr).orig };
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            let parent = unsafe { GetParent(hwnd) };
            if !parent.is_null() {
                if let Some(vis) = form_visuals(parent) {
                    let rect = {
                        let vis = vis.borrow();
                        if unsafe { GetDlgCtrlID(hwnd) } == PREVIEW_LINES as i32 {
                            vis.preview_input_rect
                        } else {
                            vis.input_rect
                        }
                    };
                    unsafe {
                        InvalidateRect(parent, &rect, 0);
                    }
                }
            }
            return res;
        }
        WM_KEYDOWN => {
            if wp as u16 == b'A' as u16 && unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0 {
                unsafe {
                    SendMessageW(hwnd, EM_SETSEL, 0, -1);
                }
                return 0;
            }
            let parent = unsafe { GetParent(hwnd) };
            if !parent.is_null() && unsafe { GetDlgCtrlID(hwnd) } == PREVIEW_LINES as i32 {
                if wp as u16 == VK_UP {
                    step_preview_lines(parent, 1);
                    return 0;
                }
                if wp as u16 == VK_DOWN {
                    step_preview_lines(parent, -1);
                    return 0;
                }
            }
        }
        WM_CHAR if matches!(wp as u16, 1 | 13 | 27) => {
            return 0;
        }
        WM_NCDESTROY => {
            let res = unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            return res;
        }
        _ => (),
    }
    unsafe { CallWindowProcW(Some(orig), hwnd, msg, wp, lp) }
}

fn form(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    options: Option<SettingsOptions>,
) -> Option<(String, SettingsOptions)> {
    enable_dark_menus();
    let mut state = Box::new(RefCell::new(Form {
        initial: initial.to_owned(),
        label: label.to_owned(),
        options,
        result: None,
        done: false,
    }));
    let (client_w, client_h) = if options.is_some() {
        (SETTINGS_DIALOG_W, SETTINGS_DIALOG_H)
    } else {
        (400, 154)
    };
    let hwnd = create_dialog_window(
        FORM,
        title,
        owner,
        client_w,
        client_h,
        (&mut *state as *mut RefCell<Form>).cast(),
    );
    if hwnd.is_null() {
        error(owner, last_error());
        return None;
    }
    unsafe {
        EnableWindow(owner, 0);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let edit = item(hwnd, VALUE);
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, 0, -1);
        let mut message = MSG::default();
        while !state.borrow().done {
            let code = GetMessageW(&mut message, null_mut(), 0, 0);
            if code <= 0 {
                if code == 0 {
                    PostQuitMessage(message.wParam as i32);
                }
                break;
            }
            if message.message == WM_KEYDOWN && IsChild(hwnd, message.hwnd) != 0 {
                let key = message.wParam as u16;
                if key == 27 {
                    SendMessageW(hwnd, WM_COMMAND, IDCANCEL as WPARAM, 0);
                    continue;
                }
                if key == 13 {
                    let id = GetDlgCtrlID(message.hwnd);
                    let is_button = id == BROWSE as i32
                        || id == PREVIEW_MINUS as i32
                        || id == PREVIEW_PLUS as i32
                        || id == IDCANCEL;
                    if !is_button {
                        SendMessageW(hwnd, WM_COMMAND, IDOK as WPARAM, 0);
                        continue;
                    }
                }
            }
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        if IsWindow(owner) != 0 && IsWindowVisible(owner) != 0 {
            SetForegroundWindow(owner);
        }
    }
    state.borrow_mut().result.take()
}

pub fn settings(owner: HWND) {
    let Some((root, resistant, normal_taskbar, preview_lines)) = with_app(|app| {
        (
            app.store.root.clone(),
            app.store.resistant,
            app.store.normal_taskbar,
            app.store.preview_lines,
        )
    }) else {
        return;
    };
    let Some((value, options)) = form(
        owner,
        "tackmd settings",
        "Note storage location",
        &root.to_string_lossy(),
        Some(SettingsOptions {
            resistant,
            normal_taskbar,
            preview_lines,
        }),
    ) else {
        return;
    };
    if let Some(Err(err)) = with_app(|app| {
        app.configure(
            PathBuf::from(value.trim()),
            options.resistant,
            options.normal_taskbar,
            options.preview_lines,
        )
    }) {
        error(owner, err);
        return;
    }
    if let Some(manager) = with_app(|app| app.manager).filter(|h| !h.is_null()) {
        refresh(manager, None);
    }
}

fn form_visuals(hwnd: HWND) -> Option<&'static RefCell<FormVisuals>> {
    let ptr = unsafe { GetPropW(hwnd, FORM_VISUALS_PROP) } as *const RefCell<FormVisuals>;
    unsafe { ptr.as_ref() }
}

fn apply_form_font(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let Some(vis) = form_visuals(hwnd) else {
        return;
    };
    let (ui_font, label_font) = {
        let mut vis = vis.borrow_mut();
        vis.fonts.ensure(dpi);
        (vis.fonts.ui, vis.fonts.ui_semibold)
    };
    unsafe {
        let mut child = GetWindow(hwnd, GW_CHILD);
        while !child.is_null() {
            let id = GetDlgCtrlID(child);
            let font = if id == LABEL as i32 {
                label_font
            } else {
                ui_font
            };
            SendMessageW(child, WM_SETFONT, font as WPARAM, 1);
            child = GetWindow(child, GW_HWNDNEXT);
        }
    }
}

fn dpi_change(hwnd: HWND, lp: LPARAM) {
    let rect = unsafe { &*(lp as *const RECT) };
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    apply_form_font(hwnd);
}

unsafe extern "system" fn form_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let params = unsafe { (*(lp as *const CREATESTRUCTW)).lpCreateParams };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
            }
            return 1;
        }
        WM_CREATE => {
            let visuals = Box::new(RefCell::new(FormVisuals::default()));
            unsafe {
                SetPropW(hwnd, FORM_VISUALS_PROP, Box::into_raw(visuals) as HANDLE);
            }
            if let Some((initial, label, options)) = form_state(hwnd).map(|s| {
                let s = s.borrow();
                (s.initial.clone(), s.label.clone(), s.options)
            }) {
                child(hwnd, w!("STATIC"), &label, 0x80, 0, LABEL);
                let edit = child(
                    hwnd,
                    w!("EDIT"),
                    &initial,
                    ES_AUTOHSCROLL as u32 | WS_TABSTOP,
                    0,
                    VALUE,
                );
                subclass_form_edit(edit);
                if let Some(options) = options {
                    let browse_btn = button(hwnd, "Browse\u{2026}", BROWSE, 0);
                    let check = button(
                        hwnd,
                        "Keep normal windows visible on Show Desktop",
                        CHECK,
                        BS_AUTOCHECKBOX as u32,
                    );
                    let taskbar = button(
                        hwnd,
                        "Show taskbar icon in normal window mode",
                        TASKBAR_CHECK,
                        BS_AUTOCHECKBOX as u32,
                    );
                    let preview_label = format!(
                        "Max preview lines allowed in manager (0\u{2013}{})",
                        storage::MAX_PREVIEW_LINES
                    );
                    child(hwnd, w!("STATIC"), &preview_label, 0x80, 0, PREVIEW_LABEL);
                    let minus_btn = button(hwnd, "\u{2212}", PREVIEW_MINUS, 0);
                    let preview_edit = child(
                        hwnd,
                        w!("EDIT"),
                        &options.preview_lines.to_string(),
                        ES_CENTER as u32 | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32 | WS_TABSTOP,
                        0,
                        PREVIEW_LINES,
                    );
                    subclass_form_edit(preview_edit);
                    let plus_btn = button(hwnd, "+", PREVIEW_PLUS, 0);
                    subclass_checkbox(check, BG_DIALOG);
                    subclass_checkbox(taskbar, BG_DIALOG);
                    subclass_button(browse_btn, ButtonTone::Secondary, BG_DIALOG);
                    subclass_button(minus_btn, ButtonTone::Secondary, BG_DIALOG);
                    subclass_button(plus_btn, ButtonTone::Secondary, BG_DIALOG);
                    unsafe {
                        SendMessageW(taskbar, BM_SETCHECK, usize::from(options.normal_taskbar), 0);
                    }
                    sync_settings_checks(hwnd, options.resistant, options.normal_taskbar);
                    sync_preview_buttons(hwnd, options.preview_lines);
                }
                let ok_label = if options.is_some() { "Save" } else { "OK" };
                let ok_btn = button(hwnd, ok_label, IDOK as u16, BS_DEFPUSHBUTTON as u32);
                let cancel_btn = button(hwnd, "Cancel", IDCANCEL as u16, 0);
                subclass_button(ok_btn, ButtonTone::Primary, BG_FOOTER);
                subclass_button(cancel_btn, ButtonTone::Secondary, BG_FOOTER);
            }
            apply_form_font(hwnd);
            form_layout(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let target = unsafe { BeginPaint(hwnd, &mut paint) };
            if !target.is_null() {
                let rect = client_rect(hwnd);
                let width = rect.right;
                let height = rect.bottom;
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let edit_focused = unsafe { GetFocus() == item(hwnd, VALUE) };
                let preview_edit = item(hwnd, PREVIEW_LINES);
                let preview_focused =
                    !preview_edit.is_null() && unsafe { GetFocus() == preview_edit };
                if let Some(vis) = form_visuals(hwnd) {
                    let mut vis = vis.borrow_mut();
                    let input_rect = vis.input_rect;
                    let preview_input_rect = vis.preview_input_rect;
                    let footer_top = vis.footer_top;
                    if let Some(_dc) = vis.buffer.begin(target, width, height) {
                        let pixels = vis.buffer.pixels();
                        fill_rect_px(
                            pixels,
                            width,
                            height,
                            RECT {
                                left: 0,
                                top: 0,
                                right: width,
                                bottom: footer_top.max(0),
                            },
                            BG_DIALOG,
                        );
                        fill_rect_px(
                            pixels,
                            width,
                            height,
                            RECT {
                                left: 0,
                                top: (footer_top - 1).max(0),
                                right: width,
                                bottom: footer_top.max(0),
                            },
                            BORDER_SUBTLE,
                        );
                        fill_rect_px(
                            pixels,
                            width,
                            height,
                            RECT {
                                left: 0,
                                top: footer_top.max(0),
                                right: width,
                                bottom: height,
                            },
                            BG_FOOTER,
                        );
                        for (box_rect, focused) in [
                            (input_rect, edit_focused),
                            (preview_input_rect, preview_focused),
                        ] {
                            if box_rect.right > box_rect.left && box_rect.bottom > box_rect.top {
                                let (border_color, border_w) = if focused {
                                    (SEARCH_FOCUS, 1.5)
                                } else {
                                    (SEARCH_BORDER, 1.0)
                                };
                                fill_round_rect_px(
                                    pixels,
                                    width,
                                    height,
                                    None,
                                    box_rect,
                                    scale(5, dpi) as f32,
                                    SEARCH_BG,
                                    Some((border_color, border_w)),
                                );
                            }
                        }
                        vis.buffer.end(target, width, height);
                    }
                }
                unsafe {
                    EndPaint(hwnd, &paint);
                }
            }
            return 0;
        }
        WM_CTLCOLORSTATIC => {
            let dc = wp as HDC;
            unsafe {
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, TEXT_PRIMARY);
                SetBkColor(dc, BG_DIALOG);
            }
            if let Some(vis) = form_visuals(hwnd) {
                return vis.borrow_mut().brushes.brush(BG_DIALOG) as LRESULT;
            }
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            unsafe {
                SetTextColor(dc, TEXT_PRIMARY);
                SetBkColor(dc, SEARCH_BG);
            }
            if let Some(vis) = form_visuals(hwnd) {
                return vis.borrow_mut().brushes.brush(SEARCH_BG) as LRESULT;
            }
        }
        WM_COMMAND => {
            if let Some(state) = form_state(hwnd) {
                match wp as u16 {
                    value if value == IDOK as u16 => {
                        let preview_edit = item(hwnd, PREVIEW_LINES);
                        let preview_lines = if !preview_edit.is_null() {
                            match parse_preview_lines_input(&text(preview_edit)) {
                                Ok(lines) => lines,
                                Err(msg) => {
                                    error(hwnd, msg);
                                    unsafe {
                                        SetFocus(preview_edit);
                                        SendMessageW(preview_edit, EM_SETSEL, 0, -1);
                                    }
                                    return 0;
                                }
                            }
                        } else {
                            storage::DEFAULT_PREVIEW_LINES
                        };
                        let value = text(item(hwnd, VALUE));
                        let normal_taskbar =
                            unsafe { SendMessageW(item(hwnd, TASKBAR_CHECK), BM_GETCHECK, 0, 0) }
                                == 1;
                        let resistant = !normal_taskbar
                            || unsafe { SendMessageW(item(hwnd, CHECK), BM_GETCHECK, 0, 0) } == 1;
                        let mut state = state.borrow_mut();
                        state.result = Some((
                            value,
                            SettingsOptions {
                                resistant,
                                normal_taskbar,
                                preview_lines,
                            },
                        ));
                        state.done = true;
                    }
                    value if value == IDCANCEL as u16 => state.borrow_mut().done = true,
                    CHECK if (wp >> 16) as u16 == BN_CLICKED as u16 => {
                        let checked =
                            unsafe { SendMessageW(item(hwnd, CHECK), BM_GETCHECK, 0, 0) } == 1;
                        if let Some(options) = &mut state.borrow_mut().options {
                            options.resistant = checked;
                        }
                    }
                    TASKBAR_CHECK if (wp >> 16) as u16 == BN_CLICKED as u16 => {
                        let normal_taskbar =
                            unsafe { SendMessageW(item(hwnd, TASKBAR_CHECK), BM_GETCHECK, 0, 0) }
                                == 1;
                        let resistant = {
                            let mut state = state.borrow_mut();
                            if let Some(options) = &mut state.options {
                                options.normal_taskbar = normal_taskbar;
                                options.resistant
                            } else {
                                true
                            }
                        };
                        sync_settings_checks(hwnd, resistant, normal_taskbar);
                    }
                    PREVIEW_MINUS if (wp >> 16) as u16 == BN_CLICKED as u16 => {
                        step_preview_lines(hwnd, -1);
                    }
                    PREVIEW_PLUS if (wp >> 16) as u16 == BN_CLICKED as u16 => {
                        step_preview_lines(hwnd, 1);
                    }
                    PREVIEW_LINES if (wp >> 16) as u16 == EN_CHANGE as u16 => {
                        if let Ok(lines) =
                            parse_preview_lines_input(&text(item(hwnd, PREVIEW_LINES)))
                        {
                            if let Some(options) = &mut state.borrow_mut().options {
                                options.preview_lines = lines;
                            }
                            sync_preview_buttons(hwnd, lines);
                        }
                    }
                    BROWSE => {
                        if let Some(path) = browse(
                            hwnd,
                            Path::new(&text(item(hwnd, VALUE))),
                            "Choose a location for note storage",
                        ) {
                            set_text(item(hwnd, VALUE), &path.to_string_lossy());
                        }
                    }
                    _ => (),
                }
            }
            return 0;
        }
        WM_CLOSE => {
            if let Some(state) = form_state(hwnd) {
                state.borrow_mut().done = true;
            }
            return 0;
        }
        WM_DPICHANGED => {
            dpi_change(hwnd, lp);
            form_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return 0;
        }
        WM_NCDESTROY => {
            let ptr = unsafe { RemovePropW(hwnd, FORM_VISUALS_PROP) } as *mut RefCell<FormVisuals>;
            if !ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
        }
        _ => (),
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn sync_settings_checks(hwnd: HWND, resistant: bool, normal_taskbar: bool) {
    let check = item(hwnd, CHECK);
    if check.is_null() {
        return;
    }
    unsafe {
        SendMessageW(
            check,
            BM_SETCHECK,
            usize::from(resistant || !normal_taskbar),
            0,
        );
        EnableWindow(check, i32::from(normal_taskbar));
    }
}

fn parse_preview_lines_input(raw: &str) -> Result<u8, String> {
    let parsed = raw
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|&n| n <= u32::from(storage::MAX_PREVIEW_LINES));
    parsed.map(|n| n as u8).ok_or_else(|| {
        format!(
            "Enter a preview line count from 0 to {}.",
            storage::MAX_PREVIEW_LINES
        )
    })
}

fn sync_preview_buttons(hwnd: HWND, preview_lines: u8) {
    let minus = item(hwnd, PREVIEW_MINUS);
    let plus = item(hwnd, PREVIEW_PLUS);
    let edit = item(hwnd, PREVIEW_LINES);
    if minus.is_null() || plus.is_null() {
        return;
    }
    let can_minus = preview_lines > 0;
    let can_plus = preview_lines < storage::MAX_PREVIEW_LINES;
    unsafe {
        let focused = GetFocus();
        if ((!can_minus && focused == minus) || (!can_plus && focused == plus))
            && !edit.is_null()
        {
            SetFocus(edit);
        }
        EnableWindow(minus, i32::from(can_minus));
        EnableWindow(plus, i32::from(can_plus));
    }
}

fn step_preview_lines(hwnd: HWND, delta: i32) {
    let edit = item(hwnd, PREVIEW_LINES);
    if edit.is_null() {
        return;
    }
    let fallback = form_state(hwnd)
        .and_then(|s| s.borrow().options.map(|o| i32::from(o.preview_lines)))
        .unwrap_or(i32::from(storage::DEFAULT_PREVIEW_LINES));
    let current = text(edit).trim().parse::<i32>().unwrap_or(fallback);
    let next = (current + delta).clamp(0, i32::from(storage::MAX_PREVIEW_LINES)) as u8;
    if let Some(state) = form_state(hwnd) {
        if let Some(options) = &mut state.borrow_mut().options {
            options.preview_lines = next;
        }
    }
    let label = next.to_string();
    set_text(edit, &label);
    let len = label.len() as isize;
    unsafe {
        SendMessageW(edit, EM_SETSEL, len as WPARAM, len as LPARAM);
    }
    sync_preview_buttons(hwnd, next);
}

fn form_state(hwnd: HWND) -> Option<&'static RefCell<Form>> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Form>;
    unsafe { ptr.as_ref() }
}

fn form_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |value| scale(value, dpi);
    let ui_font = form_visuals(hwnd)
        .map(|vis| {
            let mut vis = vis.borrow_mut();
            vis.fonts.ensure(dpi);
            vis.fonts.ui
        })
        .unwrap_or(null_mut());
    let rect = client_rect(hwnd);
    let settings = !item(hwnd, BROWSE).is_null();
    let pad_x = s(20);
    let top = s(18);
    let footer_h = s(56);
    let footer_top = (rect.bottom - footer_h).max(0);
    let btn_w = s(84);
    let btn_h = s(32);
    let input_h = s(32);
    let input_top = top + s(26);
    let input_right = if settings {
        rect.right - pad_x - btn_w - s(8)
    } else {
        rect.right - pad_x
    };
    let input_rect = RECT {
        left: pad_x,
        top: input_top,
        right: input_right.max(pad_x + s(60)),
        bottom: input_top + input_h,
    };

    let stepper_btn_w = s(30);
    let stepper_edit_w = s(52);
    let stepper_gap = s(6);
    let stepper_total_w = stepper_btn_w * 2 + stepper_edit_w + stepper_gap * 2;
    let row_y = input_rect.bottom + s(86);
    let stepper_left = rect.right - pad_x - stepper_total_w;
    let preview_input_rect = if settings {
        RECT {
            left: stepper_left + stepper_btn_w + stepper_gap,
            top: row_y,
            right: stepper_left + stepper_btn_w + stepper_gap + stepper_edit_w,
            bottom: row_y + input_h,
        }
    } else {
        RECT::default()
    };

    if let Some(vis) = form_visuals(hwnd) {
        let mut vis = vis.borrow_mut();
        vis.input_rect = input_rect;
        vis.preview_input_rect = preview_input_rect;
        vis.footer_top = footer_top;
    }

    let (value_top, value_h) = centered_edit_bounds(input_rect, ui_font, dpi);
    move_control(hwnd, LABEL, pad_x, top, rect.right - pad_x * 2, s(20));
    move_control(
        hwnd,
        VALUE,
        input_rect.left + s(10),
        value_top,
        input_rect.right - input_rect.left - s(20),
        value_h,
    );
    if settings {
        move_control(
            hwnd,
            BROWSE,
            rect.right - pad_x - btn_w,
            input_rect.top,
            btn_w,
            input_h,
        );
        move_control(
            hwnd,
            CHECK,
            pad_x,
            input_rect.bottom + s(16),
            rect.right - pad_x * 2,
            s(26),
        );
        move_control(
            hwnd,
            TASKBAR_CHECK,
            pad_x,
            input_rect.bottom + s(46),
            rect.right - pad_x * 2,
            s(26),
        );
        move_control(
            hwnd,
            PREVIEW_LABEL,
            pad_x,
            row_y + s(6),
            (stepper_left - pad_x - s(12)).max(0),
            s(20),
        );
        move_control(
            hwnd,
            PREVIEW_MINUS,
            stepper_left,
            row_y,
            stepper_btn_w,
            input_h,
        );
        let (preview_top, preview_h) = centered_edit_bounds(preview_input_rect, ui_font, dpi);
        move_control(
            hwnd,
            PREVIEW_LINES,
            preview_input_rect.left + s(6),
            preview_top,
            stepper_edit_w - s(12),
            preview_h,
        );
        move_control(
            hwnd,
            PREVIEW_PLUS,
            preview_input_rect.right + stepper_gap,
            row_y,
            stepper_btn_w,
            input_h,
        );
    }
    let btn_y = footer_top + (footer_h - btn_h) / 2;
    move_control(
        hwnd,
        IDOK as u16,
        rect.right - pad_x - btn_w * 2 - s(8),
        btn_y,
        btn_w,
        btn_h,
    );
    move_control(
        hwnd,
        IDCANCEL as u16,
        rect.right - pad_x - btn_w,
        btn_y,
        btn_w,
        btn_h,
    );
}

struct PromptDialog {
    message: String,
    detail: Option<String>,
    confirm_label: Option<String>,
    destructive: bool,
    glyph: char,
    glyph_color: u32,
    confirmed: bool,
    done: bool,
    buffer: BackBuffer,
    fonts: ManagerFonts,
    icons: Icons,
}

fn confirm_dialog(
    owner: HWND,
    title: &str,
    message: &str,
    detail: Option<&str>,
    confirm_label: &str,
    destructive: bool,
) -> bool {
    run_prompt_dialog(
        owner,
        title,
        message,
        detail,
        Some(confirm_label),
        destructive,
        if destructive { '\u{E74D}' } else { '\u{E7BA}' },
        if destructive {
            rgb(242, 118, 122)
        } else {
            rgb(246, 198, 92)
        },
    )
}

fn error(owner: HWND, err: impl std::fmt::Display) {
    let text = err.to_string();
    if owner.is_null() || unsafe { IsWindow(owner) } == 0 {
        crate::win::error(owner, text);
        return;
    }
    let _ = run_prompt_dialog(
        owner,
        "tackmd",
        &text,
        None,
        None,
        false,
        '\u{EA39}',
        rgb(242, 118, 122),
    );
}

fn run_prompt_dialog(
    owner: HWND,
    title: &str,
    message: &str,
    detail: Option<&str>,
    confirm_label: Option<&str>,
    destructive: bool,
    glyph: char,
    glyph_color: u32,
) -> bool {
    enable_dark_menus();
    let client_w = 420;
    let extra_lines = (message.len() / 46) as i32;
    let client_h = (if detail.is_some() { 164 } else { 142 } + extra_lines * 18).min(280);
    let mut state = Box::new(RefCell::new(PromptDialog {
        message: message.to_owned(),
        detail: detail.map(str::to_owned),
        confirm_label: confirm_label.map(str::to_owned),
        destructive,
        glyph,
        glyph_color,
        confirmed: false,
        done: false,
        buffer: BackBuffer::default(),
        fonts: ManagerFonts::default(),
        icons: Icons::default(),
    }));
    let hwnd = create_dialog_window(
        PROMPT,
        title,
        owner,
        client_w,
        client_h,
        (&mut *state as *mut RefCell<PromptDialog>).cast(),
    );
    if hwnd.is_null() {
        crate::win::error(owner, message);
        return false;
    }
    unsafe {
        EnableWindow(owner, 0);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let focus_id = if confirm_label.is_some() && destructive {
            IDCANCEL as u16
        } else if confirm_label.is_some() {
            IDYES as u16
        } else {
            IDOK as u16
        };
        let focus_ctrl = item(hwnd, focus_id);
        if !focus_ctrl.is_null() {
            SetFocus(focus_ctrl);
        }
        let mut msg = MSG::default();
        while !state.borrow().done {
            let code = GetMessageW(&mut msg, null_mut(), 0, 0);
            if code <= 0 {
                if code == 0 {
                    PostQuitMessage(msg.wParam as i32);
                }
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam as u16 == 27 {
                SendMessageW(hwnd, WM_COMMAND, IDCANCEL as WPARAM, 0);
                continue;
            }
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        if IsWindow(owner) != 0 && IsWindowVisible(owner) != 0 {
            SetForegroundWindow(owner);
        }
    }
    let confirmed = state.borrow().confirmed;
    confirmed
}

fn prompt_state(hwnd: HWND) -> Option<&'static RefCell<PromptDialog>> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PromptDialog>;
    unsafe { ptr.as_ref() }
}

fn prompt_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |v| scale(v, dpi);
    let rect = client_rect(hwnd);
    let pad_x = s(20);
    let footer_h = s(56);
    let footer_top = (rect.bottom - footer_h).max(0);
    let btn_w = s(88);
    let btn_h = s(32);
    let btn_y = footer_top + (footer_h - btn_h) / 2;

    if !item(hwnd, IDYES as u16).is_null() {
        move_control(
            hwnd,
            IDYES as u16,
            rect.right - pad_x - btn_w * 2 - s(8),
            btn_y,
            btn_w,
            btn_h,
        );
        move_control(
            hwnd,
            IDCANCEL as u16,
            rect.right - pad_x - btn_w,
            btn_y,
            btn_w,
            btn_h,
        );
    } else {
        move_control(
            hwnd,
            IDOK as u16,
            rect.right - pad_x - btn_w,
            btn_y,
            btn_w,
            btn_h,
        );
    }
}

unsafe extern "system" fn prompt_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let params = unsafe { (*(lp as *const CREATESTRUCTW)).lpCreateParams };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
            }
            return 1;
        }
        WM_CREATE => {
            if let Some(state) = prompt_state(hwnd) {
                let state = state.borrow();
                if let Some(confirm_label) = &state.confirm_label {
                    let yes_btn = button(
                        hwnd,
                        confirm_label,
                        IDYES as u16,
                        if state.destructive {
                            0
                        } else {
                            BS_DEFPUSHBUTTON as u32
                        },
                    );
                    let cancel_btn = button(
                        hwnd,
                        "Cancel",
                        IDCANCEL as u16,
                        if state.destructive {
                            BS_DEFPUSHBUTTON as u32
                        } else {
                            0
                        },
                    );
                    subclass_button(
                        yes_btn,
                        if state.destructive {
                            ButtonTone::Danger
                        } else {
                            ButtonTone::Primary
                        },
                        BG_FOOTER,
                    );
                    subclass_button(cancel_btn, ButtonTone::Secondary, BG_FOOTER);
                } else {
                    let ok_btn = button(hwnd, "OK", IDOK as u16, BS_DEFPUSHBUTTON as u32);
                    subclass_button(ok_btn, ButtonTone::Primary, BG_FOOTER);
                }
            }
            prompt_layout(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let target = unsafe { BeginPaint(hwnd, &mut paint) };
            if !target.is_null() {
                if let Some(state) = prompt_state(hwnd) {
                    let mut state = state.borrow_mut();
                    render_prompt_dialog(&mut state, target, hwnd);
                }
                unsafe {
                    EndPaint(hwnd, &paint);
                }
            }
            return 0;
        }
        WM_COMMAND => {
            if let Some(state) = prompt_state(hwnd) {
                let id = wp as u16;
                if id == IDYES as u16 || id == IDOK as u16 {
                    let mut state = state.borrow_mut();
                    state.confirmed = true;
                    state.done = true;
                } else if id == IDCANCEL as u16 {
                    state.borrow_mut().done = true;
                }
            }
            return 0;
        }
        WM_CLOSE => {
            if let Some(state) = prompt_state(hwnd) {
                state.borrow_mut().done = true;
            }
            return 0;
        }
        WM_DPICHANGED => {
            dpi_change(hwnd, lp);
            prompt_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return 0;
        }
        _ => (),
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn render_prompt_dialog(state: &mut PromptDialog, target: HDC, hwnd: HWND) {
    let rect = client_rect(hwnd);
    let width = rect.right;
    let height = rect.bottom;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |v| scale(v, dpi);
    state.fonts.ensure(dpi);
    let Some(dc) = state.buffer.begin(target, width, height) else {
        return;
    };
    let footer_h = s(56);
    let footer_top = (height - footer_h).max(0);
    {
        let pixels = state.buffer.pixels();
        fill_rect_px(
            pixels,
            width,
            height,
            RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: footer_top,
            },
            BG_DIALOG,
        );
        fill_rect_px(
            pixels,
            width,
            height,
            RECT {
                left: 0,
                top: (footer_top - 1).max(0),
                right: width,
                bottom: footer_top,
            },
            BORDER_SUBTLE,
        );
        fill_rect_px(
            pixels,
            width,
            height,
            RECT {
                left: 0,
                top: footer_top,
                right: width,
                bottom: height,
            },
            BG_FOOTER,
        );
        let badge_rect = RECT {
            left: s(20),
            top: s(20),
            right: s(56),
            bottom: s(56),
        };
        fill_round_rect_px(
            pixels,
            width,
            height,
            None,
            badge_rect,
            s(8) as f32,
            mix_color(BG_DIALOG, state.glyph_color, 28),
            None,
        );
    }

    let saved = unsafe { SaveDC(dc) };
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
    }
    let badge_rect = RECT {
        left: s(20),
        top: s(20),
        right: s(56),
        bottom: s(56),
    };
    state
        .icons
        .draw(dc, state.glyph, badge_rect, 18, dpi, state.glyph_color);

    let text_left = s(70);
    let text_right = (width - s(20)).max(text_left + s(40));
    let msg_bottom = if state.detail.is_some() {
        s(62)
    } else {
        footer_top - s(14)
    };
    draw_text(
        dc,
        state.fonts.ui_semibold,
        &state.message,
        RECT {
            left: text_left,
            top: s(20),
            right: text_right,
            bottom: msg_bottom,
        },
        TEXT_PRIMARY,
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if let Some(detail) = &state.detail {
        draw_text(
            dc,
            state.fonts.small,
            detail,
            RECT {
                left: text_left,
                top: s(64),
                right: text_right,
                bottom: footer_top - s(10),
            },
            TEXT_MUTED,
            DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    unsafe {
        RestoreDC(dc, saved);
    }
    state.buffer.end(target, width, height);
}

#[repr(C)]
struct UnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct FileDialogVtbl {
    base: UnknownVtbl,
    show: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    set_file_types: *const c_void,
    set_file_type_index: *const c_void,
    get_file_type_index: *const c_void,
    advise: *const c_void,
    unadvise: *const c_void,
    set_options: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    set_default_folder: *const c_void,
    set_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    get_folder: *const c_void,
    get_current_selection: *const c_void,
    set_file_name: *const c_void,
    get_file_name: *const c_void,
    set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    set_ok_button_label: *const c_void,
    set_file_name_label: *const c_void,
    get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct ShellItemVtbl {
    base: UnknownVtbl,
    bind_to_handler: *const c_void,
    get_parent: *const c_void,
    get_display_name: unsafe extern "system" fn(*mut c_void, i32, *mut *mut u16) -> HRESULT,
}

struct ComPtr(*mut c_void);

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = *(self.0 as *const *const UnknownVtbl);
                ((*vtbl).release)(self.0);
            }
        }
    }
}

struct ComScope(bool);

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

const IID_IFILEOPENDIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const IID_ISHELLITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);

fn browse(owner: HWND, initial: &Path, label: &str) -> Option<PathBuf> {
    unsafe {
        let init_hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let _com = ComScope(init_hr == S_OK || init_hr == S_FALSE);

        let mut raw_dialog: *mut c_void = null_mut();
        if CoCreateInstance(
            &FileOpenDialog,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILEOPENDIALOG,
            &mut raw_dialog,
        ) < 0
            || raw_dialog.is_null()
        {
            return None;
        }
        let dialog = ComPtr(raw_dialog);
        let vtbl = *(dialog.0 as *const *const FileDialogVtbl);

        let mut opts = 0u32;
        let _ = ((*vtbl).get_options)(dialog.0, &mut opts);
        let _ = ((*vtbl).set_options)(
            dialog.0,
            opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        );

        let title = wide(label);
        let _ = ((*vtbl).set_title)(dialog.0, title.as_ptr());

        let seed = if initial.is_dir() {
            Some(initial)
        } else {
            initial.parent().filter(|p| p.is_dir())
        };
        if let Some(dir) = seed {
            let dir_w = wide(dir);
            let mut raw_folder: *mut c_void = null_mut();
            if SHCreateItemFromParsingName(dir_w.as_ptr(), null_mut(), &IID_ISHELLITEM, &mut raw_folder)
                >= 0
                && !raw_folder.is_null()
            {
                let folder = ComPtr(raw_folder);
                let _ = ((*vtbl).set_folder)(dialog.0, folder.0);
            }
        }

        if ((*vtbl).show)(dialog.0, owner) < 0 {
            return None;
        }

        let mut raw_item: *mut c_void = null_mut();
        if ((*vtbl).get_result)(dialog.0, &mut raw_item) < 0 || raw_item.is_null() {
            return None;
        }
        let item = ComPtr(raw_item);
        let item_vtbl = *(item.0 as *const *const ShellItemVtbl);

        let mut raw_path: *mut u16 = null_mut();
        if ((*item_vtbl).get_display_name)(item.0, SIGDN_FILESYSPATH, &mut raw_path) < 0
            || raw_path.is_null()
        {
            return None;
        }
        let mut len = 0usize;
        while *raw_path.add(len) != 0 {
            len += 1;
        }
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(
            raw_path, len,
        )));
        CoTaskMemFree(raw_path.cast());
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

    #[test]
    fn extract_preview_skips_frontmatter_and_headings() {
        let text = "---\nx: 1\ny: 2\ntags: #work #important\n---\n\n# Quick Heading\n\nFirst line of body\nsecond line here";
        assert_eq!(
            extract_preview(text, storage::DEFAULT_PREVIEW_LINES),
            "Quick Heading First line of body second line here"
        );
    }

    #[test]
    fn format_timestamp_handles_relative_and_dates() {
        let now = UNIX_EPOCH + Duration::from_secs(1_760_000_000);
        assert_eq!(
            format_timestamp(now - Duration::from_secs(20), now),
            "Just now"
        );
        assert_eq!(
            format_timestamp(now - Duration::from_secs(125), now),
            "2m ago"
        );
        assert_eq!(
            format_timestamp(now - Duration::from_secs(3700), now),
            "1h ago"
        );
        let older = format_timestamp(now - Duration::from_secs(86_400 * 3), now);
        assert!(!older.is_empty() && !older.contains("ago"));
    }

    #[test]
    fn manager_layout_and_render_smoke() {
        let mut state = Manager::default();
        state.notes = vec![
            NoteEntry {
                path: PathBuf::from("Test note.md"),
                title: "Test note".to_owned(),
                tags: vec!["work".to_owned(), "important".to_owned()],
                color: rgb(252, 217, 102),
                open: true,
                pinned: true,
                preview: "Quick reminder to check the build specs and upload the latest build to staging.".to_owned(),
                folded: search::build_folded_from_parts(
                    "Test note",
                    "Quick reminder to check the build specs and upload the latest build to staging.",
                ),
                live_rev: None,
                modified: None,
                timestamp: "2m ago".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("saddo sad.md"),
                title: "saddo sad".to_owned(),
                tags: vec!["scratchpad".to_owned()],
                color: rgb(146, 206, 250),
                open: false,
                pinned: false,
                preview: "Refining the backend parser logic. Need to test with edge cases.".to_owned(),
                folded: search::build_folded_from_parts(
                    "saddo sad",
                    "Refining the backend parser logic. Need to test with edge cases.",
                ),
                live_rev: None,
                modified: None,
                timestamp: "1h ago".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("you are him.md"),
                title: "you are him".to_owned(),
                tags: vec!["work".to_owned(), "urgent".to_owned()],
                color: rgb(252, 134, 132),
                open: false,
                pinned: false,
                preview: "Review feedback from the dev lead and prepare the sprint demo.".to_owned(),
                folded: search::build_folded_from_parts(
                    "you are him",
                    "Review feedback from the dev lead and prepare the sprint demo.",
                ),
                live_rev: None,
                modified: None,
                timestamp: "Oct 12".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("Grocery list.md"),
                title: "Grocery list".to_owned(),
                tags: Vec::new(),
                color: rgb(164, 240, 146),
                open: false,
                pinned: false,
                preview: "Milk, Bread, Eggs, Coffee, Fruit, Olive Oil".to_owned(),
                folded: search::build_folded_from_parts(
                    "Grocery list",
                    "Milk, Bread, Eggs, Coffee, Fruit, Olive Oil",
                ),
                live_rev: None,
                modified: None,
                timestamp: "Oct 11".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("ideas!.md"),
                title: "ideas!".to_owned(),
                tags: Vec::new(),
                color: rgb(252, 196, 128),
                open: false,
                pinned: false,
                preview: "UI grid layouts, tag colors, GDI rendering optimizations and smooth scrolling".to_owned(),
                folded: search::build_folded_from_parts(
                    "ideas!",
                    "UI grid layouts, tag colors, GDI rendering optimizations and smooth scrolling",
                ),
                live_rev: None,
                modified: None,
                timestamp: "Oct 10".to_owned(),
            },
        ];
        state.tag_rows = vec![
            TagRow {
                filter: TagFilter::All,
                label: "All notes".to_owned(),
                count: 5,
                total_count: 5,
            },
            TagRow {
                filter: TagFilter::Tag("work".to_owned()),
                label: "work".to_owned(),
                count: 2,
                total_count: 2,
            },
            TagRow {
                filter: TagFilter::Tag("urgent".to_owned()),
                label: "urgent".to_owned(),
                count: 1,
                total_count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("important".to_owned()),
                label: "important".to_owned(),
                count: 1,
                total_count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("todo".to_owned()),
                label: "todo".to_owned(),
                count: 1,
                total_count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("scratchpad".to_owned()),
                label: "scratchpad".to_owned(),
                count: 0,
                total_count: 0,
            },
            TagRow {
                filter: TagFilter::Untagged,
                label: "untagged".to_owned(),
                count: 2,
                total_count: 2,
            },
        ];
        state.visible = (0..5).collect();

        let (w, h, dpi) = (860, 600, 96);
        let search_rect = recompute_layout_for(&mut state, w, h, dpi);
        assert!(search_rect.right > search_rect.left);
        assert_eq!(state.layout.grid_cols, 2);
        assert_eq!(state.layout.cards.len(), 5);

        let screen = unsafe { GetDC(null_mut()) };
        render_manager(&mut state, screen, w, h, dpi, false, false);
        unsafe {
            ReleaseDC(null_mut(), screen);
        }
        assert_eq!(state.buffer.pixels().len(), (w * h) as usize);

        if let Ok(path) = std::env::var("TACKMD_DUMP_PREVIEW") {
            let pixels = state.buffer.pixels();
            let row_bytes = (w * 4) as u32;
            let img_bytes = row_bytes * h as u32;
            let file_size = 54 + img_bytes;
            let mut bmp = Vec::with_capacity(file_size as usize);
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&file_size.to_le_bytes());
            bmp.extend_from_slice(&[0u8; 4]);
            bmp.extend_from_slice(&54u32.to_le_bytes());
            bmp.extend_from_slice(&40u32.to_le_bytes());
            bmp.extend_from_slice(&w.to_le_bytes());
            bmp.extend_from_slice(&(-h).to_le_bytes());
            bmp.extend_from_slice(&1u16.to_le_bytes());
            bmp.extend_from_slice(&32u16.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&img_bytes.to_le_bytes());
            bmp.extend_from_slice(&[0u8; 16]);
            for &px in pixels.iter() {
                bmp.extend_from_slice(&px.to_le_bytes());
            }
            fs::write(path, bmp).unwrap();
        }
    }

    #[test]
    fn disabling_taskbar_icon_checks_and_grays_out_keep_visible() {
        let class = w!("tackmd.FormTest");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let spec = WNDCLASSW {
            lpfnWndProc: Some(form_proc),
            hInstance: hinstance,
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&spec);
        }
        let mut state = Box::new(RefCell::new(Form {
            initial: "C:\\Notes".to_owned(),
            label: "Note storage location".to_owned(),
            options: Some(SettingsOptions {
                resistant: false,
                normal_taskbar: false,
                preview_lines: storage::DEFAULT_PREVIEW_LINES,
            }),
            result: None,
            done: false,
        }));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class,
                w!("Settings"),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                0,
                0,
                SETTINGS_DIALOG_W,
                SETTINGS_DIALOG_H,
                null_mut(),
                null_mut(),
                hinstance,
                (&mut *state as *mut RefCell<Form>).cast(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe {
            let check = item(hwnd, CHECK);
            let taskbar = item(hwnd, TASKBAR_CHECK);
            assert_eq!(SendMessageW(taskbar, BM_GETCHECK, 0, 0), 0);
            assert_eq!(SendMessageW(check, BM_GETCHECK, 0, 0), 1);
            assert_eq!(IsWindowEnabled(check), 0);

            SendMessageW(taskbar, BM_SETCHECK, 1, 0);
            SendMessageW(
                hwnd,
                WM_COMMAND,
                usize::from(TASKBAR_CHECK) | (usize::from(BN_CLICKED as u16) << 16),
                taskbar as LPARAM,
            );
            assert_eq!(IsWindowEnabled(check), 1);
            assert_eq!(SendMessageW(check, BM_GETCHECK, 0, 0), 0);

            SendMessageW(taskbar, BM_SETCHECK, 0, 0);
            SendMessageW(
                hwnd,
                WM_COMMAND,
                usize::from(TASKBAR_CHECK) | (usize::from(BN_CLICKED as u16) << 16),
                taskbar as LPARAM,
            );
            assert_eq!(IsWindowEnabled(check), 0);
            assert_eq!(SendMessageW(check, BM_GETCHECK, 0, 0), 1);

            DestroyWindow(hwnd);
            UnregisterClassW(class, hinstance);
        }
    }

    #[test]
    fn modern_dialogs_layout_and_paint_smoke() {
        register().ok();
        let hinstance = unsafe { GetModuleHandleW(null()) };

        let mut form_state_box = Box::new(RefCell::new(Form {
            initial: "C:\\Notes".to_owned(),
            label: "Note storage location".to_owned(),
            options: Some(SettingsOptions {
                resistant: true,
                normal_taskbar: true,
                preview_lines: storage::DEFAULT_PREVIEW_LINES,
            }),
            result: None,
            done: false,
        }));
        let form_hwnd = create_dialog_window(
            FORM,
            "tackmd settings",
            null_mut(),
            SETTINGS_DIALOG_W,
            SETTINGS_DIALOG_H,
            (&mut *form_state_box as *mut RefCell<Form>).cast(),
        );
        assert!(!form_hwnd.is_null());
        let vis = form_visuals(form_hwnd).expect("form visuals should exist");
        {
            let vis = vis.borrow();
            assert!(vis.input_rect.right > vis.input_rect.left);
            assert!(vis.preview_input_rect.right > vis.preview_input_rect.left);
            assert!(vis.footer_top > vis.preview_input_rect.bottom);
        }
        unsafe {
            InvalidateRect(form_hwnd, null(), 0);
            UpdateWindow(form_hwnd);
            let mut child_hwnd = GetWindow(form_hwnd, GW_CHILD);
            while !child_hwnd.is_null() {
                InvalidateRect(child_hwnd, null(), 0);
                UpdateWindow(child_hwnd);
                child_hwnd = GetWindow(child_hwnd, GW_HWNDNEXT);
            }
            DestroyWindow(form_hwnd);
        }

        let mut prompt_state_box = Box::new(RefCell::new(PromptDialog {
            message: "Delete 'Test note.md'?".to_owned(),
            detail: Some("This permanently removes the file from disk.".to_owned()),
            confirm_label: Some("Delete".to_owned()),
            destructive: true,
            glyph: '\u{E74D}',
            glyph_color: rgb(242, 118, 122),
            confirmed: false,
            done: false,
            buffer: BackBuffer::default(),
            fonts: ManagerFonts::default(),
            icons: Icons::default(),
        }));
        let prompt_hwnd = create_dialog_window(
            PROMPT,
            "Delete note",
            null_mut(),
            420,
            164,
            (&mut *prompt_state_box as *mut RefCell<PromptDialog>).cast(),
        );
        assert!(!prompt_hwnd.is_null());
        unsafe {
            assert_ne!(item(prompt_hwnd, IDYES as u16), null_mut());
            assert_ne!(item(prompt_hwnd, IDCANCEL as u16), null_mut());
            InvalidateRect(prompt_hwnd, null(), 0);
            UpdateWindow(prompt_hwnd);
            DestroyWindow(prompt_hwnd);
            let _ = UnregisterClassW(MANAGER, hinstance);
            let _ = UnregisterClassW(FORM, hinstance);
            let _ = UnregisterClassW(PROMPT, hinstance);
        }
    }

    #[test]
    fn sort_visible_orders_recent_name_and_open_first() {
        let t1 = UNIX_EPOCH + Duration::from_secs(1_760_000_100);
        let t2 = UNIX_EPOCH + Duration::from_secs(1_760_000_200);
        let t3 = UNIX_EPOCH + Duration::from_secs(1_760_000_300);
        let mut state = Manager::default();
        state.notes = vec![
            NoteEntry {
                path: PathBuf::from("Beta.md"),
                title: "Beta".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: true,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t1),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("alpha.md"),
                title: "alpha".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t3),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("Gamma.md"),
                title: "Gamma".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: true,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t2),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("Delta.md"),
                title: "Delta".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t2),
                timestamp: String::new(),
            },
        ];
        state.visible = vec![0, 1, 2, 3];

        fn titles(s: &Manager) -> Vec<&str> {
            s.visible.iter().map(|&i| s.notes[i].title.as_str()).collect()
        }

        state.sort = SortOrder::Recent;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["alpha", "Delta", "Gamma", "Beta"]);

        state.sort = SortOrder::NameAsc;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["alpha", "Beta", "Delta", "Gamma"]);

        state.sort = SortOrder::NameDesc;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Gamma", "Delta", "Beta", "alpha"]);

        state.sort = SortOrder::OpenFirst;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Gamma", "Beta", "alpha", "Delta"]);
    }

    #[test]
    fn sort_visible_groups_pinned_notes_at_start_preserving_sort_order() {
        let t1 = UNIX_EPOCH + Duration::from_secs(1_760_000_100);
        let t2 = UNIX_EPOCH + Duration::from_secs(1_760_000_200);
        let t3 = UNIX_EPOCH + Duration::from_secs(1_760_000_300);
        let t4 = UNIX_EPOCH + Duration::from_secs(1_760_000_400);
        let mut state = Manager::default();
        state.notes = vec![
            NoteEntry {
                path: PathBuf::from("Zeta.md"),
                title: "Zeta".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: true,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t1),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("Alpha.md"),
                title: "Alpha".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: true,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t4),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("Beta.md"),
                title: "Beta".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: true,
                pinned: true,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t2),
                timestamp: String::new(),
            },
            NoteEntry {
                path: PathBuf::from("Gamma.md"),
                title: "Gamma".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: Some(t3),
                timestamp: String::new(),
            },
        ];
        state.visible = vec![0, 1, 2, 3];

        fn titles(s: &Manager) -> Vec<&str> {
            s.visible.iter().map(|&i| s.notes[i].title.as_str()).collect()
        }

        // Pinned notes (Beta, Zeta) are grouped at start; within pinned & unpinned, Recent applies.
        state.sort = SortOrder::Recent;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Beta", "Zeta", "Alpha", "Gamma"]);

        // Within pinned & unpinned, NameAsc applies.
        state.sort = SortOrder::NameAsc;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Beta", "Zeta", "Alpha", "Gamma"]);

        // Within pinned & unpinned, NameDesc applies.
        state.sort = SortOrder::NameDesc;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Zeta", "Beta", "Gamma", "Alpha"]);

        // Within pinned & unpinned, OpenFirst applies (even though Alpha is open, closed pinned Zeta stays ahead of Alpha).
        state.sort = SortOrder::OpenFirst;
        sort_visible(&mut state);
        assert_eq!(titles(&state), vec!["Beta", "Zeta", "Alpha", "Gamma"]);
    }

    #[test]
    fn manager_window_always_has_taskbar_styles() {
        let class = w!("tackmd.ManagerTaskbarTest");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let spec = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(manager_proc),
            hInstance: hinstance,
            hIcon: unsafe { LoadIconW(hinstance, crate::win::APP_ICON) },
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            assert_ne!(RegisterClassW(&spec), 0);
        }
        let hwnd = create_manager_window(class);
        assert!(!hwnd.is_null());
        unsafe {
            assert!(GetWindow(hwnd, GW_OWNER).is_null());
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_APPWINDOW, 0);
            assert_eq!(ex & WS_EX_TOOLWINDOW, 0);
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_ne!(style & WS_MINIMIZEBOX, 0);
            DestroyWindow(hwnd);
            UnregisterClassW(class, hinstance);
        }
    }

    #[test]
    fn card_height_scales_with_preview_lines_and_dpi() {
        assert_eq!(card_height(0, 96), 72);
        assert_eq!(card_height(1, 96), 99);
        assert_eq!(card_height(2, 96), 118);
        assert_eq!(card_height(4, 96), 156);

        for dpi in [96, 120, 144, 168, 192] {
            for lines in [1, 2, 5, 10, 20, storage::MAX_PREVIEW_LINES] {
                let h = card_height(lines, dpi);
                let avail = h - scale(66, dpi) - scale(8, dpi);
                assert!(
                    avail >= i32::from(lines) * scale(19, dpi),
                    "preview rect clipped at dpi={dpi}, lines={lines}"
                );
            }
        }
    }

    #[test]
    fn plan_preview_lines_wraps_words_and_long_tokens_up_to_limit() {
        let fixed_width = |s: &str| s.chars().count() as i32 * 10;

        assert!(plan_preview_lines("alpha beta", 100, 0, 5, fixed_width).is_empty());

        assert_eq!(
            plan_preview_lines("alpha beta gamma", 100, 1, 1, fixed_width),
            vec![PreviewSegment {
                text: "alpha beta gamma",
                ellipsis: true,
            }]
        );

        assert_eq!(
            plan_preview_lines("alpha beta gamma delta epsilon", 100, 3, 3, fixed_width),
            vec![
                PreviewSegment {
                    text: "alpha beta",
                    ellipsis: false,
                },
                PreviewSegment {
                    text: "gamma",
                    ellipsis: false,
                },
                PreviewSegment {
                    text: "delta epsilon",
                    ellipsis: true,
                },
            ]
        );

        // Text shorter than configured max_lines uses only the lines it needs.
        assert_eq!(
            plan_preview_lines("alpha beta gamma", 120, 4, 4, fixed_width),
            vec![
                PreviewSegment {
                    text: "alpha beta",
                    ellipsis: false,
                },
                PreviewSegment {
                    text: "gamma",
                    ellipsis: false,
                },
            ]
        );

        // Single unbroken multi-byte token wraps cleanly across character boundaries.
        assert_eq!(
            plan_preview_lines("áéíóúñçxyz rest", 40, 3, 3, fixed_width),
            vec![
                PreviewSegment {
                    text: "áéíó",
                    ellipsis: false,
                },
                PreviewSegment {
                    text: "úñçx",
                    ellipsis: false,
                },
                PreviewSegment {
                    text: "yz rest",
                    ellipsis: true,
                },
            ]
        );
    }

    #[test]
    fn extract_preview_for_lines_scales_capacity_with_line_count() {
        let long_body = (0..300)
            .map(|i| format!("word{i:03}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(extract_preview(&long_body, 0).is_empty());
        let small = extract_preview(&long_body, 1);
        let large = extract_preview(&long_body, 10);
        assert!(small.chars().count() <= 210);
        assert!(large.chars().count() >= 2000);
        assert!(large.chars().count() > small.chars().count());
    }

    #[test]
    fn search_matches_whole_body_independent_of_preview_and_excludes_metadata() {
        let mut raw = String::from("---\nx: 1\ny: 2\nopacity: 90\ntags: #work\n---\n\n");
        for i in 0..400 {
            raw.push_str(&format!("filler{i:03} "));
        }
        raw.push_str("\nNeedleDeepInBody\n![alt text](.assets/secret-url.png)");

        let note = build_note_entry(
            PathBuf::from("Deep.md"),
            &raw,
            storage::State::default(),
            false,
            None,
            None,
            0,
            UNIX_EPOCH,
        );
        assert!(note.preview.is_empty());
        assert!(search::matches_note(&note.folded, &search::parse_query("needledeepinbody")));
        assert!(search::matches_note(
            &note.folded,
            &search::parse_query("filler399 needledeepinbody")
        ));
        assert!(search::matches_note(&note.folded, &search::parse_query("\"alt text\"")));
        // Frontmatter, tags metadata, and image URLs are excluded.
        assert!(!search::matches_note(&note.folded, &search::parse_query("opacity")));
        assert!(!search::matches_note(&note.folded, &search::parse_query("#work")));
        assert!(!search::matches_note(&note.folded, &search::parse_query("secret-url")));
        assert!(!search::matches_note(&note.folded, &search::parse_query("tag:work")));
    }

    #[test]
    fn search_updates_live_sidebar_counts_scope_total_and_card_heights() {
        let mut state = Manager::default();
        let raw_a = "---\ntags: #work\n---\n\nStraße planning\n\nSecond line about graph performance.";
        let raw_b = "---\ntags: #personal\n---\n\nBody without query word";
        let raw_c = "Tags: #work\nJust plain ﬁle notes on graph\nand great design.";
        let raw_d = "Untagged note about graph and draft ideas";
        state.notes = vec![
            build_note_entry(
                PathBuf::from("Alpha.md"),
                raw_a,
                storage::State { pinned: true, ..Default::default() },
                false,
                None,
                None,
                2,
                UNIX_EPOCH,
            ),
            build_note_entry(
                PathBuf::from("Graph Title.md"),
                raw_b,
                storage::State::default(),
                false,
                None,
                None,
                2,
                UNIX_EPOCH,
            ),
            build_note_entry(
                PathBuf::from("Gamma.md"),
                raw_c,
                storage::State::default(),
                false,
                None,
                None,
                2,
                UNIX_EPOCH,
            ),
            build_note_entry(
                PathBuf::from("Delta.md"),
                raw_d,
                storage::State::default(),
                false,
                None,
                None,
                2,
                UNIX_EPOCH,
            ),
        ];
        state.tag_rows = vec![
            TagRow {
                filter: TagFilter::All,
                label: "All notes".to_owned(),
                count: 4,
                total_count: 4,
            },
            TagRow {
                filter: TagFilter::Tag("work".to_owned()),
                label: "work".to_owned(),
                count: 2,
                total_count: 2,
            },
            TagRow {
                filter: TagFilter::Tag("personal".to_owned()),
                label: "personal".to_owned(),
                count: 1,
                total_count: 1,
            },
            TagRow {
                filter: TagFilter::Untagged,
                label: "untagged".to_owned(),
                count: 1,
                total_count: 1,
            },
        ];

        // Filter to #work sidebar scope and query `graph -draft`:
        // - Alpha (#work) matches in body
        // - Graph Title (#personal) matches ONLY in title (stays in sidebar count for #personal = 1!)
        // - Gamma (#work) matches in body
        // - Delta (untagged) is excluded by `-draft` (sidebar untagged count = 0!)
        state.active_tag = TagFilter::Tag("work".to_owned());
        state.query_text = "graph -draft".to_owned();
        apply_filter(&mut state);

        assert_eq!(state.scope_total, 2);
        assert_eq!(state.visible, vec![0, 2]);
        assert_eq!(state.tag_rows[0].count, 3); // All notes matching query
        assert_eq!(state.tag_rows[1].count, 2); // #work
        assert_eq!(state.tag_rows[2].count, 1); // #personal (updated even while #work is active)
        assert_eq!(state.tag_rows[3].count, 0); // untagged -> 0 (dimmed)
        assert_eq!(state.tag_rows[3].total_count, 1);

        // Switching to #personal shows title-only match with compact card height; body match is taller.
        state.active_tag = TagFilter::All;
        state.query_text = "graph".to_owned();
        apply_filter(&mut state);
        recompute_layout_for(&mut state, 860, 600, 96);

        let body_match_h = state.layout.cards[0].rect.bottom - state.layout.cards[0].rect.top;
        let title_only_vis = state
            .visible
            .iter()
            .position(|&i| state.notes[i].title == "Graph Title")
            .unwrap();
        let title_only_card = &state.layout.cards[title_only_vis];
        let title_only_h = title_only_card.rect.bottom - title_only_card.rect.top;
        assert_eq!(title_only_h, card_height(0, 96));
        assert!(body_match_h > title_only_h);

        let raw_map: BTreeMap<PathBuf, String> = [
            (PathBuf::from("Alpha.md"), raw_a.to_owned()),
            (PathBuf::from("Graph Title.md"), raw_b.to_owned()),
            (PathBuf::from("Gamma.md"), raw_c.to_owned()),
            (PathBuf::from("Delta.md"), raw_d.to_owned()),
        ]
        .into_iter()
        .collect();

        let screen = unsafe { GetDC(null_mut()) };
        render_manager_with_loader(
            &mut state,
            screen,
            860,
            600,
            RECT { left: 0, top: 0, right: 860, bottom: 600 },
            96,
            true,
            true,
            &mut |note| raw_map.get(&note.path).cloned(),
        );
        assert_eq!(state.buffer.pixels().len(), 860 * 600);

        // Empty state render smoke check
        state.query_text = "nonexistent-needle".to_owned();
        apply_filter(&mut state);
        assert!(state.visible.is_empty());
        recompute_layout_for(&mut state, 860, 600, 96);
        render_manager_with_loader(
            &mut state,
            screen,
            860,
            600,
            RECT { left: 0, top: 0, right: 860, bottom: 600 },
            96,
            true,
            true,
            &mut |note| raw_map.get(&note.path).cloned(),
        );
        unsafe {
            ReleaseDC(null_mut(), screen);
        }
        assert_eq!(state.buffer.pixels().len(), 860 * 600);
    }

    #[test]
    fn search_footer_empty_state_mtime_cache_and_pastel_highlights() {
        assert_eq!(
            format_footer_status(3, 12, 1, true),
            "3 of 12 Notes | Selected: 1"
        );
        assert_eq!(
            format_footer_status(0, 1, 0, true),
            "0 of 1 Note | Selected: 0"
        );
        assert_eq!(
            format_footer_status(5, 5, 2, false),
            "5 Notes | Selected: 2"
        );
        assert_eq!(
            format_empty_state(false, &search::parse_query("  graph  ")),
            "No notes match 'graph'"
        );

        // Verify mtime-gated disk reuse skips unchanged files and reloads when mtime changes.
        let dir = std::env::temp_dir().join(format!("tackmd-search-mtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file_rel = PathBuf::from("Note.md");
        let file_full = dir.join(&file_rel);
        fs::write(&file_full, "Initial body").unwrap();
        let t1 = UNIX_EPOCH + Duration::from_secs(1_760_000_100);
        let initial = build_note_entry(
            file_rel.clone(),
            "Initial body",
            storage::State::default(),
            false,
            None,
            Some(t1),
            2,
            UNIX_EPOCH,
        );
        let mut cache = BTreeMap::from([(file_rel.clone(), initial)]);
        // Overwrite content on disk WITHOUT changing the passed mtime -> cache hit skips disk read.
        fs::write(&file_full, "Changed on disk").unwrap();
        let reused = sync_closed_entry(&file_full, file_rel.clone(), &mut cache, Some(t1), 2, UNIX_EPOCH);
        assert!(reused.folded.contains("initial body"));
        assert!(!reused.folded.contains("changed on disk"));

        // Different mtime -> cache miss reads new content from disk.
        let t2 = UNIX_EPOCH + Duration::from_secs(1_760_000_200);
        let reloaded = sync_closed_entry(&file_full, file_rel, &mut cache, Some(t2), 2, UNIX_EPOCH);
        assert!(reloaded.folded.contains("changed on disk"));
        let _ = fs::remove_dir_all(&dir);

        // Verify translucent highlight tint pixels are drawn on both pastel yellow and dark cards for Straße/stras.
        let screen = unsafe { GetDC(null_mut()) };
        for card_color in [rgb(255, 246, 194), rgb(37, 39, 44)] {
            let palette = Palette::custom(card_color);
            let raw = "Straße navigation";
            let mut state = Manager {
                notes: vec![build_note_entry(
                    PathBuf::from("Road.md"),
                    raw,
                    storage::State {
                        color: card_color,
                        ..Default::default()
                    },
                    false,
                    None,
                    None,
                    2,
                    UNIX_EPOCH,
                )],
                query_text: "stras".to_owned(),
                ..Default::default()
            };
            apply_filter(&mut state);
            recompute_layout_for(&mut state, 860, 600, 96);
            render_manager_with_loader(
                &mut state,
                screen,
                860,
                600,
                RECT { left: 0, top: 0, right: 860, bottom: 600 },
                96,
                true,
                true,
                &mut |_| Some(raw.to_owned()),
            );

            let card_rect = state.layout.cards[0].rect;
            let (tr, tg, tb, ta) = highlight_tint(palette.paper);
            let paper_dib = to_dib_pixel(palette.paper);
            let expected_tint = blend_dib(paper_dib, tr, tg, tb, ta) & 0x00ff_ffff;
            let pixels = state.buffer.pixels();
            let mut tint_pixels = 0usize;
            for y in (card_rect.top + 60)..(card_rect.bottom - 20) {
                for x in (card_rect.left + 10)..(card_rect.right - 10) {
                    let px = pixels[(y * 860 + x) as usize] & 0x00ff_ffff;
                    if px == expected_tint {
                        tint_pixels += 1;
                    }
                }
            }
            assert!(
                tint_pixels > 0,
                "expected translucent highlight pixels for color {card_color:#08x}"
            );
        }
        unsafe {
            ReleaseDC(null_mut(), screen);
        }
    }

    #[test]
    fn parse_preview_lines_input_validates_bounds() {
        assert_eq!(parse_preview_lines_input("0"), Ok(0));
        assert_eq!(parse_preview_lines_input(" 2 "), Ok(2));
        assert_eq!(
            parse_preview_lines_input(&storage::MAX_PREVIEW_LINES.to_string()),
            Ok(storage::MAX_PREVIEW_LINES)
        );
        assert!(parse_preview_lines_input("").is_err());
        assert!(parse_preview_lines_input("-1").is_err());
        assert!(parse_preview_lines_input("abc").is_err());
        assert!(parse_preview_lines_input(&(storage::MAX_PREVIEW_LINES + 1).to_string()).is_err());
    }

    #[test]
    fn manager_layout_and_render_with_custom_preview_lines() {
        let mut state = Manager::default();
        state.notes = vec![
            NoteEntry {
                path: PathBuf::from("Long note.md"),
                title: "Long note".to_owned(),
                tags: vec!["work".to_owned()],
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one twenty-two.".to_owned(),
                folded: String::new(),
                live_rev: None,
                modified: None,
                timestamp: "Just now".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("Short note.md"),
                title: "Short note".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: "Short line".to_owned(),
                folded: String::new(),
                live_rev: None,
                modified: None,
                timestamp: "1m ago".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("Empty note.md"),
                title: "Empty note".to_owned(),
                tags: Vec::new(),
                color: DEFAULT_CUSTOM_COLOR,
                open: false,
                pinned: false,
                preview: String::new(),
                folded: String::new(),
                live_rev: None,
                modified: None,
                timestamp: "2m ago".to_owned(),
            },
        ];
        state.visible = vec![0, 1, 2];

        let screen = unsafe { GetDC(null_mut()) };
        for lines in [0, 1, 4] {
            state.preview_lines = lines;
            recompute_layout_for(&mut state, 860, 600, 96);
            assert_eq!(state.layout.cards.len(), 3);
            let long_h = state.layout.cards[0].rect.bottom - state.layout.cards[0].rect.top;
            let short_h = state.layout.cards[1].rect.bottom - state.layout.cards[1].rect.top;
            let empty_h = state.layout.cards[2].rect.bottom - state.layout.cards[2].rect.top;
            assert_eq!(long_h, card_height(lines, 96));
            if lines > 1 {
                assert_eq!(short_h, card_height(1, 96));
                assert_eq!(empty_h, card_height(0, 96));
                assert!(long_h > short_h);
                assert!(short_h > empty_h);
                // Third card packs into the shorter column (column 1 below Short note).
                assert_eq!(state.layout.card_placements[2].col, 1);
                assert!(
                    state.layout.card_placements[2].top > state.layout.card_placements[1].bottom
                );
            } else {
                // When card 0 and card 1 are equal height, card 2 starts the next row in col 0.
                assert_eq!(state.layout.card_placements[2].col, 0);
            }
            render_manager(&mut state, screen, 860, 600, 96, false, false);
            assert_eq!(state.buffer.pixels().len(), 860 * 600);
        }
        unsafe {
            ReleaseDC(null_mut(), screen);
        }
    }

    #[test]
    fn masonry_layout_and_navigation_follow_columns() {
        // Col 0: card 0 (4..224), card 4 (236..335)
        // Col 1: card 1 (4..103), card 2 (115..214), card 3 (226..325)
        let (placements, total_h) = place_masonry_cards(&[220, 99, 99, 99, 99], 2, 4, 12, 16);
        assert_eq!(
            placements,
            vec![
                CardPlacement {
                    col: 0,
                    top: 4,
                    bottom: 224,
                },
                CardPlacement {
                    col: 1,
                    top: 4,
                    bottom: 103,
                },
                CardPlacement {
                    col: 1,
                    top: 115,
                    bottom: 214,
                },
                CardPlacement {
                    col: 1,
                    top: 226,
                    bottom: 325,
                },
                CardPlacement {
                    col: 0,
                    top: 236,
                    bottom: 335,
                },
            ]
        );
        assert_eq!(total_h, 335 + 16);

        assert_eq!(navigate_masonry(&placements, 2, 1, VK_DOWN), 2);
        assert_eq!(navigate_masonry(&placements, 2, 2, VK_DOWN), 3);
        assert_eq!(navigate_masonry(&placements, 2, 2, VK_UP), 1);
        assert_eq!(navigate_masonry(&placements, 2, 2, VK_LEFT), 0);
        assert_eq!(navigate_masonry(&placements, 2, 0, VK_DOWN), 4);
        assert_eq!(navigate_masonry(&placements, 2, 4, VK_UP), 0);
        assert_eq!(navigate_masonry(&placements, 2, 0, VK_RIGHT), 2);
        assert_eq!(navigate_masonry(&placements, 2, 4, VK_HOME), 0);
        assert_eq!(navigate_masonry(&placements, 2, 0, VK_END), 4);
    }

    #[test]
    fn settings_dialog_preview_lines_stepper_and_save() {
        let class = w!("tackmd.PreviewSettingsTest");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let spec = WNDCLASSW {
            lpfnWndProc: Some(form_proc),
            hInstance: hinstance,
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&spec);
        }
        let mut state = Box::new(RefCell::new(Form {
            initial: "C:\\Notes".to_owned(),
            label: "Note storage location".to_owned(),
            options: Some(SettingsOptions {
                resistant: false,
                normal_taskbar: true,
                preview_lines: 1,
            }),
            result: None,
            done: false,
        }));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class,
                w!("Settings"),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                0,
                0,
                SETTINGS_DIALOG_W,
                SETTINGS_DIALOG_H,
                null_mut(),
                null_mut(),
                hinstance,
                (&mut *state as *mut RefCell<Form>).cast(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe {
            let edit = item(hwnd, PREVIEW_LINES);
            let minus = item(hwnd, PREVIEW_MINUS);
            let plus = item(hwnd, PREVIEW_PLUS);
            assert_eq!(text(edit), "1");
            assert_eq!(IsWindowEnabled(minus), 1);
            assert_eq!(IsWindowEnabled(plus), 1);

            SendMessageW(
                hwnd,
                WM_COMMAND,
                usize::from(PREVIEW_MINUS) | (usize::from(BN_CLICKED as u16) << 16),
                minus as LPARAM,
            );
            assert_eq!(text(edit), "0");
            assert_eq!(IsWindowEnabled(minus), 0);
            assert_eq!(IsWindowEnabled(plus), 1);

            for _ in 0..3 {
                SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    usize::from(PREVIEW_PLUS) | (usize::from(BN_CLICKED as u16) << 16),
                    plus as LPARAM,
                );
            }
            assert_eq!(text(edit), "3");
            assert_eq!(IsWindowEnabled(minus), 1);

            set_text(edit, &storage::MAX_PREVIEW_LINES.to_string());
            assert_eq!(IsWindowEnabled(plus), 0);

            SendMessageW(hwnd, WM_COMMAND, IDOK as WPARAM, 0);
            let borrowed = state.borrow();
            assert!(borrowed.done);
            let (path, opts) = borrowed.result.as_ref().expect("settings should save");
            assert_eq!(path, "C:\\Notes");
            assert_eq!(opts.preview_lines, storage::MAX_PREVIEW_LINES);
            drop(borrowed);

            DestroyWindow(hwnd);
            UnregisterClassW(class, hinstance);
        }
    }

    #[test]
    fn pinned_card_renders_filled_monochrome_pin() {
        let card_color = rgb(252, 217, 102);
        let palette = Palette::custom(card_color);
        let mut state = Manager {
            notes: vec![
                NoteEntry {
                    path: PathBuf::from("Pinned.md"),
                    title: "Pinned".to_owned(),
                    tags: Vec::new(),
                    color: card_color,
                    open: false,
                    pinned: true,
                    preview: String::new(),
                    folded: String::new(),
                    live_rev: None,
                    modified: None,
                    timestamp: "1m ago".to_owned(),
                },
                NoteEntry {
                    path: PathBuf::from("Unpinned.md"),
                    title: "Unpinned".to_owned(),
                    tags: Vec::new(),
                    color: card_color,
                    open: false,
                    pinned: false,
                    preview: String::new(),
                    folded: String::new(),
                    live_rev: None,
                    modified: None,
                    timestamp: "1m ago".to_owned(),
                },
            ],
            visible: vec![0, 1],
            ..Default::default()
        };

        let (w, h, dpi) = (860, 600, 96);
        recompute_layout_for(&mut state, w, h, dpi);
        let screen = unsafe { GetDC(null_mut()) };
        render_manager(&mut state, screen, w, h, dpi, false, false);
        unsafe {
            ReleaseDC(null_mut(), screen);
        }

        let pinned_rect = state.layout.cards[0].pin_rect;
        let unpinned_rect = state.layout.cards[1].pin_rect;
        let paper_rgb = to_dib_pixel(palette.paper) & 0x00ff_ffff;
        let text_rgb = to_dib_pixel(palette.text) & 0x00ff_ffff;
        let old_amber_rgb = to_dib_pixel(rgb(198, 120, 10)) & 0x00ff_ffff;
        let pixels = state.buffer.pixels();

        let inspect = |rect: RECT| -> (usize, usize, usize) {
            let mut ink = 0;
            let mut exact_text = 0;
            let mut old_amber = 0;
            for y in rect.top..rect.bottom {
                for x in rect.left..rect.right {
                    let px = pixels[(y * w + x) as usize] & 0x00ff_ffff;
                    if px != paper_rgb {
                        ink += 1;
                    }
                    if px == text_rgb {
                        exact_text += 1;
                    }
                    if px == old_amber_rgb {
                        old_amber += 1;
                    }
                }
            }
            (ink, exact_text, old_amber)
        };

        let (pinned_ink, pinned_text, pinned_amber) = inspect(pinned_rect);
        let (unpinned_ink, _, _) = inspect(unpinned_rect);
        assert!(pinned_ink > unpinned_ink);
        assert!(pinned_text > 0);
        assert_eq!(pinned_amber, 0);
    }

    #[test]
    fn search_placeholder_hides_on_first_focus_and_stays_hidden_on_mouse_leave() {
        let class = w!("tackmd.ManagerSearchPlaceholderTest");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let spec = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(manager_proc),
            hInstance: hinstance,
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            assert_ne!(RegisterClassW(&spec), 0);
        }
        let hwnd = create_manager_window(class);
        assert!(!hwnd.is_null());
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
        }

        let search = item(hwnd, FILTER);
        assert!(!search.is_null());
        unsafe {
            UpdateWindow(search);
        }

        let mut buffer = BackBuffer::default();
        let search_rect = client_rect(search);
        let w = search_rect.right;
        let h = search_rect.bottom;
        assert!(w > 0 && h > 0);
        let bg_rgb = to_dib_pixel(SEARCH_BG) & 0x00ff_ffff;

        let count_non_bg = |buf: &mut BackBuffer| -> usize {
            let screen = unsafe { GetDC(null_mut()) };
            let dc = buf.begin(screen, w, h).expect("create back buffer");
            unsafe {
                SendMessageW(search, WM_ERASEBKGND, dc as WPARAM, 0);
                SendMessageW(search, WM_PAINT, dc as WPARAM, 0);
                ReleaseDC(null_mut(), screen);
            }
            buf.pixels()
                .iter()
                .filter(|&&px| (px & 0x00ff_ffff) != bg_rgb)
                .count()
        };

        assert!(!with_manager(hwnd, |s| s.search_focused).unwrap());
        assert!(
            count_non_bg(&mut buffer) > 0,
            "unfocused empty search box should paint placeholder"
        );

        unsafe {
            SendMessageW(search, WM_SETFOCUS, 0, 0);
            assert_eq!(
                GetUpdateRect(search, null_mut(), 0),
                0,
                "focusing search edit should immediately update its client area"
            );
        }
        assert!(with_manager(hwnd, |s| s.search_focused).unwrap());
        assert_eq!(
            count_non_bg(&mut buffer),
            0,
            "single focus should hide search placeholder"
        );

        unsafe {
            SendMessageW(search, WM_MOUSEMOVE, 0, 0);
            SendMessageW(search, WM_MOUSELEAVE, 0, 0);
        }
        assert!(with_manager(hwnd, |s| s.search_focused).unwrap());
        assert_eq!(
            count_non_bg(&mut buffer),
            0,
            "placeholder must remain hidden when cursor leaves focused search box"
        );

        unsafe {
            SendMessageW(search, WM_KILLFOCUS, 0, 0);
            assert_ne!(
                GetUpdateRect(search, null_mut(), 0),
                0,
                "losing focus while empty should invalidate search edit to show placeholder"
            );
            UpdateWindow(search);
        }
        assert!(!with_manager(hwnd, |s| s.search_focused).unwrap());
        assert!(
            count_non_bg(&mut buffer) > 0,
            "placeholder should reappear once search box loses focus while empty"
        );

        set_text(search, "query");
        unsafe {
            UpdateWindow(search);
        }
        set_text(search, "");
        unsafe {
            assert_ne!(
                GetUpdateRect(search, null_mut(), 0),
                0,
                "clearing unfocused search text should invalidate search edit"
            );
            UpdateWindow(search);
        }
        assert!(
            count_non_bg(&mut buffer) > 0,
            "placeholder should show after clearing unfocused search text"
        );

        unsafe {
            if SetForegroundWindow(hwnd) != 0 {
                let (box_pad_pt, clear_pt, grid_pt) = with_manager(hwnd, |s| {
                    let b = s.layout.search_box;
                    let c = s.layout.search_clear;
                    let g = s.layout.grid_rect;
                    (
                        (b.left + 6, (b.top + b.bottom) / 2),
                        ((c.left + c.right) / 2, (c.top + c.bottom) / 2),
                        (g.left + 10, g.top + 10),
                    )
                })
                .unwrap();

                on_left_down(hwnd, box_pad_pt.0, box_pad_pt.1);
                assert_eq!(GetFocus(), search);
                assert_eq!(count_non_bg(&mut buffer), 0);

                on_left_down(hwnd, clear_pt.0, clear_pt.1);
                assert_eq!(GetFocus(), search);

                on_left_down(hwnd, grid_pt.0, grid_pt.1);
                assert_eq!(GetFocus(), hwnd);
                UpdateWindow(search);
                assert!(count_non_bg(&mut buffer) > 0);
            }
            DestroyWindow(hwnd);
            UnregisterClassW(class, hinstance);
        }
    }

    #[test]
    fn search_edit_encloses_caret_across_dpis() {
        let mut state = Manager::default();
        for dpi in [96, 120, 134, 141, 142, 144, 168, 192] {
            let edit = recompute_layout_for(&mut state, scale(860, dpi), scale(600, dpi), dpi);
            let box_rect = state.layout.search_box;
            let line_h = font_line_height(state.fonts.ui, 0);
            assert!(line_h > 0);
            assert!(edit.top >= box_rect.top, "dpi={dpi}: edit.top < box.top");
            assert!(
                edit.bottom <= box_rect.bottom,
                "dpi={dpi}: edit.bottom > box.bottom"
            );
            assert!(
                edit.bottom - edit.top >= line_h,
                "dpi={dpi}: edit height {} < line height {line_h}",
                edit.bottom - edit.top
            );
        }
    }

    #[test]
    fn edit_controls_enclose_caret_without_clipping() {
        let assert_caret_inside = |edit: HWND, label: &str| unsafe {
            let mut fmt = RECT::default();
            SendMessageW(edit, EM_GETRECT, 0, &mut fmt as *mut RECT as LPARAM);
            SendMessageW(edit, WM_SETFOCUS, 0, 0);
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let tid = GetWindowThreadProcessId(edit, null_mut());
            assert_ne!(
                GetGUIThreadInfo(tid, &mut info),
                0,
                "{label}: GetGUIThreadInfo"
            );
            let rc = client_rect(edit);
            assert!(
                info.rcCaret.bottom > info.rcCaret.top,
                "{label}: caret height should be positive"
            );
            assert!(
                info.rcCaret.top >= 0 && info.rcCaret.bottom <= rc.bottom,
                "{label}: caret {:?} overflows edit client rect {:?}",
                (info.rcCaret.top, info.rcCaret.bottom),
                (rc.top, rc.bottom)
            );
            assert!(
                fmt.bottom >= info.rcCaret.bottom,
                "{label}: EM_GETRECT bottom {} < caret bottom {}",
                fmt.bottom,
                info.rcCaret.bottom
            );
            SendMessageW(edit, WM_KILLFOCUS, 0, 0);
        };

        let hinstance = unsafe { GetModuleHandleW(null()) };
        let mgr_class = w!("tackmd.CaretManagerTest");
        let mgr_spec = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(manager_proc),
            hInstance: hinstance,
            lpszClassName: mgr_class,
            ..Default::default()
        };
        unsafe {
            assert_ne!(RegisterClassW(&mgr_spec), 0);
        }
        let mgr_hwnd = create_manager_window(mgr_class);
        assert!(!mgr_hwnd.is_null());
        assert_caret_inside(item(mgr_hwnd, FILTER), "manager FILTER");
        unsafe {
            DestroyWindow(mgr_hwnd);
            UnregisterClassW(mgr_class, hinstance);
        }

        let form_class = w!("tackmd.CaretFormTest");
        let form_spec = WNDCLASSW {
            lpfnWndProc: Some(form_proc),
            hInstance: hinstance,
            lpszClassName: form_class,
            ..Default::default()
        };
        unsafe {
            assert_ne!(RegisterClassW(&form_spec), 0);
        }
        let mut form_state_box = Box::new(RefCell::new(Form {
            initial: "C:\\Notes".to_owned(),
            label: "Note storage location".to_owned(),
            options: Some(SettingsOptions {
                resistant: false,
                normal_taskbar: true,
                preview_lines: storage::DEFAULT_PREVIEW_LINES,
            }),
            result: None,
            done: false,
        }));
        let form_hwnd = create_dialog_window(
            form_class,
            "Settings",
            null_mut(),
            SETTINGS_DIALOG_W,
            SETTINGS_DIALOG_H,
            (&mut *form_state_box as *mut RefCell<Form>).cast(),
        );
        assert!(!form_hwnd.is_null());
        assert_caret_inside(item(form_hwnd, VALUE), "form VALUE");
        assert_caret_inside(item(form_hwnd, PREVIEW_LINES), "form PREVIEW_LINES");
        unsafe {
            DestroyWindow(form_hwnd);
            UnregisterClassW(form_class, hinstance);
        }
    }

    #[test]
    fn drag_select_marquee_modes_threshold_cancel_and_render() {
        let make_note = |name: &str| NoteEntry {
            path: PathBuf::from(format!("{name}.md")),
            title: name.to_owned(),
            tags: Vec::new(),
            color: DEFAULT_CUSTOM_COLOR,
            open: false,
            pinned: false,
            preview: "body".to_owned(),
            folded: "body".to_owned(),
            live_rev: None,
            modified: None,
            timestamp: "1m ago".to_owned(),
        };
        let mut state = Manager {
            notes: vec![
                make_note("One"),
                make_note("Two"),
                make_note("Three"),
                make_note("Four"),
            ],
            visible: vec![0, 1, 2, 3],
            ..Default::default()
        };
        recompute_layout_for(&mut state, 860, 600, 96);
        assert!(state.layout.cards.len() >= 2);
        let c0 = state.layout.cards[0].rect;
        let c1 = state.layout.cards[1].rect;
        let grid = state.layout.grid_rect;

        // 1. Replace marquee from empty gap across first two cards.
        state.drag_select = Some(MarqueeDrag {
            start_client_x: c0.left - 4,
            start_client_y: c0.top,
            last_client_x: c1.left + 10,
            last_client_y: c0.top + 20,
            start_x: (c0.left - 4) - grid.left,
            start_y: c0.top - grid.top,
            cur_x: (c1.left + 10) - grid.left,
            cur_y: (c0.top + 20) - grid.top,
            base_selected: BTreeSet::new(),
            base_anchor: None,
            base_focus: None,
            mode: DragSelectMode::Replace,
            origin_card: None,
            active: true,
            scroll_timer: false,
        });
        apply_drag_selection(&mut state);
        assert_eq!(
            state.selected,
            [PathBuf::from("One.md"), PathBuf::from("Two.md")]
                .into_iter()
                .collect()
        );
        assert_eq!(state.anchor, Some(0));
        assert_eq!(state.focus_idx, Some(1));

        // 2. Rendering draws the translucent marquee border/fill inside grid_rect.
        let screen = unsafe { GetDC(null_mut()) };
        render_manager_with_loader(
            &mut state,
            screen,
            860,
            600,
            RECT { left: 0, top: 0, right: 860, bottom: 600 },
            96,
            false,
            false,
            &mut |_| None,
        );
        let marquee_client =
            marquee_client_rect(&state.layout, state.grid_scroll, state.drag_select.as_ref().unwrap());
        let bg_canvas_dib = to_dib_pixel(BG_CANVAS);
        let edge_px = state.buffer.pixels()
            [(marquee_client.top as usize) * 860 + (marquee_client.left as usize)];
        assert_ne!(edge_px, bg_canvas_dib);
        let outside_px = state.buffer.pixels()
            [((marquee_client.top - 1).max(0) as usize) * 860 + (marquee_client.left as usize)];
        assert_eq!(outside_px, bg_canvas_dib);

        // 3. Add and Toggle modes preserve/flip base_selected.
        let base: BTreeSet<PathBuf> = [PathBuf::from("Two.md"), PathBuf::from("Three.md")]
            .into_iter()
            .collect();
        state.drag_select.as_mut().unwrap().base_selected = base.clone();
        state.drag_select.as_mut().unwrap().mode = DragSelectMode::Add;
        apply_drag_selection(&mut state);
        assert_eq!(
            state.selected,
            [
                PathBuf::from("One.md"),
                PathBuf::from("Two.md"),
                PathBuf::from("Three.md"),
            ]
            .into_iter()
            .collect()
        );

        state.drag_select.as_mut().unwrap().mode = DragSelectMode::Toggle;
        apply_drag_selection(&mut state);
        assert_eq!(
            state.selected,
            [PathBuf::from("One.md"), PathBuf::from("Three.md")]
                .into_iter()
                .collect()
        );

        // 4. Real HWND drag starting on a card respects threshold, selects on drag,
        //    and restores base selection on Escape.
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let mgr_class = w!("tackmd.DragSelectTest");
        let mgr_spec = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(manager_proc),
            hInstance: hinstance,
            lpszClassName: mgr_class,
            ..Default::default()
        };
        unsafe {
            assert_ne!(RegisterClassW(&mgr_spec), 0);
        }
        let hwnd = create_manager_window(mgr_class);
        assert!(!hwnd.is_null());
        with_manager(hwnd, |s| {
            s.notes = vec![make_note("One"), make_note("Two"), make_note("Three")];
            s.visible = vec![0, 1, 2];
            s.selected.insert(PathBuf::from("Three.md"));
            s.anchor = Some(2);
            s.focus_idx = Some(2);
        });
        recompute_layout(hwnd);
        let (card0, card1) = with_manager(hwnd, |s| (s.layout.cards[0].rect, s.layout.cards[1].rect)).unwrap();
        // Sub-threshold click on card 0 keeps normal single-click selection behavior.
        let start_x = card0.left + 10;
        let start_y = card0.top + 40;
        on_left_down(hwnd, start_x, start_y);
        on_mouse_move(hwnd, start_x + 2, start_y + 1);
        assert!(with_manager(hwnd, |s| !s.drag_select.as_ref().unwrap().active).unwrap());
        on_left_up(hwnd, start_x + 2, start_y + 1);
        assert_eq!(
            with_manager(hwnd, |s| s.selected.clone()).unwrap(),
            [PathBuf::from("One.md")].into_iter().collect()
        );

        // Dragging from card 0 across card 1 activates marquee and selects both.
        on_left_down(hwnd, start_x, start_y);
        on_mouse_move(hwnd, card1.left + 10, start_y + 10);
        assert!(with_manager(hwnd, |s| s.drag_select.as_ref().unwrap().active).unwrap());
        assert_eq!(
            with_manager(hwnd, |s| s.selected.clone()).unwrap(),
            [PathBuf::from("One.md"), PathBuf::from("Two.md")]
                .into_iter()
                .collect()
        );

        // Escape cancels active drag and restores selection before drag began.
        assert!(on_key_down(hwnd, VK_ESCAPE));
        assert!(with_manager(hwnd, |s| s.drag_select.is_none()).unwrap());
        assert_eq!(
            with_manager(hwnd, |s| s.selected.clone()).unwrap(),
            [PathBuf::from("One.md")].into_iter().collect()
        );

        unsafe {
            ReleaseDC(null_mut(), screen);
            DestroyWindow(hwnd);
            UnregisterClassW(mgr_class, hinstance);
        }
    }
}
