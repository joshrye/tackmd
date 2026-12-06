use crate::{
    app::{self, with_app},
    editor::{Brushes, Fonts, Palette, mix_color},
    icons::Icons,
    storage::{self, DEFAULT_CUSTOM_COLOR},
    tags,
    win::*,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::{OsString, c_void},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Storage::FileSystem::FileTimeToLocalFileTime,
        System::{
            Com::CoTaskMemFree,
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
        },
        UI::{
            Controls::Dialogs::{CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW},
            Controls::*,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    w,
};

const MANAGER: *const u16 = w!("tackmd.Manager");
const FORM: *const u16 = w!("tackmd.Form");
const REFRESH: u32 = WM_APP + 20;
const REFRESH_TIMER: usize = 20;

const CARD_HEIGHT_DIP: i32 = 118;
const FILTER: u16 = 101;
const VALUE: u16 = 120;
const BROWSE: u16 = 121;
const CHECK: u16 = 122;
const LABEL: u16 = 123;
const TASKBAR_CHECK: u16 = 124;

// Dark UI palette matching the tackmd Note manager visual design.
const BG_TOOLBAR: u32 = rgb(32, 32, 35);
const BG_SIDEBAR: u32 = rgb(26, 26, 29);
const BG_CANVAS: u32 = rgb(23, 23, 25);
const BG_STATUS: u32 = rgb(28, 28, 30);
const BORDER_SUBTLE: u32 = rgb(52, 52, 56);

const BTN_BG: u32 = rgb(43, 43, 47);
const BTN_HOVER: u32 = rgb(55, 55, 60);
const BTN_PRESS: u32 = rgb(35, 35, 39);
const BTN_BORDER: u32 = rgb(72, 72, 78);

const SEARCH_BG: u32 = rgb(38, 38, 41);
const SEARCH_BORDER: u32 = rgb(68, 68, 74);
const SEARCH_FOCUS: u32 = rgb(76, 139, 245);

const TEXT_PRIMARY: u32 = rgb(238, 238, 242);
const TEXT_MUTED: u32 = rgb(146, 146, 154);
const TEXT_DIM: u32 = rgb(118, 118, 126);

const TAG_SEL_BG: u32 = rgb(27, 72, 118);
const TAG_HOVER_BG: u32 = rgb(39, 39, 44);
const TAG_SEL_MUTED: u32 = rgb(176, 204, 236);

const CARD_SEL_RING: u32 = rgb(78, 154, 248);
const STATUS_DANGER_HOVER: u32 = rgb(95, 42, 46);
const STATUS_DANGER_TEXT: u32 = rgb(248, 148, 148);

const SCROLL_THUMB: u32 = rgb(76, 76, 84);
const SCROLL_THUMB_HOVER: u32 = rgb(104, 104, 114);

pub fn register() -> io::Result<()> {
    for (class, proc, brush, style) in [
        (
            MANAGER,
            manager_proc as WNDPROCFunction,
            null_mut(),
            CS_DBLCLKS,
        ),
        (
            FORM,
            form_proc as WNDPROCFunction,
            (COLOR_BTNFACE + 1) as HBRUSH,
            0,
        ),
    ] {
        let spec = WNDCLASSW {
            style,
            lpfnWndProc: Some(proc),
            hInstance: unsafe { GetModuleHandleW(null()) },
            hIcon: unsafe { LoadIconW(GetModuleHandleW(null()), crate::win::APP_ICON) },
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: brush,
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
    let Some(existing) = with_app(|app| app.manager) else {
        return;
    };
    if !existing.is_null() {
        unsafe {
            ShowWindow(existing, SW_RESTORE);
            SetForegroundWindow(existing);
        }
        return;
    }
    let owner = with_app(|app| app.controller).unwrap();
    let window = create_window(
        MANAGER,
        "tackmd · Note manager",
        owner,
        860,
        600,
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        null(),
    );
    if window.is_null() {
        error(owner, last_error());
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

pub fn refresh_soon(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, REFRESH, 0, 0);
        }
    }
}

fn apply_dark_chrome(hwnd: HWND) {
    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
    unsafe {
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

fn create_window(
    class: *const u16,
    title: &str,
    owner: HWND,
    width: i32,
    height: i32,
    style: u32,
    params: *const c_void,
) -> HWND {
    let title = wide(title);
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
        let width = scale(width, dpi_x);
        let height = scale(height, dpi_y);
        let x = area.left + (area.right - area.left - width).max(0) / 2;
        let y = area.top + (area.bottom - area.top - height).max(0) / 2;
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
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
        )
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
    preview: String,
    modified: Option<SystemTime>,
    timestamp: String,
}

#[derive(Clone)]
struct TagRow {
    filter: TagFilter,
    label: String,
    count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusAction {
    ToggleOpen,
    EditTags,
    Rename,
    Color,
    Delete,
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
    StatusAction(StatusAction),
}

struct CardLayout {
    visible_idx: usize,
    rect: RECT,
    pin_rect: RECT,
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
    grid_cols: usize,
    grid_content_h: i32,
    grid_scroll_track: RECT,
    grid_scroll_thumb: RECT,
    status_rect: RECT,
    status_actions: Vec<(StatusAction, RECT, &'static str)>,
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
        if !self.dc.is_null() {
            unsafe {
                BitBlt(target, 0, 0, width, height, self.dc, 0, 0, SRCCOPY);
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
        self.pill = make_font(scale(12, dpi), 400);
        self.card_title = make_font(scale(17, dpi), 700);
        self.card_body = make_font(scale(14, dpi), 400);
    }

    fn release(&mut self) {
        for slot in [
            &mut self.ui,
            &mut self.ui_semibold,
            &mut self.section,
            &mut self.small,
            &mut self.pill,
            &mut self.card_title,
            &mut self.card_body,
        ] {
            if !slot.is_null() {
                unsafe {
                    DeleteObject(*slot);
                }
                *slot = null_mut();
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
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        )
    }
}

struct Manager {
    notes: Vec<NoteEntry>,
    tag_rows: Vec<TagRow>,
    visible: Vec<usize>,
    active_tag: TagFilter,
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
    layout: Layout,
    buffer: BackBuffer,
    fonts: ManagerFonts,
    icons: Icons,
    brushes: Brushes,
    orig_edit_proc: Option<WNDPROCFunction>,
    custom_colors: [u32; 16],
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            notes: Vec::new(),
            tag_rows: Vec::new(),
            visible: Vec::new(),
            active_tag: TagFilter::All,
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
            layout: Layout::default(),
            buffer: BackBuffer::default(),
            fonts: ManagerFonts::default(),
            icons: Icons::default(),
            brushes: Brushes::default(),
            orig_edit_proc: None,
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
            if let Some(proc) = orig {
                let res = unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) };
                let box_rect = with_manager(parent, |s| s.layout.search_box);
                if let Some(r) = box_rect {
                    unsafe {
                        InvalidateRect(parent, &r, 0);
                    }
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
            if wp as u16 == b'A' as u16 && unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0 {
                unsafe {
                    SendMessageW(hwnd, EM_SETSEL, 0, -1);
                }
                return 0;
            }
        }
        WM_CHAR if matches!(wp as u16, 1 | 13 | 27) => {
            return 0;
        }
        WM_PAINT => {
            if let Some(proc) = orig {
                let res = unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) };
                if text(hwnd).is_empty() {
                    let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
                    let dc = unsafe { GetDC(hwnd) };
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
                            ReleaseDC(hwnd, dc);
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
                let hit = with_manager(hwnd, |s| hit_test(s, hwnd, pt.x, pt.y)).flatten();
                let cursor_id = match hit {
                    Some(
                        HitTarget::NewNoteBtn
                        | HitTarget::NewTagBtn
                        | HitTarget::SearchClear
                        | HitTarget::SettingsBtn
                        | HitTarget::SortBtn
                        | HitTarget::TagRow(_)
                        | HitTarget::CardPin(_)
                        | HitTarget::StatusAction(_),
                    ) => IDC_HAND,
                    _ => IDC_ARROW,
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
            with_manager(hwnd, |s| {
                s.tracking_mouse = false;
                if s.hover.take().is_some() {
                    unsafe {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            });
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
                SetTimer(hwnd, REFRESH_TIMER, 120, None);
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

fn refresh(hwnd: HWND, select_path: Option<PathBuf>) {
    let Some((root, saved_tags)) = with_app(|app| (app.store.root.clone(), app.store.saved_tags.clone())) else {
        return;
    };
    let paths = match storage::note_files(&root) {
        Ok(paths) => paths,
        Err(err) => {
            error(hwnd, err);
            return;
        }
    };
    let now = SystemTime::now();
    let notes: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let full = root.join(&path);
            let live = with_app(|app| (app.is_open(&path), app.live_note_snapshot(&path)));
            let (open, snapshot) = live.unwrap_or((false, None));
            let text = snapshot
                .as_ref()
                .map(|(_, _, body)| body.clone())
                .or_else(|| fs::read_to_string(&full).ok())
                .unwrap_or_default();
            let color = snapshot
                .as_ref()
                .map(|(c, _, _)| *c)
                .or_else(|| storage::state_from_text(&text).map(|s| s.color))
                .unwrap_or(DEFAULT_CUSTOM_COLOR);
            let tags = tags::from_text(&text);
            let preview = extract_preview(&text);
            let modified = fs::metadata(&full).ok().and_then(|m| m.modified().ok());
            let timestamp = modified
                .map(|t| format_timestamp(t, now))
                .unwrap_or_default();
            let title = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            NoteEntry {
                path,
                title,
                tags,
                color,
                open,
                preview,
                modified,
                timestamp,
            }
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
        });
        for (tag, count) in counts {
            state.tag_rows.push(TagRow {
                filter: TagFilter::Tag(tag.clone()),
                label: tag,
                count,
            });
        }
        state.tag_rows.push(TagRow {
            filter: TagFilter::Untagged,
            label: "untagged".to_owned(),
            count: untagged_count,
        });

        let active_exists = state
            .tag_rows
            .iter()
            .any(|row| row.filter == state.active_tag);
        if !active_exists {
            state.active_tag = TagFilter::All;
        }
        state.notes = notes;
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

fn populate(hwnd: HWND) {
    let query = text(item(hwnd, FILTER)).to_lowercase();
    with_manager(hwnd, |state| {
        state.visible.clear();
        for (i, note) in state.notes.iter().enumerate() {
            let matches_tag = match &state.active_tag {
                TagFilter::All => true,
                TagFilter::Untagged => note.tags.is_empty(),
                TagFilter::Tag(tag) => note.tags.contains(tag),
            };
            if !matches_tag {
                continue;
            }
            if !query.is_empty() {
                let title_lower = note.title.to_lowercase();
                let preview_lower = note.preview.to_lowercase();
                let matches_query = query.split_whitespace().all(|term| {
                    if let Some(tag) = term.strip_prefix('#') {
                        !tag.is_empty() && note.tags.iter().any(|t| t.starts_with(tag))
                    } else {
                        title_lower.contains(term)
                            || preview_lower.contains(term)
                            || note.tags.iter().any(|t| t.contains(term))
                    }
                });
                if !matches_query {
                    continue;
                }
            }
            state.visible.push(i);
        }

        let sort = state.sort;
        let notes = &state.notes;
        state.visible.sort_by(|&a, &b| {
            let na = &notes[a];
            let nb = &notes[b];
            let ord = match sort {
                SortOrder::Recent => nb.modified.cmp(&na.modified),
                SortOrder::NameAsc => na.title.to_lowercase().cmp(&nb.title.to_lowercase()),
                SortOrder::NameDesc => nb.title.to_lowercase().cmp(&na.title.to_lowercase()),
                SortOrder::OpenFirst => nb
                    .open
                    .cmp(&na.open)
                    .then_with(|| nb.modified.cmp(&na.modified)),
            };
            ord.then_with(|| na.title.to_lowercase().cmp(&nb.title.to_lowercase()))
        });
    });
    recompute_layout(hwnd);
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn recompute_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let rect = client_rect(hwnd);
    if rect.right <= 0 || rect.bottom <= 0 {
        return;
    }

    let search_edit_rect =
        with_manager(hwnd, |state| recompute_layout_for(state, rect.right, rect.bottom, dpi));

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
        l.search_edit = RECT {
            left: search_left + s(30),
            top: s(15),
            right: (l.search_clear.left - s(2)).max(search_left + s(32)),
            bottom: s(33),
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
        let card_h = s(CARD_HEIGHT_DIP);

        let rows = if state.visible.is_empty() {
            0
        } else {
            state.visible.len().div_ceil(cols)
        };
        let total_grid_h = if rows == 0 {
            0
        } else {
            pad_top + rows as i32 * card_h + (rows as i32 - 1) * gap + pad_bottom
        };
        let grid_view_h = (l.grid_rect.bottom - l.grid_rect.top).max(0);
        state.grid_scroll = state
            .grid_scroll
            .clamp(0, (total_grid_h - grid_view_h).max(0));

        l.grid_cols = cols;
        l.grid_content_h = total_grid_h;
        l.cards.clear();
        for (vis_idx, _) in state.visible.iter().enumerate() {
            let col = vis_idx % cols;
            let row = vis_idx / cols;
            let x = l.grid_rect.left + pad_x + col as i32 * (card_w + gap);
            let y = l.grid_rect.top + pad_top + row as i32 * (card_h + gap) - state.grid_scroll;
            let card_rect = RECT {
                left: x,
                top: y,
                right: x + card_w,
                bottom: y + card_h,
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

        l.status_actions.clear();
        if !state.selected.is_empty() {
            let any_closed = state
                .selected
                .iter()
                .any(|p| state.notes.iter().find(|n| &n.path == p).is_some_and(|n| !n.open));
            let open_label = if any_closed { "Show" } else { "Hide" };
            let mut items: Vec<(StatusAction, &'static str)> = vec![
                (StatusAction::ToggleOpen, open_label),
                (StatusAction::EditTags, "Tags"),
            ];
            if state.selected.len() == 1 {
                items.push((StatusAction::Rename, "Rename"));
            }
            items.push((StatusAction::Color, "Color"));
            items.push((StatusAction::Delete, "Delete"));

            let mut cursor_x = l.resize_grip.left - s(8);
            for (action, label) in items.into_iter().rev() {
                let bw = s(match action {
                    StatusAction::Rename => 58,
                    StatusAction::Delete => 54,
                    StatusAction::Color => 48,
                    _ => 48,
                });
                let left = cursor_x - bw;
                if left < l.status_rect.left + s(150) {
                    break;
                }
                l.status_actions.push((
                    action,
                    RECT {
                        left,
                        top: l.status_rect.top + s(3),
                        right: cursor_x,
                        bottom: l.status_rect.bottom - s(3),
                    },
                    label,
                ));
                cursor_x = left - s(4);
            }
        }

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
    if in_rect(l.status_rect) {
        for &(action, rect, _) in &l.status_actions {
            if in_rect(rect) {
                return Some(HitTarget::StatusAction(action));
            }
        }
    }
    None
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let handled_drag = with_manager(hwnd, |state| {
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
            state.grid_scroll =
                (start_scroll + (dy as i64 * max_scroll as i64 / track_h as i64) as i32)
                    .clamp(0, max_scroll);
            return true;
        }
        let next_hover = hit_test(state, hwnd, x, y);
        if next_hover != state.hover {
            state.hover = next_hover;
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        false
    })
    .unwrap_or(false);

    if handled_drag {
        recompute_layout(hwnd);
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

fn on_left_down(hwnd: HWND, x: i32, y: i32) {
    let drag_started = with_manager(hwnd, |state| {
        let hit = hit_test(state, hwnd, x, y);
        state.pressed = hit;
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
            return true;
        }
        if hit.is_none() {
            let in_grid = unsafe {
                PtInRect(&state.layout.grid_rect, POINT { x, y }) != 0
            };
            if in_grid && !state.selected.is_empty() {
                state.selected.clear();
                state.anchor = None;
                state.focus_idx = None;
                recompute_layout(hwnd);
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
        false
    })
    .unwrap_or(false);

    if drag_started {
        recompute_layout(hwnd);
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
    }
    unsafe {
        SetFocus(hwnd);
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
        Status(StatusAction),
    }

    let action = with_manager(hwnd, |state| {
        if state.dragging_scroll.take().is_some() {
            unsafe {
                ReleaseCapture();
            }
            state.pressed = None;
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
            Some(HitTarget::StatusAction(act)) => Pending::Status(act),
            _ => Pending::None,
        }
    })
    .unwrap_or(Pending::None);

    match action {
        Pending::None => {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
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
        Pending::TogglePin(path) => toggle_open(hwnd, &[path]),
        Pending::Status(act) => run_status_action(hwnd, act),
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
    let path = with_manager(hwnd, |state| {
        if let Some(HitTarget::Card(vis_idx)) = hit_test(state, hwnd, x, y) {
            state
                .visible
                .get(vis_idx)
                .map(|&idx| state.notes[idx].path.clone())
        } else {
            None
        }
    })
    .flatten();
    if let Some(path) = path {
        let result = with_app(|app| app.show_note(&path, true))
            .unwrap_or_else(|| Err(last_error()));
        if let Err(err) = result {
            error(hwnd, err);
        } else {
            refresh(hwnd, None);
        }
    }
}

fn on_right_click(hwnd: HWND, x: i32, y: i32) {
    enum Context {
        Card(Vec<PathBuf>, bool),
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
                    return Context::Card(paths, any_closed);
                }
                Context::None
            }
            Some(HitTarget::TagRow(idx)) => {
                if let Some(row) = state.tag_rows.get(idx) {
                    if let TagFilter::Tag(tag) = &row.filter {
                        return Context::Tag(tag.clone(), row.count);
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
        Context::Card(paths, any_closed) => {
            recompute_layout(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            show_card_context_menu(hwnd, pt, &paths, any_closed);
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
    let changed = with_manager(hwnd, |state| {
        let pt = POINT { x, y };
        if unsafe { PtInRect(&state.layout.sidebar_rect, pt) != 0 } {
            let view_h =
                (state.layout.sidebar_list_rect.bottom - state.layout.sidebar_list_rect.top).max(0);
            let max_scroll = (state.layout.sidebar_content_h - view_h).max(0);
            let next = (state.sidebar_scroll + step).clamp(0, max_scroll);
            if next != state.sidebar_scroll {
                state.sidebar_scroll = next;
                return true;
            }
        } else {
            let view_h = (state.layout.grid_rect.bottom - state.layout.grid_rect.top).max(0);
            let max_scroll = (state.layout.grid_content_h - view_h).max(0);
            let next = (state.grid_scroll + step).clamp(0, max_scroll);
            if next != state.grid_scroll {
                state.grid_scroll = next;
                return true;
            }
        }
        false
    })
    .unwrap_or(false);

    if changed {
        recompute_layout(hwnd);
        unsafe {
            InvalidateRect(hwnd, null(), 0);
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
            let cols = state.layout.grid_cols.max(1);
            let cur = state.focus_idx.unwrap_or(0).min(count - 1);
            let next = match vk {
                VK_LEFT => cur.saturating_sub(1),
                VK_RIGHT => (cur + 1).min(count - 1),
                VK_UP => cur.saturating_sub(cols),
                VK_DOWN => (cur + cols).min(count - 1),
                VK_HOME => 0,
                VK_END => count - 1,
                _ => cur,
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
    let s = |v| scale(v, dpi);
    with_manager(hwnd, |state| {
        let Some(vis_idx) = state.focus_idx else {
            return;
        };
        let cols = state.layout.grid_cols.max(1);
        let row = vis_idx / cols;
        let card_h = s(CARD_HEIGHT_DIP);
        let gap = s(12);
        let pad_top = s(4);
        let pad_bottom = s(16);
        let top = pad_top + row as i32 * (card_h + gap);
        let bottom = top + card_h + pad_bottom;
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

fn run_status_action(hwnd: HWND, action: StatusAction) {
    let paths = selected_paths(hwnd);
    if paths.is_empty() {
        return;
    }
    match action {
        StatusAction::ToggleOpen => toggle_open(hwnd, &paths),
        StatusAction::EditTags => edit_note_tags(hwnd, &paths),
        StatusAction::Rename if paths.len() == 1 => rename_note(hwnd, &paths[0]),
        StatusAction::Rename => (),
        StatusAction::Color => {
            let mut pt = POINT::default();
            with_manager(hwnd, |s| {
                if let Some((_, rect, _)) = s
                    .layout
                    .status_actions
                    .iter()
                    .find(|(a, _, _)| *a == StatusAction::Color)
                {
                    pt.x = rect.left;
                    pt.y = rect.top;
                }
            });
            unsafe {
                ClientToScreen(hwnd, &mut pt);
            }
            show_color_menu(hwnd, pt, &paths);
        }
        StatusAction::Delete => delete_notes(hwnd, &paths),
    }
}

fn create_new_note(hwnd: HWND) {
    let Some((title, _)) = form(hwnd, "New note", "Name", "", None) else {
        return;
    };
    let inherited = with_manager(hwnd, |state| match &state.active_tag {
        TagFilter::Tag(tag) => Some(tag.clone()),
        _ => None,
    })
    .flatten();
    let result = with_app(|app| app.new_note(Some(&title), inherited.as_slice()))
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
    let prompt = if paths.len() == 1 {
        format!("Delete \u{2018}{}\u{2019} from disk?", paths[0].display())
    } else {
        format!("Delete {} selected notes from disk?", paths.len())
    };
    let question = wide(prompt);
    if unsafe {
        MessageBoxW(
            hwnd,
            question.as_ptr(),
            w!("tackmd"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    } != IDYES
    {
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

fn show_color_menu(hwnd: HWND, pt: POINT, paths: &[PathBuf]) {
    let cmd = popup(
        hwnd,
        pt.x,
        pt.y,
        &[
            (50, "Yellow", 0),
            (51, "Light", 0),
            (52, "Dark", 0),
            (53, "Pink", 0),
            (54, "Green", 0),
            (55, "Blue", 0),
            (56, "Purple", 0),
            (57, "Custom\u{2026}", 0),
        ],
    );
    match cmd {
        50..=56 => apply_color_to_notes(hwnd, paths, app::theme_color((cmd - 50) as u8)),
        57 => choose_custom_color(hwnd, paths),
        _ => (),
    }
}

fn show_card_context_menu(hwnd: HWND, pt: POINT, paths: &[PathBuf], any_closed: bool) {
    const CMD_SHOW: usize = 1;
    const CMD_TAGS: usize = 2;
    const CMD_RENAME: usize = 3;
    const CMD_DELETE: usize = 4;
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
        let open_w = wide(open_label);
        let tags_w = wide("Edit tags\u{2026}");
        let rename_w = wide("Rename\u{2026}");
        let color_w = wide("Color");
        let del_w = wide(if paths.len() == 1 {
            "Delete".to_owned()
        } else {
            format!("Delete {} notes", paths.len())
        });

        AppendMenuW(menu, MF_STRING, CMD_SHOW, open_w.as_ptr());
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
            if count > 0 {
                let msg = wide(format!("Remove #{tag} from {count} note(s)?"));
                if unsafe {
                    MessageBoxW(
                        hwnd,
                        msg.as_ptr(),
                        w!("tackmd"),
                        MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                    )
                } != IDYES
                {
                    return;
                }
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
        render_manager(state, target, width, height, dpi, search_focused, search_has_text);
    });

    unsafe {
        EndPaint(hwnd, &paint);
    }
}

fn render_manager(
    state: &mut Manager,
    target: HDC,
    width: i32,
    height: i32,
    dpi: u32,
    search_focused: bool,
    search_has_text: bool,
) {
    let s = |v| scale(v, dpi);
    state.fonts.ensure(dpi);
    let Some(dc) = state.buffer.begin(target, width, height) else {
        return;
    };

        // Phase 1: Anti-aliased pixel fills, borders, cards, pills, and dividers.
        {
            let pixels = state.buffer.pixels();
            let l = &state.layout;
            fill_rect_px(pixels, width, height, l.toolbar_rect, BG_TOOLBAR);
            fill_rect_px(pixels, width, height, l.sidebar_rect, BG_SIDEBAR);
            fill_rect_px(pixels, width, height, l.main_rect, BG_CANVAS);
            fill_rect_px(pixels, width, height, l.status_rect, BG_STATUS);

            // Structural 1px dividers
            fill_rect_px(
                pixels,
                width,
                height,
                RECT {
                    left: 0,
                    top: l.toolbar_rect.bottom,
                    right: width,
                    bottom: l.toolbar_rect.bottom + 1,
                },
                BORDER_SUBTLE,
            );
            fill_rect_px(
                pixels,
                width,
                height,
                RECT {
                    left: l.sidebar_rect.right,
                    top: l.sidebar_rect.top,
                    right: l.sidebar_rect.right + 1,
                    bottom: l.sidebar_rect.bottom,
                },
                BORDER_SUBTLE,
            );
            fill_rect_px(
                pixels,
                width,
                height,
                RECT {
                    left: l.main_rect.left,
                    top: l.status_rect.top - 1,
                    right: width,
                    bottom: l.status_rect.top,
                },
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
            fill_round_rect_px(
                pixels,
                width,
                height,
                None,
                l.new_note_btn,
                radius,
                btn_bg(HitTarget::NewNoteBtn),
                Some((BTN_BORDER, 1.0)),
            );
            fill_round_rect_px(
                pixels,
                width,
                height,
                None,
                l.new_tag_btn,
                radius,
                btn_bg(HitTarget::NewTagBtn),
                Some((BTN_BORDER, 1.0)),
            );
            let search_border = if search_focused {
                SEARCH_FOCUS
            } else {
                SEARCH_BORDER
            };
            fill_round_rect_px(
                pixels,
                width,
                height,
                None,
                l.search_box,
                radius,
                SEARCH_BG,
                Some((search_border, if search_focused { 1.5 } else { 1.0 })),
            );
            fill_rect_px(
                pixels,
                width,
                height,
                RECT {
                    left: l.search_clear.left,
                    top: l.search_box.top + s(4),
                    right: l.search_clear.left + 1,
                    bottom: l.search_box.bottom - s(4),
                },
                BORDER_SUBTLE,
            );
            if search_has_text && state.hover == Some(HitTarget::SearchClear) {
                let r = RECT {
                    left: l.search_clear.left + s(4),
                    top: l.search_clear.top + s(4),
                    right: l.search_clear.right - s(4),
                    bottom: l.search_clear.bottom - s(4),
                };
                fill_round_rect_px(pixels, width, height, None, r, s(4) as f32, BTN_HOVER, None);
            }
            if state.hover == Some(HitTarget::SettingsBtn)
                || state.pressed == Some(HitTarget::SettingsBtn)
            {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    None,
                    l.settings_btn,
                    radius,
                    btn_bg(HitTarget::SettingsBtn),
                    None,
                );
            }

            // Sort dropdown pill on hover
            if state.hover == Some(HitTarget::SortBtn) || state.pressed == Some(HitTarget::SortBtn)
            {
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    None,
                    l.sort_btn,
                    s(4) as f32,
                    BTN_HOVER,
                    None,
                );
            }

            // Sidebar tag rows
            for &(idx, row_rect) in &l.tag_rows {
                let selected = state.tag_rows[idx].filter == state.active_tag;
                let hovered = state.hover == Some(HitTarget::TagRow(idx));
                if selected {
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        Some(l.sidebar_list_rect),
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
                        Some(l.sidebar_list_rect),
                        row_rect,
                        s(4) as f32,
                        TAG_HOVER_BG,
                        None,
                    );
                }
            }

            // Note cards
            for card in &l.cards {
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
                            mix_color(palette.paper, rgb(255, 255, 255), 88)
                        } else {
                            mix_color(palette.paper, rgb(255, 255, 255), 110)
                        },
                        1.5,
                    ))
                } else {
                    Some((
                        if dark_card {
                            mix_color(palette.paper, rgb(255, 255, 255), 26)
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
                    Some(l.grid_rect),
                    card.rect,
                    s(7) as f32,
                    palette.paper,
                    border,
                );

                // Hover background for pin button
                if state.hover == Some(HitTarget::CardPin(card.visible_idx)) {
                    let pin_bg = if dark_card {
                        mix_color(palette.paper, rgb(255, 255, 255), 34)
                    } else {
                        mix_color(palette.paper, rgb(0, 0, 0), 26)
                    };
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        Some(l.grid_rect),
                        card.pin_rect,
                        s(4) as f32,
                        pin_bg,
                        None,
                    );
                }

                // Tag pill backgrounds inside the card
                let pill_bg = if dark_card {
                    mix_color(palette.paper, rgb(255, 255, 255), 36)
                } else {
                    mix_color(palette.paper, rgb(0, 0, 0), 28)
                };
                let pill_y = card.rect.top + s(38);
                let pill_h = s(22);
                let ts_w = s(56);
                let pills_max_x = card.rect.right - s(14) - ts_w - s(6);
                let mut px = card.rect.left + s(14);
                let pill_labels = card_pill_labels(note);
                for (pill_idx, label) in pill_labels.iter().enumerate() {
                    let text_w = measure_text(dc, state.fonts.pill, label);
                    let pw = text_w + s(14);
                    if px + pw > pills_max_x {
                        if pill_idx > 0 {
                            let rem = format!("+{}", pill_labels.len() - pill_idx);
                            let rw = measure_text(dc, state.fonts.pill, &rem) + s(12);
                            if px + rw <= pills_max_x + s(12) {
                                fill_round_rect_px(
                                    pixels,
                                    width,
                                    height,
                                    Some(l.grid_rect),
                                    RECT {
                                        left: px,
                                        top: pill_y,
                                        right: px + rw,
                                        bottom: pill_y + pill_h,
                                    },
                                    s(4) as f32,
                                    pill_bg,
                                    None,
                                );
                            }
                        }
                        break;
                    }
                    fill_round_rect_px(
                        pixels,
                        width,
                        height,
                        Some(l.grid_rect),
                        RECT {
                            left: px,
                            top: pill_y,
                            right: px + pw,
                            bottom: pill_y + pill_h,
                        },
                        s(4) as f32,
                        pill_bg,
                        None,
                    );
                    px += pw + s(6);
                }
            }

            // Grid scrollbar thumb
            if l.grid_scroll_thumb.bottom > l.grid_scroll_thumb.top {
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
                    None,
                    l.grid_scroll_thumb,
                    s(3) as f32,
                    thumb_color,
                    None,
                );
            }

            // Status bar selection action pills
            for &(action, act_rect, _) in &l.status_actions {
                let hovered = state.hover == Some(HitTarget::StatusAction(action));
                let bg = if hovered {
                    if action == StatusAction::Delete {
                        STATUS_DANGER_HOVER
                    } else {
                        BTN_HOVER
                    }
                } else {
                    BTN_BG
                };
                fill_round_rect_px(
                    pixels,
                    width,
                    height,
                    None,
                    act_rect,
                    s(4) as f32,
                    bg,
                    Some((BORDER_SUBTLE, 1.0)),
                );
            }

            // Bottom-right resize grip dots (3x2 staircase matching vision.png)
            draw_resize_dots(pixels, width, height, l.resize_grip, dpi);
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
        {
            let side_saved = unsafe { SaveDC(dc) };
            unsafe {
                IntersectClipRect(
                    dc,
                    l.sidebar_list_rect.left,
                    l.sidebar_list_rect.top,
                    l.sidebar_list_rect.right,
                    l.sidebar_list_rect.bottom,
                );
            }
            for &(idx, row_rect) in &l.tag_rows {
                let row = &state.tag_rows[idx];
                let selected = row.filter == state.active_tag;
                let hash_color = if selected { TAG_SEL_MUTED } else { TEXT_MUTED };
                let label_color = if selected {
                    rgb(255, 255, 255)
                } else {
                    TEXT_PRIMARY
                };
                let count_color = if selected { TAG_SEL_MUTED } else { TEXT_DIM };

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
        {
            let grid_saved = unsafe { SaveDC(dc) };
            unsafe {
                IntersectClipRect(
                    dc,
                    l.grid_rect.left,
                    l.grid_rect.top,
                    l.grid_rect.right,
                    l.grid_rect.bottom,
                );
            }
            if state.visible.is_empty() {
                let empty_msg = if state.notes.is_empty() {
                    "No notes yet. Click + New Note to create one."
                } else {
                    "No notes match the current filter."
                };
                draw_text(
                    dc,
                    state.fonts.ui,
                    empty_msg,
                    RECT {
                        left: l.grid_rect.left + s(24),
                        top: l.grid_rect.top + s(40),
                        right: l.grid_rect.right - s(24),
                        bottom: l.grid_rect.top + s(80),
                    },
                    TEXT_MUTED,
                    DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
                );
            }
            for card in &l.cards {
                let note = &state.notes[state.visible[card.visible_idx]];
                let palette = Palette::custom(note.color);
                let dark_card = is_dark(palette.paper);
                let pad_x = s(14);

                // Card Title
                draw_text(
                    dc,
                    state.fonts.card_title,
                    &note.title,
                    RECT {
                        left: card.rect.left + pad_x,
                        top: card.rect.top + s(10),
                        right: card.pin_rect.left - s(4),
                        bottom: card.rect.top + s(34),
                    },
                    palette.text,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                );

                // Card Pushpin (open/closed state)
                let (pin_glyph, pin_color) = if note.open {
                    (
                        '\u{E840}',
                        if dark_card {
                            rgb(252, 206, 78)
                        } else {
                            rgb(198, 120, 10)
                        },
                    )
                } else {
                    ('\u{E718}', palette.muted)
                };
                state
                    .icons
                    .draw(dc, pin_glyph, card.pin_rect, 14, dpi, pin_color);

                // Card Tag pills + Timestamp
                let pill_y = card.rect.top + s(38);
                let pill_h = s(22);
                let ts_w = s(56);
                let pills_max_x = card.rect.right - pad_x - ts_w - s(6);
                let mut px = card.rect.left + pad_x;
                let pill_labels = card_pill_labels(note);
                let pill_text_color = mix_color(palette.text, palette.paper, 14);
                for (pill_idx, label) in pill_labels.iter().enumerate() {
                    let tw = measure_text(dc, state.fonts.pill, label);
                    let pw = tw + s(14);
                    if px + pw > pills_max_x {
                        if pill_idx > 0 {
                            let rem = format!("+{}", pill_labels.len() - pill_idx);
                            let rw = measure_text(dc, state.fonts.pill, &rem) + s(12);
                            if px + rw <= pills_max_x + s(12) {
                                draw_text(
                                    dc,
                                    state.fonts.pill,
                                    &rem,
                                    RECT {
                                        left: px,
                                        top: pill_y,
                                        right: px + rw,
                                        bottom: pill_y + pill_h,
                                    },
                                    pill_text_color,
                                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                                );
                            }
                        }
                        break;
                    }
                    draw_text(
                        dc,
                        state.fonts.pill,
                        label,
                        RECT {
                            left: px,
                            top: pill_y,
                            right: px + pw,
                            bottom: pill_y + pill_h,
                        },
                        pill_text_color,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                    px += pw + s(6);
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

                // Card Body Preview (clean 2 lines with ellipsis on overflow)
                let body_color = mix_color(palette.text, palette.paper, 16);
                draw_two_line_preview(
                    dc,
                    state.fonts.card_body,
                    &note.preview,
                    RECT {
                        left: card.rect.left + pad_x,
                        top: card.rect.top + s(66),
                        right: card.rect.right - pad_x,
                        bottom: card.rect.bottom - s(8),
                    },
                    body_color,
                    dpi,
                );
            }
            unsafe {
                RestoreDC(dc, grid_saved);
            }
        }

        // Status bar text & action pills
        let noun = if state.visible.len() == 1 {
            "Note"
        } else {
            "Notes"
        };
        let status_text = format!(
            "{} {} | Selected: {}",
            state.visible.len(),
            noun,
            state.selected.len()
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

        for &(action, act_rect, label) in &l.status_actions {
            let color = if action == StatusAction::Delete
                && state.hover == Some(HitTarget::StatusAction(action))
            {
                STATUS_DANGER_TEXT
            } else {
                TEXT_PRIMARY
            };
            draw_text(
                dc,
                state.fonts.small,
                label,
                act_rect,
                color,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }

        unsafe {
            RestoreDC(dc, saved);
        }
        state.buffer.end(target, width, height);
}

fn card_pill_labels(note: &NoteEntry) -> Vec<String> {
    if note.tags.is_empty() {
        vec!["#untagged".to_owned()]
    } else {
        note.tags.iter().map(|t| format!("#{t}")).collect()
    }
}

fn is_dark(color: u32) -> bool {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    (299 * r + 587 * g + 114 * b) / 1000 < 128
}

fn measure_text(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide_text: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    unsafe {
        let prev = SelectObject(dc, font);
        GetTextExtentPoint32W(dc, wide_text.as_ptr(), wide_text.len() as i32, &mut size);
        SelectObject(dc, prev);
    }
    size.cx
}

fn draw_text(dc: HDC, font: HFONT, text: &str, mut rect: RECT, color: u32, flags: u32) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let mut wide_text: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let prev = SelectObject(dc, font);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            wide_text.as_mut_ptr(),
            wide_text.len() as i32,
            &mut rect,
            flags,
        );
        SelectObject(dc, prev);
    }
}

fn draw_two_line_preview(
    dc: HDC,
    font: HFONT,
    text: &str,
    rect: RECT,
    color: u32,
    dpi: u32,
) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let avail_w = rect.right - rect.left;
    let line_h = scale(19, dpi);
    let mut line1_end = 0usize;
    let mut split_idx = 0usize;
    let mut offset = 0usize;

    for word in text.split_inclusive(' ') {
        let candidate_end = offset + word.len();
        let trimmed = text[..candidate_end].trim_end();
        if measure_text(dc, font, trimmed) <= avail_w {
            line1_end = trimmed.len();
            split_idx = candidate_end;
        } else {
            break;
        }
        offset = candidate_end;
    }

    if line1_end == 0 {
        // First word itself is wider than a single line.
        draw_text(
            dc,
            font,
            text,
            RECT {
                bottom: (rect.top + line_h).min(rect.bottom),
                ..rect
            },
            color,
            DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }

    draw_text(
        dc,
        font,
        &text[..line1_end],
        RECT {
            bottom: (rect.top + line_h).min(rect.bottom),
            ..rect
        },
        color,
        DT_SINGLELINE | DT_LEFT | DT_NOPREFIX,
    );

    let rest = text[split_idx..].trim_start();
    if !rest.is_empty() {
        let line2_top = rect.top + line_h;
        if line2_top < rect.bottom {
            draw_text(
                dc,
                font,
                rest,
                RECT {
                    top: line2_top,
                    bottom: (line2_top + line_h).min(rect.bottom),
                    ..rect
                },
                color,
                DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

fn to_dib_pixel(color: u32) -> u32 {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    0xff00_0000 | (r << 16) | (g << 8) | b
}

fn blend_dib(dst: u32, r: u32, g: u32, b: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return dst;
    }
    if a >= 1.0 {
        return 0xff00_0000 | (r << 16) | (g << 8) | b;
    }
    let dr = ((dst >> 16) & 0xff) as f32;
    let dg = ((dst >> 8) & 0xff) as f32;
    let db = (dst & 0xff) as f32;
    let inv = 1.0 - a;
    let nr = (r as f32 * a + dr * inv + 0.5).clamp(0.0, 255.0) as u32;
    let ng = (g as f32 * a + dg * inv + 0.5).clamp(0.0, 255.0) as u32;
    let nb = (b as f32 * a + db * inv + 0.5).clamp(0.0, 255.0) as u32;
    0xff00_0000 | (nr << 16) | (ng << 8) | nb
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
    let inset = (r.ceil() + border_t.ceil() + 1.0) as i32;
    let ix0 = (rect.left + inset).max(bx0);
    let iy0 = (rect.top + inset).max(by0);
    let ix1 = (rect.right - inset).min(bx1);
    let iy1 = (rect.bottom - inset).min(by1);

    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let half_w = rw * 0.5 - r;
    let half_h = rh * 0.5 - r;
    let stride = width as usize;

    for y in by0..by1 {
        let row = y as usize * stride;
        let py = y as f32 + 0.5;
        let dy = (py - cy).abs() - half_h;
        let inside_inner_y = y >= iy0 && y < iy1;

        for x in bx0..bx1 {
            if inside_inner_y && x == ix0 && ix0 < ix1 {
                pixels[row + ix0 as usize..row + ix1 as usize].fill(fill_dib);
                // Jump over interior span directly handled above.
                continue;
            }
            if inside_inner_y && x > ix0 && x < ix1 {
                continue;
            }
            let px = x as f32 + 0.5;
            let dx = (px - cx).abs() - half_w;
            let dist = if dx > 0.0 && dy > 0.0 {
                (dx * dx + dy * dy).sqrt() - r
            } else {
                dx.max(dy) - r
            };
            let outer_cov = (0.5 - dist).clamp(0.0, 1.0);
            if outer_cov <= 0.0 {
                continue;
            }
            let idx = row + x as usize;
            let mut out = pixels[idx];
            if let Some((br, bg, bb, bt)) = border_info {
                let inner_cov = (0.5 - (dist + bt)).clamp(0.0, 1.0);
                if inner_cov > 0.0 {
                    out = blend_dib(out, fr, fg, fb, inner_cov);
                }
                let ring_cov = (outer_cov - inner_cov).max(0.0);
                if ring_cov > 0.0 {
                    out = blend_dib(out, br, bg, bb, ring_cov);
                }
            } else {
                out = blend_dib(out, fr, fg, fb, outer_cov);
            }
            pixels[idx] = out;
        }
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

pub fn extract_preview(text: &str) -> String {
    let start = tags::body_start(text);
    let body = text.get(start..).unwrap_or("");
    let limit = body
        .char_indices()
        .take_while(|&(idx, _)| idx < 1024)
        .last()
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let sample = &body[..limit];

    let mut out = String::new();
    for line in sample.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.trim_start_matches('#').trim_start();
        let cleaned = if cleaned.is_empty() { trimmed } else { cleaned };
        for word in cleaned.split_whitespace() {
            if !out.is_empty() {
                if out.chars().count() >= 180 {
                    return out;
                }
                out.push(' ');
            }
            out.push_str(word);
        }
        if out.chars().count() >= 180 {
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
}

struct Form {
    initial: String,
    label: String,
    options: Option<SettingsOptions>,
    result: Option<(String, SettingsOptions)>,
    done: bool,
}

fn form(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    options: Option<SettingsOptions>,
) -> Option<(String, SettingsOptions)> {
    let mut state = Box::new(RefCell::new(Form {
        initial: initial.to_owned(),
        label: label.to_owned(),
        options,
        result: None,
        done: false,
    }));
    let hwnd = create_window(
        FORM,
        title,
        owner,
        if options.is_some() { 520 } else { 360 },
        if options.is_some() { 212 } else { 150 },
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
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
            if message.message == WM_KEYDOWN
                && IsChild(hwnd, message.hwnd) != 0
                && matches!(message.wParam as u16, 13 | 27)
            {
                SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    if message.wParam == 13 { IDOK } else { IDCANCEL } as WPARAM,
                    0,
                );
            } else if IsDialogMessageW(hwnd, &message) == 0 {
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
    let Some((root, resistant, normal_taskbar)) = with_app(|app| {
        (
            app.store.root.clone(),
            app.store.resistant,
            app.store.normal_taskbar,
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
        }),
    ) else {
        return;
    };
    if let Some(Err(err)) = with_app(|app| {
        app.configure(
            PathBuf::from(value.trim()),
            options.resistant,
            options.normal_taskbar,
        )
    }) {
        error(owner, err);
    }
}

thread_local! { static UI_FONTS: RefCell<Fonts> = RefCell::new(Fonts::default()); }

fn apply_form_font(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let font = UI_FONTS.with(|cache| cache.borrow_mut().get(dpi, 0, 0));
    unsafe {
        let mut child = GetWindow(hwnd, GW_CHILD);
        while !child.is_null() {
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
            if let Some(state) = form_state(hwnd) {
                let state = state.borrow();
                child(hwnd, w!("STATIC"), &state.label, 0, 0, LABEL);
                child(
                    hwnd,
                    w!("EDIT"),
                    &state.initial,
                    ES_AUTOHSCROLL as u32 | WS_TABSTOP,
                    WS_EX_CLIENTEDGE,
                    VALUE,
                );
                if let Some(options) = state.options {
                    button(
                        hwnd,
                        "Keep normal windows visible on Show Desktop",
                        CHECK,
                        BS_AUTOCHECKBOX as u32,
                    );
                    button(
                        hwnd,
                        "Show taskbar icon in normal window mode",
                        TASKBAR_CHECK,
                        BS_AUTOCHECKBOX as u32,
                    );
                    button(hwnd, "Browse\u{2026}", BROWSE, 0);
                    unsafe {
                        SendMessageW(
                            item(hwnd, TASKBAR_CHECK),
                            BM_SETCHECK,
                            usize::from(options.normal_taskbar),
                            0,
                        );
                    }
                    sync_settings_checks(hwnd, options.resistant, options.normal_taskbar);
                }
                button(hwnd, "OK", IDOK as u16, BS_DEFPUSHBUTTON as u32);
                button(hwnd, "Cancel", IDCANCEL as u16, 0);
            }
            apply_form_font(hwnd);
            form_layout(hwnd);
            return 0;
        }
        WM_COMMAND => {
            if let Some(state) = form_state(hwnd) {
                match wp as u16 {
                    value if value == IDOK as u16 => {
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
            return 0;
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

fn form_state(hwnd: HWND) -> Option<&'static RefCell<Form>> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Form>;
    unsafe { ptr.as_ref() }
}

fn form_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |value| scale(value, dpi);
    let rect = client_rect(hwnd);
    let settings = !item(hwnd, BROWSE).is_null();
    move_control(hwnd, LABEL, s(12), s(12), rect.right - s(24), s(18));
    move_control(
        hwnd,
        VALUE,
        s(12),
        s(34),
        rect.right - s(if settings { 108 } else { 24 }),
        s(24),
    );
    if settings {
        move_control(hwnd, BROWSE, rect.right - s(89), s(34), s(77), s(24));
        move_control(hwnd, CHECK, s(12), s(65), rect.right - s(24), s(23));
        move_control(hwnd, TASKBAR_CHECK, s(12), s(91), rect.right - s(24), s(23));
    }
    move_control(
        hwnd,
        IDOK as u16,
        rect.right - s(168),
        rect.bottom - s(35),
        s(74),
        s(25),
    );
    move_control(
        hwnd,
        IDCANCEL as u16,
        rect.right - s(86),
        rect.bottom - s(35),
        s(74),
        s(25),
    );
}

fn browse(owner: HWND, initial: &Path, label: &str) -> Option<PathBuf> {
    unsafe extern "system" fn initialize(hwnd: HWND, msg: u32, _: LPARAM, initial: LPARAM) -> i32 {
        if msg == BFFM_INITIALIZED {
            unsafe {
                SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, initial);
            }
        }
        0
    }
    let initial = wide(initial);
    let label = wide(label);
    let setup = BROWSEINFOW {
        hwndOwner: owner,
        lpszTitle: label.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: Some(initialize),
        lParam: initial.as_ptr() as LPARAM,
        ..Default::default()
    };
    unsafe {
        let result = SHBrowseForFolderW(&setup);
        if result.is_null() {
            return None;
        }
        let mut path = vec![0; 32768];
        let ok = SHGetPathFromIDListEx(result, path.as_mut_ptr(), path.len() as u32, 0);
        CoTaskMemFree(result.cast());
        if ok == 0 {
            return None;
        }
        let len = path
            .iter()
            .position(|&value| value == 0)
            .unwrap_or(path.len());
        Some(PathBuf::from(OsString::from_wide(&path[..len])))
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
            extract_preview(text),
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
                preview: "Quick reminder to check the build specs and upload the latest build to staging.".to_owned(),
                modified: None,
                timestamp: "2m ago".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("saddo sad.md"),
                title: "saddo sad".to_owned(),
                tags: vec!["scratchpad".to_owned()],
                color: rgb(146, 206, 250),
                open: false,
                preview: "Refining the backend parser logic. Need to test with edge cases.".to_owned(),
                modified: None,
                timestamp: "1h ago".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("you are him.md"),
                title: "you are him".to_owned(),
                tags: vec!["work".to_owned(), "urgent".to_owned()],
                color: rgb(252, 134, 132),
                open: false,
                preview: "Review feedback from the dev lead and prepare the sprint demo.".to_owned(),
                modified: None,
                timestamp: "Oct 12".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("Grocery list.md"),
                title: "Grocery list".to_owned(),
                tags: Vec::new(),
                color: rgb(164, 240, 146),
                open: false,
                preview: "Milk, Bread, Eggs, Coffee, Fruit, Olive Oil".to_owned(),
                modified: None,
                timestamp: "Oct 11".to_owned(),
            },
            NoteEntry {
                path: PathBuf::from("ideas!.md"),
                title: "ideas!".to_owned(),
                tags: Vec::new(),
                color: rgb(252, 196, 128),
                open: false,
                preview: "UI grid layouts, tag colors, GDI rendering optimizations and smooth scrolling".to_owned(),
                modified: None,
                timestamp: "Oct 10".to_owned(),
            },
        ];
        state.tag_rows = vec![
            TagRow {
                filter: TagFilter::All,
                label: "All notes".to_owned(),
                count: 5,
            },
            TagRow {
                filter: TagFilter::Tag("work".to_owned()),
                label: "work".to_owned(),
                count: 2,
            },
            TagRow {
                filter: TagFilter::Tag("urgent".to_owned()),
                label: "urgent".to_owned(),
                count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("important".to_owned()),
                label: "important".to_owned(),
                count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("todo".to_owned()),
                label: "todo".to_owned(),
                count: 1,
            },
            TagRow {
                filter: TagFilter::Tag("scratchpad".to_owned()),
                label: "scratchpad".to_owned(),
                count: 0,
            },
            TagRow {
                filter: TagFilter::Untagged,
                label: "untagged".to_owned(),
                count: 2,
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
                520,
                212,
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
}
