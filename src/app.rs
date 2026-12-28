use crate::{
    appearance,
    editor::{self, *},
    icons::Icons,
    images::{self, Images},
    manager,
    storage::{self, MIN_OPACITY, Mode, State, Store, Watcher},
    tags,
    win::*,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::c_void,
    fs, io,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::*, ProcessStatus::*, Threading::*},
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            Controls::MARGINS,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    w,
};

const NOTE_CLASS: *const u16 = w!("tackmd.Note");
const NOTE_STYLE: u32 = WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX;
const RESIZE_MARGIN_DIP: i32 = 8;
const MAX_SCRATCH_BYTES: i32 = 600 * 1024;
const MAX_SCRATCH_PIXELS: i32 = MAX_SCRATCH_BYTES / 4;
const CONTROL_CLASS: *const u16 = w!("tackmd.Controller");
const TRAY: u32 = WM_APP + 1;
const CLOSE_NOTE: u32 = WM_APP + 2;
const STATE_DIRTY: u32 = WM_APP + 3;
const CONTEXT: u32 = WM_APP + 4;
const SHOW_MODE: u32 = WM_APP + 5;
const SAVE_NOW: u32 = WM_APP + 6;
const BENCH_COMMAND: u32 = WM_APP + 7;
const BENCH_RESULT: u32 = WM_APP + 8;
const FOREGROUND_CHANGED: u32 = WM_APP + 9;
const OPEN_MANAGER: u32 = WM_APP + 10;
const NEW_NOTE: u32 = WM_APP + 11;
const REFRESH_MANAGER: u32 = WM_APP + 12;
const SAVE_TIMER: usize = 1;
const CARET_TIMER: usize = 2;
const IDLE_TIMER: usize = 2;
const WATCH_TIMER: usize = 3;
const BENCH_TIMER: usize = 4;
const EXIT_RETRY_TIMER: usize = 5;
const DESKTOP_TIMER: usize = 6;
const HOTKEY: i32 = 1;
const MENU_NEW: u32 = 10;
const MENU_MANAGER: u32 = 11;
const MENU_ALL: u32 = 12;
const MENU_SETTINGS: u32 = 13;
const MENU_EXIT: u32 = 14;
const NIN_KEY_SELECT: u32 = NIN_SELECT + 1;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static GDI: RefCell<Gdi> = RefCell::new(Gdi::default());
}

pub fn with_app<T>(action: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|cell| Some(action(cell.try_borrow_mut().ok()?.as_mut()?)))
}

#[derive(Default)]
struct Gdi {
    fonts: Fonts,
    brushes: Brushes,
    images: Images,
    icons: Icons,
    layout: Layout,
    scratch: Scratch,
}

struct Scratch {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    width: i32,
    height: i32,
    last: Option<Instant>,
}
impl Default for Scratch {
    fn default() -> Self {
        Self {
            dc: null_mut(),
            bitmap: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
            last: None,
        }
    }
}
impl Scratch {
    fn begin(&mut self, target: HDC, rect: RECT, inner: RECT) -> Option<(HDC, HGDIOBJ)> {
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width <= 0
            || height <= 0
            || i64::from(width) * i64::from(height) * 4 > i64::from(MAX_SCRATCH_BYTES)
        {
            return None;
        }
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(target);
            }
            if self.dc.is_null() {
                return None;
            }
            if self.bitmap.is_null()
                || self.bits.is_null()
                || self.width != width
                || self.height < height
            {
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                    self.bitmap = null_mut();
                    self.bits = null_mut();
                    self.width = 0;
                    self.height = 0;
                }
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
                let bitmap =
                    CreateDIBSection(target, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if bitmap.is_null() || bits.is_null() {
                    if !bitmap.is_null() {
                        DeleteObject(bitmap);
                    }
                    return None;
                }
                self.bitmap = bitmap;
                self.bits = bits.cast();
                self.width = width;
                self.height = height;
            }
            let covered = intersect_rect(rect, inner);
            let stride = width as usize;
            if covered.left >= covered.right || covered.top >= covered.bottom {
                std::ptr::write_bytes(self.bits, 0, stride * height as usize);
            } else if covered.left != rect.left
                || covered.top != rect.top
                || covered.right != rect.right
                || covered.bottom != rect.bottom
            {
                let top_h = (covered.top - rect.top) as usize;
                let bot_y = (covered.bottom - rect.top) as usize;
                let left_w = (covered.left - rect.left) as usize;
                let right_x = (covered.right - rect.left) as usize;
                if top_h > 0 {
                    std::ptr::write_bytes(self.bits, 0, top_h * stride);
                }
                if bot_y < height as usize {
                    std::ptr::write_bytes(
                        self.bits.add(bot_y * stride),
                        0,
                        (height as usize - bot_y) * stride,
                    );
                }
                if left_w > 0 || right_x < stride {
                    for y in top_h..bot_y {
                        let row = self.bits.add(y * stride);
                        if left_w > 0 {
                            std::ptr::write_bytes(row, 0, left_w);
                        }
                        if right_x < stride {
                            std::ptr::write_bytes(row.add(right_x), 0, stride - right_x);
                        }
                    }
                }
            }
            let previous = SelectObject(self.dc, self.bitmap);
            SetViewportOrgEx(self.dc, -rect.left, -rect.top, null_mut());
            self.last = Some(Instant::now());
            Some((self.dc, previous))
        }
    }
    fn premultiply(&mut self, strip: RECT, region: RECT, alpha: u8) {
        if self.bits.is_null() {
            return;
        }
        let region = intersect_rect(strip, region);
        if region.left >= region.right || region.top >= region.bottom {
            return;
        }
        unsafe {
            GdiFlush();
        }
        let stride = (strip.right - strip.left) as usize;
        let strip_h = (strip.bottom - strip.top) as usize;
        let x0 = (region.left - strip.left) as usize;
        let x1 = (region.right - strip.left) as usize;
        let y0 = (region.top - strip.top) as usize;
        let y1 = (region.bottom - strip.top) as usize;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.bits, stride * strip_h) };
        if alpha == 255 {
            for y in y0..y1 {
                for px in &mut pixels[y * stride + x0..y * stride + x1] {
                    *px |= 0xff00_0000;
                }
            }
        } else {
            let a = u32::from(alpha);
            let a_shifted = a << 24;
            for y in y0..y1 {
                for px in &mut pixels[y * stride + x0..y * stride + x1] {
                    let p = *px;
                    let bt = (p & 0xff) * a + 128;
                    let b = (bt + (bt >> 8)) >> 8;
                    let gt = ((p >> 8) & 0xff) * a + 128;
                    let g = (gt + (gt >> 8)) >> 8;
                    let rt = ((p >> 16) & 0xff) * a + 128;
                    let r = (rt + (rt >> 8)) >> 8;
                    *px = b | (g << 8) | (r << 16) | a_shifted;
                }
            }
        }
    }
    fn end(&mut self, target: HDC, rect: RECT, previous: HGDIOBJ) {
        unsafe {
            BitBlt(
                target,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                self.dc,
                rect.left,
                rect.top,
                SRCCOPY,
            );
            SetViewportOrgEx(self.dc, 0, 0, null_mut());
            SelectObject(self.dc, previous);
        }
    }
    fn idle(&mut self) {
        if self
            .last
            .is_some_and(|last| last.elapsed() >= Duration::from_millis(600))
        {
            *self = Self::default();
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        unsafe {
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

struct TitleEdit {
    text: String,
    cursor: usize,
    anchor: usize,
    scroll: i32,
    dragging: bool,
    high_surrogate: u16,
}

impl TitleEdit {
    fn new(title: &str) -> Self {
        Self {
            text: title.to_owned(),
            cursor: title.len(),
            anchor: 0,
            scroll: 0,
            dragging: false,
            high_surrogate: 0,
        }
    }
    fn selection(&self) -> std::ops::Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }
    fn select(&mut self, position: usize, extend: bool) {
        self.cursor = position.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        if !extend {
            self.anchor = self.cursor;
        }
    }
    fn character(&self, from: usize, forward: bool) -> usize {
        if forward {
            from + self.text[from..].chars().next().map_or(0, char::len_utf8)
        } else {
            from - self.text[..from]
                .chars()
                .next_back()
                .map_or(0, char::len_utf8)
        }
    }
    fn word(&self, from: usize, forward: bool) -> usize {
        let mut end = from;
        let space = |offset: usize| {
            self.text[offset..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
        };
        if forward {
            while end < self.text.len() && !space(end) {
                end = self.character(end, true);
            }
            while end < self.text.len() && space(end) {
                end = self.character(end, true);
            }
        } else {
            while end > 0 && space(self.character(end, false)) {
                end = self.character(end, false);
            }
            while end > 0 && !space(self.character(end, false)) {
                end = self.character(end, false);
            }
        }
        end
    }
    fn replace(&mut self, range: std::ops::Range<usize>, inserted: &str) -> bool {
        let clean: String = inserted.chars().filter(|c| !c.is_control()).collect();
        if range.is_empty() && clean.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), &clean);
        self.select(range.start + clean.len(), false);
        true
    }
    fn insert(&mut self, inserted: &str) -> bool {
        let range = self.selection();
        self.replace(range, inserted)
    }
    fn copy(&self, hwnd: HWND) {
        let range = self.selection();
        if !range.is_empty() {
            editor::set_clipboard_text(hwnd, &self.text[range]);
        }
    }
}

struct Note {
    controller: HWND,
    path: PathBuf,
    title: String,
    title_edit: Option<TitleEdit>,
    state: State,
    editor: Editor,
    dpi: u32,
    focused: bool,
    has_caret: bool,
    caret_bitmap: HBITMAP,
    caret_visible: bool,
    caret_rect: Option<RECT>,
    desktop: HWND,
    resistant: bool,
    normal_taskbar: bool,
    pending_mode: bool,
    over_desktop: bool,
    dirty: bool,
    state_dirty: bool,
    disk_stamp: Option<(std::time::SystemTime, u64)>,
    image_click: Option<PathBuf>,
    edit_rev: u64,
}

impl Drop for Note {
    fn drop(&mut self) {
        unsafe {
            if self.has_caret {
                DestroyCaret();
            }
            if !self.caret_bitmap.is_null() {
                DeleteObject(self.caret_bitmap);
            }
        }
    }
}

impl Note {
    fn protected(&self) -> bool {
        self.state.mode != Mode::Normal || self.resistant || !self.normal_taskbar
    }
    fn outer_margin(&self) -> i32 {
        scale(RESIZE_MARGIN_DIP, self.dpi)
    }
    fn inner_rect(&self, hwnd: HWND) -> RECT {
        let rect = client_rect(hwnd);
        let margin = self.outer_margin();
        RECT {
            left: margin,
            top: margin,
            right: (rect.right - margin).max(margin),
            bottom: (rect.bottom - margin).max(margin),
        }
    }
    fn alpha_byte(&self) -> u8 {
        let opacity = self.state.opacity.clamp(MIN_OPACITY, 100);
        ((u32::from(opacity) * 255 + 50) / 100).clamp(1, 255) as u8
    }
    fn title_height(&self) -> i32 {
        scale(31, self.dpi)
    }
    fn new_note_button(&self) -> RECT {
        let margin = self.outer_margin();
        RECT {
            left: margin + scale(5, self.dpi),
            top: margin + scale(5, self.dpi),
            right: margin + scale(29, self.dpi),
            bottom: margin + self.title_height(),
        }
    }
    fn title_rect(&self, hwnd: HWND) -> RECT {
        let inner = self.inner_rect(hwnd);
        RECT {
            bottom: inner.top + self.title_height(),
            ..inner
        }
    }
    fn title_label_rect(&self, title_rect: RECT) -> RECT {
        let new_note = self.new_note_button();
        RECT {
            left: new_note.right + scale(5, self.dpi),
            right: title_rect.right - scale(98, self.dpi),
            ..title_rect
        }
    }
    fn title_edit_box_rect(&self, title_rect: RECT) -> RECT {
        let label = self.title_label_rect(title_rect);
        let pad_y = scale(4, self.dpi);
        RECT {
            left: label.left - scale(3, self.dpi),
            top: label.top + pad_y,
            right: label.right + scale(3, self.dpi),
            bottom: label.bottom - pad_y,
        }
    }
    fn disk_stamp(&self) -> Option<(std::time::SystemTime, u64)> {
        let meta = fs::metadata(&self.path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }
    fn disk_text_with_state(&self) -> std::borrow::Cow<'_, str> {
        if self.state_dirty {
            let prefix = self.editor.prefix_for(self.state);
            self.editor
                .disk_text_with_prefix(&prefix)
                .into_owned()
                .into()
        } else {
            self.editor.disk_text()
        }
    }
    fn queue_save(&mut self, hwnd: HWND) {
        self.dirty = true;
        unsafe {
            SetTimer(hwnd, SAVE_TIMER, 400, None);
        }
    }
    fn save(&mut self, hwnd: HWND) -> io::Result<()> {
        unsafe {
            KillTimer(hwnd, SAVE_TIMER);
        }
        if !self.dirty {
            return Ok(());
        }
        let stamp = self.disk_stamp();
        if self.disk_stamp != stamp {
            let current = fs::read_to_string(&self.path);
            let text = self.disk_text_with_state();
            if !matches!(&current, Ok(disk) if disk == text.as_ref()) {
                let parent = self.path.parent().unwrap();
                let conflict_id = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let backup = parent.join(format!("{} (local edits {conflict_id}).md", self.title));
                storage::atomic_write(&backup, text.as_bytes())?;
                if let Ok(current) = current {
                    self.editor.load(current);
                    self.edit_rev = self.edit_rev.wrapping_add(1);
                }
                self.dirty = false;
                self.disk_stamp = stamp;
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
                return Ok(());
            }
        }
        if self.state_dirty {
            self.editor.update_prefix(self.state);
            self.state_dirty = false;
        }
        storage::atomic_write(&self.path, self.editor.disk_text().as_bytes())?;
        self.disk_stamp = self.disk_stamp();
        self.dirty = false;
        unsafe {
            PostMessageW(self.controller, REFRESH_MANAGER, 0, 0);
        }
        Ok(())
    }
    fn save_state(&mut self, hwnd: HWND) -> io::Result<bool> {
        if !self.state_dirty {
            return Ok(false);
        }
        let stamp = self.disk_stamp();
        let current = fs::read_to_string(&self.path)?;
        if self.disk_stamp != stamp && !self.dirty && current != self.editor.disk_text().as_ref() {
            self.editor.load(current.clone());
            self.edit_rev = self.edit_rev.wrapping_add(1);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        let changed = storage::write_frontmatter_state(&self.path, &current, self.state)?;
        self.editor.update_prefix(self.state);
        self.disk_stamp = self.disk_stamp();
        self.state_dirty = false;
        Ok(changed)
    }
    fn reload(&mut self, hwnd: HWND) {
        if self.dirty {
            return;
        }
        let stamp = self.disk_stamp();
        if stamp == self.disk_stamp {
            return;
        }
        if let Ok(text) = fs::read_to_string(&self.path) {
            if text != self.editor.disk_text() {
                self.editor.load(text);
                self.edit_rev = self.edit_rev.wrapping_add(1);
                self.image_click = None;
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            self.disk_stamp = stamp;
        }
    }
}

fn with_note<T>(hwnd: HWND, action: impl FnOnce(&mut Note) -> T) -> Option<T> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Note>;
    if ptr.is_null() {
        return None;
    }
    let mut note = unsafe { &*ptr }.try_borrow_mut().ok()?;
    Some(action(&mut note))
}

pub struct App {
    pub controller: HWND,
    pub store: Store,
    pub manager: HWND,
    notes: BTreeMap<PathBuf, HWND>,
    watcher: Option<Watcher>,
    taskbar_created: u32,
    state_dirty: bool,
    benchmark: Option<Benchmark>,
    exit_pending: bool,
    foreground_hook: HWINEVENTHOOK,
    desktop_focused: bool,
}

struct Benchmark {
    directory: PathBuf,
    kind: BenchmarkKind,
    duration: u32,
    result: PathBuf,
}

pub fn run() {
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    }
    if let Err(error_message) = start() {
        error(null_mut(), error_message);
    }
    GDI.with(|cell| *cell.borrow_mut() = Gdi::default());
    unsafe {
        CoUninitialize();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BenchmarkKind {
    Blank,
    Populated,
    Images,
}

fn registration(class: *const u16, procedure: WNDPROC, style: u32) -> io::Result<()> {
    unsafe {
        let spec = WNDCLASSW {
            style,
            lpfnWndProc: procedure,
            hInstance: GetModuleHandleW(null()),
            hIcon: LoadIconW(GetModuleHandleW(null()), APP_ICON),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&spec) == 0 {
            return Err(last_error());
        }
    }
    Ok(())
}

fn start() -> io::Result<()> {
    registration(CONTROL_CLASS, Some(controller_proc), 0)?;
    registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS)?;
    appearance::register()?;
    manager::register()?;
    let benchmark = match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
    {
        Some("--memory-blank" | "--memory-populated" | "--memory-images") => {
            let args: Vec<_> = std::env::args_os().collect();
            let result = args
                .get(2)
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::other("Supply a memory report path."))?;
            let directory =
                std::env::temp_dir().join(format!("tackmd-memory-{}", std::process::id()));
            fs::create_dir(&directory)?;
            Some(Benchmark {
                directory,
                kind: match args[1].to_str() {
                    Some("--memory-blank") => BenchmarkKind::Blank,
                    Some("--memory-images") => BenchmarkKind::Images,
                    _ => BenchmarkKind::Populated,
                },
                duration: args
                    .get(3)
                    .and_then(|arg| arg.to_str())
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(3500),
                result,
            })
        }
        _ => None,
    };
    let _instance = if benchmark.is_none() {
        let Some(instance) = single_instance()? else {
            return Ok(());
        };
        Some(instance)
    } else {
        None
    };
    let store = if let Some(bench) = &benchmark {
        Store::temporary(bench.directory.clone())
    } else {
        Store::open()?
    };
    let controller = unsafe {
        CreateWindowExW(
            0,
            CONTROL_CLASS,
            w!("tackmd"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if controller.is_null() {
        return Err(last_error());
    }
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let watcher = Watcher::new(&store.root).ok();
    APP.with(|cell| {
        *cell.borrow_mut() = Some(App {
            controller,
            store,
            notes: BTreeMap::new(),
            watcher,
            manager: null_mut(),
            taskbar_created,
            state_dirty: false,
            benchmark,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        })
    });
    let initialized = with_app(|app| app.initialize()).unwrap();
    if initialized.is_ok() {
        message_loop();
    }
    let manager = APP.with(|cell| {
        if let Some(mut app) = cell.borrow_mut().take() {
            app.remove_tray();
            if !app.foreground_hook.is_null() {
                unsafe {
                    UnhookWinEvent(app.foreground_hook);
                }
            }
            let _ = app.close_all(true);
            if let Some(bench) = &app.benchmark {
                app.watcher = None;
                let intended = std::env::temp_dir().canonicalize();
                if let (Ok(intended), Ok(resolved)) = (intended, bench.directory.canonicalize())
                    && resolved.parent() == Some(intended.as_path())
                    && resolved.file_name() == bench.directory.file_name()
                {
                    let _ = fs::remove_dir_all(resolved);
                }
            }
            app.manager
        } else {
            null_mut()
        }
    });
    unsafe {
        if !manager.is_null() {
            DestroyWindow(manager);
        }
        DestroyWindow(controller);
    }
    initialized
}

struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn single_instance() -> io::Result<Option<Instance>> {
    unsafe {
        let handle = CreateMutexW(null(), 0, w!("Local\\tackmd.Instance"));
        let code = GetLastError();
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let instance = Instance(handle);
        if code == ERROR_ALREADY_EXISTS {
            let controller = FindWindowW(CONTROL_CLASS, null());
            if !controller.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(controller, &mut pid);
                AllowSetForegroundWindow(pid);
                PostMessageW(controller, OPEN_MANAGER, 0, 0);
            }
            return Ok(None);
        }
        Ok(Some(instance))
    }
}

fn message_loop() {
    let mut message = MSG::default();
    loop {
        let event = with_app(|app| app.watcher.as_ref().map(Watcher::event)).flatten();
        let (count, handle) = event
            .as_ref()
            .map_or((0, null()), |event| (1, event as *const HANDLE));
        let ready = unsafe {
            MsgWaitForMultipleObjectsEx(count, handle, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if ready == WAIT_FAILED {
            break;
        }
        if count == 1 && ready == WAIT_OBJECT_0 {
            with_app(App::external_changes);
        }
        unsafe {
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if message.message == WM_QUIT {
                    return;
                }
                let manager = with_app(|app| app.manager).unwrap_or(null_mut());
                if manager.is_null() || IsDialogMessageW(manager, &message) == 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

impl App {
    fn initialize(&mut self) -> io::Result<()> {
        self.add_tray();
        self.foreground_hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                null_mut(),
                Some(foreground_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if let Some((kind, duration)) = self
            .benchmark
            .as_ref()
            .map(|bench| (bench.kind, bench.duration))
        {
            for index in 0..20 {
                let path = PathBuf::from(format!("Note {:02}.md", index + 1));
                let mut text = if kind == BenchmarkKind::Blank {
                    String::new()
                } else {
                    benchmark_text(index)
                };
                if kind == BenchmarkKind::Images && index < 15 {
                    let asset = format!("sample-{index}.bmp");
                    benchmark_image(&self.store.root.join(&asset), index as u8)?;
                    text.insert_str(0, &format!("![Sample]({asset})\n\n"));
                }
                fs::write(self.store.root.join(&path), text)?;
                self.show_note(&path, false)?;
            }
            unsafe {
                SetTimer(self.controller, BENCH_TIMER, duration, None);
            }
        } else {
            unsafe {
                RegisterHotKey(
                    self.controller,
                    HOTKEY,
                    MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                    u32::from(b'N'),
                );
            }
            self.restore_notes();
        }
        if self.watcher.is_none() {
            unsafe {
                SetTimer(self.controller, WATCH_TIMER, 2000, None);
            }
        }
        unsafe {
            SetTimer(self.controller, IDLE_TIMER, 1000, None);
        }
        Ok(())
    }

    fn restore_notes(&mut self) {
        let restore = self
            .store
            .states
            .iter()
            .filter(|(_, state)| state.visible)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        for path in restore {
            if let Err(err) = self.show_note(&path, false)
                && err.kind() != io::ErrorKind::NotFound
            {
                error(self.controller, err);
            }
        }
    }

    pub fn show_note(&mut self, relative: &Path, activate: bool) -> io::Result<()> {
        if let Some(&hwnd) = self.notes.get(relative) {
            if activate {
                unsafe {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                }
            }
            return Ok(());
        }
        if !storage::note_filename(relative) {
            return Err(io::Error::other(
                "Choose a Markdown file in the note storage location.",
            ));
        }
        let path = self.store.root.join(relative);
        let file = fs::File::open(&path)?;
        let disk_stamp = file
            .metadata()
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
        use std::io::Read;
        let mut text = String::new();
        (&file)
            .take(u32::MAX as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > u32::MAX as usize {
            return Err(io::Error::other("This Markdown file is too large."));
        }
        let title = relative
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let caption = wide(&title);
        let disk_state = storage::state_from_text(&text);
        let mut state = disk_state.unwrap_or_default();
        let dpi = dpi_for_state(state);
        if state.x == i32::MIN || !on_monitor(state) {
            let work = work_area();
            let index = self.notes.len() as i32;
            let cols = ((work.right - work.left) / scale(108, dpi)).max(1);
            state.x = work.left + scale(25 + (index % cols) * 108, dpi);
            state.y = work.top + scale(34 + (index / cols) * 105, dpi);
            state.w = scale(300, dpi);
            state.h = scale(240, dpi);
            state.x = state.x.min((work.right - state.w).max(work.left));
            state.y = state.y.min((work.bottom - state.h).max(work.top));
        }
        state.visible = true;
        let state_dirty = disk_state != Some(state);
        let mut editor = Editor::new(text);
        editor.select(tags::body_start(&editor.text), false);
        let resistant = self.store.resistant || !self.store.normal_taskbar;
        let note = Note {
            controller: self.controller,
            path,
            title,
            title_edit: None,
            state,
            editor,
            dpi,
            focused: false,
            has_caret: false,
            caret_bitmap: null_mut(),
            caret_visible: false,
            caret_rect: None,
            desktop: null_mut(),
            resistant,
            normal_taskbar: self.store.normal_taskbar,
            pending_mode: true,
            over_desktop: self.desktop_focused
                && (state.mode == Mode::Desktop || state.mode == Mode::Normal && resistant),
            dirty: false,
            state_dirty,
            disk_stamp,
            image_click: None,
            edit_rev: 0,
        };
        let note = Box::into_raw(Box::new(RefCell::new(note)));
        let (wx, wy, ww, wh) = expanded_window_bounds(state, dpi);
        let hwnd = unsafe {
            CreateWindowExW(
                extended_style(state.mode, self.store.normal_taskbar),
                NOTE_CLASS,
                caption.as_ptr(),
                NOTE_STYLE,
                wx,
                wy,
                ww,
                wh,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                note.cast(),
            )
        };
        if hwnd.is_null() {
            unsafe {
                drop(Box::from_raw(note));
            }
            return Err(last_error());
        }
        unsafe {
            SetWindowTextW(hwnd, caption.as_ptr());
        }
        self.notes.insert(relative.to_owned(), hwnd);
        self.store.states.insert(relative.to_owned(), state);
        let actual_dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        if actual_dpi != dpi {
            let (wx, wy, ww, wh) = expanded_window_bounds(state, actual_dpi);
            with_note(hwnd, |note| note.dpi = actual_dpi);
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    wx,
                    wy,
                    ww,
                    wh,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        with_note(hwnd, |note| {
            note.dpi = actual_dpi;
            apply_mode(hwnd, note);
            unsafe {
                DragAcceptFiles(hwnd, 1);
            }
        });
        unsafe {
            ShowWindow(
                hwnd,
                if activate && state.mode != Mode::Desktop {
                    SW_SHOW
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
            if activate && state.mode != Mode::Desktop {
                SetForegroundWindow(hwnd);
            }
        }
        if with_note(hwnd, |note| note.state_dirty) == Some(true) {
            self.mark_state();
        }
        manager::refresh_soon(self.manager);
        Ok(())
    }

    pub fn is_open(&self, relative: &Path) -> bool {
        self.notes.contains_key(relative)
    }

    pub fn hide_note(&mut self, relative: &Path, keep_visible: bool) -> io::Result<()> {
        let Some(&hwnd) = self.notes.get(relative) else {
            return Ok(());
        };
        let state = with_note(hwnd, |note| {
            note.save(hwnd)?;
            capture(hwnd, note);
            note.state.visible = keep_visible;
            note.state_dirty = true;
            note.pending_mode = true;
            note.save_state(hwnd)?;
            Ok::<_, io::Error>(note.state)
        })
        .unwrap()?;
        if keep_visible {
            self.store.states.insert(relative.to_owned(), state);
        } else {
            self.store.states.remove(relative);
        }
        self.notes.remove(relative);
        destroy_note(hwnd);
        GDI.with(|cell| cell.borrow_mut().images.hide(hwnd));
        if self.notes.is_empty() {
            GDI.with(|cell| cell.borrow_mut().images.invalidate());
        }
        manager::refresh_soon(self.manager);
        Ok(())
    }

    fn close_all(&mut self, keep_visible: bool) -> io::Result<()> {
        let paths: Vec<_> = self.notes.keys().cloned().collect();
        for path in paths {
            self.hide_note(&path, keep_visible)?;
        }
        Ok(())
    }

    fn mark_state(&mut self) {
        if self.benchmark.is_some() {
            return;
        }
        self.state_dirty = true;
        unsafe {
            SetTimer(self.controller, SAVE_TIMER, 400, None);
        }
    }

    fn save_state(&mut self) -> io::Result<()> {
        unsafe {
            KillTimer(self.controller, SAVE_TIMER);
        }
        if !self.state_dirty {
            return Ok(());
        }
        let mut changed = false;
        for (path, &hwnd) in &self.notes {
            let (note_changed, state) = with_note(hwnd, |note| {
                let dirty = note.dirty;
                note.save(hwnd)?;
                let state_changed = note.save_state(hwnd)?;
                Ok::<_, io::Error>((dirty || state_changed, note.state))
            })
            .unwrap()?;
            if note_changed {
                changed = true;
            }
            self.store.states.insert(path.clone(), state);
        }
        self.state_dirty = false;
        if changed {
            manager::refresh_soon(self.manager);
        }
        Ok(())
    }

    pub fn new_note(&mut self, title: Option<&str>, tags: &[String]) -> io::Result<PathBuf> {
        use std::io::Write;
        let initial = tags::edit("", tags)
            .map(|(_, line)| line)
            .unwrap_or_default();
        let title = title
            .map(|name| storage::name(name.strip_suffix(".md").unwrap_or(name)))
            .transpose()?;
        for index in 1.. {
            let filename = title.clone().unwrap_or_else(|| {
                if index == 1 {
                    "New note".to_owned()
                } else {
                    format!("New note {index}")
                }
            });
            let path = PathBuf::from(format!("{filename}.md"));
            let absolute = self.store.root.join(&path);
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&absolute)
            {
                Ok(mut file) => {
                    if !initial.is_empty()
                        && let Err(error) = file
                            .write_all(initial.as_bytes())
                            .and_then(|_| file.sync_all())
                    {
                        drop(file);
                        let _ = fs::remove_file(absolute);
                        return Err(error);
                    }
                    drop(file);
                    self.show_note(&path, true)?;
                    manager::refresh_soon(self.manager);
                    return Ok(path);
                }
                Err(err) if title.is_none() && err.kind() == io::ErrorKind::AlreadyExists => {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        unreachable!()
    }

    fn tray_icon(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.controller,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY,
            hIcon: unsafe { LoadIconW(GetModuleHandleW(null()), APP_ICON) },
            ..Default::default()
        };
        let tip = wide("tackmd");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        data
    }

    fn add_tray(&self) {
        let mut data = self.tray_icon();
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &data);
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
    }

    fn remove_tray(&self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.tray_icon());
        }
    }

    fn external_changes(&mut self) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let paths = match watcher.changes() {
            Ok(paths) => paths,
            Err(_) => {
                self.watcher = None;
                unsafe {
                    SetTimer(self.controller, WATCH_TIMER, 2000, None);
                }
                return;
            }
        };
        let is_changed = |path: &Path| {
            paths.as_ref().is_none_or(|paths| {
                paths
                    .iter()
                    .any(|item| item.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            })
        };
        for (path, &hwnd) in &self.notes {
            if is_changed(path) {
                with_note(hwnd, |note| note.reload(hwnd));
            }
        }
        let asset = |path: &Path| {
            path.components()
                .any(|component| component.as_os_str().eq_ignore_ascii_case(".assets"))
                || images::is_image(path)
        };
        if paths
            .as_ref()
            .is_none_or(|paths| paths.iter().any(|path| asset(path)))
        {
            GDI.with(|cell| cell.borrow_mut().images.invalidate());
            for &hwnd in self.notes.values() {
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        if paths
            .as_ref()
            .is_none_or(|paths| paths.iter().any(|path| storage::note_filename(path)))
        {
            manager::refresh_soon(self.manager);
        }
    }

    fn set_all(&mut self) -> io::Result<()> {
        if self.notes.is_empty() {
            for path in storage::note_files(&self.store.root)? {
                self.show_note(&path, false)?;
            }
        } else {
            self.close_all(false)?;
        }
        Ok(())
    }

    pub fn configure(
        &mut self,
        root: PathBuf,
        resistant: bool,
        normal_taskbar: bool,
        preview_lines: u8,
    ) -> io::Result<()> {
        let resistant = resistant || !normal_taskbar;
        let preview_changed = preview_lines != self.store.preview_lines;
        if root != self.store.root {
            // Flush the old root before associating any windows with the new one.
            for &hwnd in self.notes.values() {
                with_note(hwnd, |note| note.save(hwnd)).unwrap()?;
            }
            self.save_state()?;
            self.store
                .configure(root, resistant, normal_taskbar, preview_lines)?;
            for hwnd in std::mem::take(&mut self.notes).into_values() {
                destroy_note(hwnd);
            }
            GDI.with(|cell| cell.borrow_mut().images.invalidate());
            self.watcher = Watcher::new(&self.store.root).ok();
            if self.watcher.is_none() {
                unsafe {
                    SetTimer(self.controller, WATCH_TIMER, 2000, None);
                }
            }
            self.restore_notes();
            manager::refresh_soon(self.manager);
        } else {
            self.store
                .configure(root, resistant, normal_taskbar, preview_lines)?;
            for &hwnd in self.notes.values() {
                with_note(hwnd, |note| {
                    note.resistant = resistant;
                    note.normal_taskbar = normal_taskbar;
                    apply_mode(hwnd, note);
                });
            }
            if preview_changed {
                manager::refresh_soon(self.manager);
            }
        }
        Ok(())
    }

    pub fn edit_tags(&mut self, path: &Path, tags: &[String]) -> io::Result<()> {
        self.edit_tags_with_mtime(path, tags, false)
    }

    fn edit_tags_with_mtime(
        &mut self,
        path: &Path,
        tags: &[String],
        preserve_mtime: bool,
    ) -> io::Result<()> {
        if let Some(&hwnd) = self.notes.get(path) {
            return with_note(hwnd, |note| {
                note.save(hwnd)?;
                note.save_state(hwnd)?;
                note.reload(hwnd);
                let text = note.editor.disk_text().into_owned();
                if let Some((range, value)) = tags::edit(&text, tags) {
                    let mut updated = text;
                    updated.replace_range(range, &value);
                    note.editor.load(updated);
                    note.edit_rev = note.edit_rev.wrapping_add(1);
                    note.editor.select(0, false);
                    if preserve_mtime {
                        storage::atomic_write_preserving_mtime(
                            &note.path,
                            note.editor.disk_text().as_bytes(),
                        )?;
                        note.disk_stamp = note.disk_stamp();
                        note.dirty = false;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                        }
                    } else {
                        note.dirty = true;
                        refresh_editor(hwnd, note, true, false);
                        note.save(hwnd)?;
                    }
                }
                Ok(())
            })
            .unwrap();
        }
        let full = self.store.root.join(path);
        let mut text = fs::read_to_string(&full)?;
        if let Some((range, value)) = tags::edit(&text, tags) {
            text.replace_range(range, &value);
            if preserve_mtime {
                storage::atomic_write_preserving_mtime(&full, text.as_bytes())?;
            } else {
                storage::atomic_write(&full, text.as_bytes())?;
            }
            manager::invalidate_path(self.manager, path);
        }
        Ok(())
    }

    pub fn rename(&mut self, old: &Path, new: &Path) -> io::Result<()> {
        let hwnd = self.notes.get(old).copied();
        if let Some(hwnd) = hwnd {
            with_note(hwnd, |note| {
                note.save(hwnd)?;
                note.save_state(hwnd)?;
                Ok::<_, io::Error>(())
            })
            .unwrap()?;
        }
        let source = wide(self.store.root.join(old));
        let destination = self.store.root.join(new);
        let target = wide(&destination);
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                0,
            )
        } == 0
        {
            return Err(last_error());
        }
        if let Some(state) = self.store.states.remove(old) {
            self.store.states.insert(new.to_owned(), state);
        }
        if let Some(hwnd) = hwnd {
            self.notes.remove(old);
            self.notes.insert(new.to_owned(), hwnd);
            with_note(hwnd, |note| {
                note.path = destination;
                note.disk_stamp = note.disk_stamp();
                note.title = new
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let title = wide(&note.title);
                unsafe {
                    SetWindowTextW(hwnd, title.as_ptr());
                    InvalidateRect(hwnd, null(), 0);
                }
            });
        }
        Ok(())
    }

    pub fn delete(&mut self, path: &Path) -> io::Result<()> {
        if let Some(&hwnd) = self.notes.get(path) {
            with_note(hwnd, |note| note.save(hwnd)).unwrap()?;
        }
        fs::remove_file(self.store.root.join(path))?;
        if let Some(hwnd) = self.notes.remove(path) {
            destroy_note(hwnd);
            GDI.with(|cell| cell.borrow_mut().images.hide(hwnd));
        }
        self.store.states.remove(path);
        Ok(())
    }

    pub fn live_note_meta(&self, path: &Path) -> Option<(State, u64)> {
        let &hwnd = self.notes.get(path)?;
        with_note(hwnd, |note| (note.state, note.edit_rev))
    }

    pub fn live_note_snapshot(&self, path: &Path) -> Option<(State, String)> {
        let &hwnd = self.notes.get(path)?;
        with_note(hwnd, |note| (note.state, note.editor.disk_text().into_owned()))
    }

    pub fn is_pinned(&self, relative: &Path) -> bool {
        if let Some(&hwnd) = self.notes.get(relative) {
            return with_note(hwnd, |note| note.state.pinned).unwrap_or(false);
        }
        fs::read_to_string(self.store.root.join(relative))
            .ok()
            .and_then(|text| storage::state_from_text(&text))
            .is_some_and(|state| state.pinned)
    }

    pub fn set_note_pinned(&mut self, path: &Path, pinned: bool) -> io::Result<()> {
        if let Some(&hwnd) = self.notes.get(path) {
            let state = with_note(hwnd, |note| {
                note.save(hwnd)?;
                if note.state.pinned != pinned {
                    note.state.pinned = pinned;
                    note.state_dirty = true;
                    note.edit_rev = note.edit_rev.wrapping_add(1);
                }
                note.save_state(hwnd)?;
                Ok::<_, io::Error>(note.state)
            })
            .unwrap()?;
            self.store.states.insert(path.to_owned(), state);
            return Ok(());
        }
        let text = fs::read_to_string(self.store.root.join(path))?;
        let mut state = storage::state_from_text(&text).unwrap_or_default();
        if state.pinned != pinned {
            state.pinned = pinned;
            self.store.save_state(path, state)?;
            manager::invalidate_path(self.manager, path);
        }
        if let Some(stored) = self.store.states.get_mut(path) {
            stored.pinned = pinned;
        }
        Ok(())
    }

    pub fn set_note_color(&mut self, path: &Path, color: u32) -> io::Result<()> {
        let color = color & 0x00ff_ffff;
        if let Some(&hwnd) = self.notes.get(path) {
            let state = with_note(hwnd, |note| {
                note.save(hwnd)?;
                if note.state.color != color {
                    note.state.color = color;
                    note.state_dirty = true;
                    note.edit_rev = note.edit_rev.wrapping_add(1);
                    unsafe {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                note.save_state(hwnd)?;
                Ok::<_, io::Error>(note.state)
            })
            .unwrap()?;
            self.store.states.insert(path.to_owned(), state);
            return Ok(());
        }
        let text = fs::read_to_string(self.store.root.join(path))?;
        let mut state = storage::state_from_text(&text).unwrap_or_default();
        state.color = color;
        self.store.save_state(path, state)?;
        manager::invalidate_path(self.manager, path);
        Ok(())
    }

    pub fn rename_or_remove_tag(&mut self, old_tag: &str, new_tag: Option<&str>) -> io::Result<()> {
        let paths = storage::note_files(&self.store.root)?;
        for path in paths {
            let mut tags = if let Some((_, text)) = self.live_note_snapshot(&path) {
                tags::from_text(&text)
            } else {
                storage::read_tags(&self.store.root.join(&path)).unwrap_or_default()
            };
            let Some(pos) = tags.iter().position(|tag| tag == old_tag) else {
                continue;
            };
            tags.remove(pos);
            if let Some(new_tag) = new_tag {
                if !tags.iter().any(|tag| tag == new_tag) {
                    tags.insert(pos, new_tag.to_owned());
                }
            }
            self.edit_tags_with_mtime(&path, &tags, true)?;
        }
        let mut saved = self.store.saved_tags.clone();
        if let Some(pos) = saved.iter().position(|tag| tag == old_tag) {
            saved.remove(pos);
            if let Some(new_tag) = new_tag {
                if !saved.iter().any(|tag| tag == new_tag) {
                    saved.insert(pos, new_tag.to_owned());
                }
            }
        }
        self.store.save_tags(saved)?;
        Ok(())
    }
}

fn work_area() -> RECT {
    let mut rect = RECT::default();
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut rect as *mut RECT).cast(), 0);
    }
    rect
}

fn on_monitor(state: State) -> bool {
    let rect = RECT {
        left: state.x,
        top: state.y,
        right: state.x.saturating_add(state.w.min(48)),
        bottom: state.y.saturating_add(state.h.min(31)),
    };
    unsafe { !MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).is_null() }
}

fn destroy_note(hwnd: HWND) {
    appearance::close_for(hwnd);
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<Note>;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        DestroyWindow(hwnd);
        if !ptr.is_null() {
            drop(Box::from_raw(ptr));
        }
    }
}

unsafe extern "system" fn controller_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match message {
        TRAY => match lp as u16 as u32 {
            WM_CONTEXTMENU | WM_RBUTTONUP => {
                let (x, y) = point(wp as LPARAM);
                let all = with_app(|app| {
                    if app.notes.is_empty() {
                        "Show all notes"
                    } else {
                        "Hide all notes"
                    }
                })
                .unwrap_or("Show all notes");
                let command = popup(
                    hwnd,
                    x,
                    y,
                    &[
                        (10, "New note", 0),
                        (11, "Open note manager\tCtrl+Alt+N", 0),
                        (12, all, 0),
                        (13, "Settings", 0),
                        (0, "", MF_SEPARATOR),
                        (14, "Exit", 0),
                    ],
                );
                menu_command(hwnd, command);
            }
            NIN_SELECT | NIN_KEY_SELECT => menu_command(hwnd, MENU_MANAGER),
            _ => (),
        },
        WM_HOTKEY | OPEN_MANAGER => menu_command(hwnd, MENU_MANAGER),
        NEW_NOTE => menu_command(hwnd, MENU_NEW),
        WM_CLOSE => menu_command(hwnd, MENU_EXIT),
        CLOSE_NOTE => report(
            hwnd,
            with_app(|app| {
                let target = wp as HWND;
                let path = app
                    .notes
                    .iter()
                    .find(|&(_, &window)| window == target)
                    .map(|(path, _)| path.clone());
                if let Some(path) = path {
                    app.hide_note(&path, false)?;
                }
                Ok(())
            }),
        ),
        FOREGROUND_CHANGED => unsafe {
            SetTimer(hwnd, DESKTOP_TIMER, 90, None);
        },
        STATE_DIRTY => {
            with_app(App::mark_state);
        }
        REFRESH_MANAGER => {
            with_app(|app| manager::refresh_soon(app.manager));
        }
        WM_TIMER => match wp {
            SAVE_TIMER => report(hwnd, with_app(App::save_state)),
            IDLE_TIMER => GDI.with(|cell| {
                if let Ok(mut gdi) = cell.try_borrow_mut() {
                    gdi.scratch.idle();
                    gdi.images.idle();
                }
            }),
            WATCH_TIMER => {
                with_app(|app| {
                    app.watcher = Watcher::new(&app.store.root).ok();
                    if app.watcher.is_some() {
                        unsafe {
                            KillTimer(hwnd, WATCH_TIMER);
                        }
                        for &note in app.notes.values() {
                            with_note(note, |item| item.reload(note));
                        }
                    }
                });
            }
            BENCH_TIMER => {
                unsafe {
                    KillTimer(hwnd, BENCH_TIMER);
                }
                if let Some(Err(err)) = with_app(App::measure) {
                    error(hwnd, err);
                }
                menu_command(hwnd, MENU_EXIT);
            }
            DESKTOP_TIMER => {
                unsafe {
                    KillTimer(hwnd, DESKTOP_TIMER);
                }
                with_app(App::sync_desktop);
            }
            EXIT_RETRY_TIMER => {
                unsafe {
                    KillTimer(hwnd, EXIT_RETRY_TIMER);
                }
                menu_command(hwnd, MENU_EXIT);
            }
            _ => (),
        },
        BENCH_COMMAND => {
            with_app(|app| {
                if app.benchmark.is_some()
                    && let Some(note) = app.notes.values().nth(wp).copied()
                {
                    with_note(note, |note_data| {
                        note_data.state.mode = match lp {
                            0 => Mode::Desktop,
                            2 => Mode::Top,
                            _ => Mode::Normal,
                        };
                        note_data.resistant = lp == 3;
                        apply_mode(note, note_data);
                    });
                }
            });
        }
        BENCH_RESULT => {
            if let Some(Err(err)) = with_app(App::measure) {
                error(hwnd, err);
            }
        }
        _ => {
            let restored = with_app(|app| {
                if message != app.taskbar_created {
                    return false;
                }
                app.add_tray();
                for &note in app.notes.values() {
                    with_note(note, |item| {
                        if item.protected() {
                            apply_mode(note, item);
                        }
                    });
                }
                true
            })
            .unwrap_or(false);
            if !restored {
                return unsafe { DefWindowProcW(hwnd, message, wp, lp) };
            }
        }
    }
    0
}

fn report(hwnd: HWND, result: Option<io::Result<()>>) {
    if let Some(Err(err)) = result {
        error(hwnd, err);
    }
}

fn menu_command(hwnd: HWND, command: u32) {
    match command {
        MENU_NEW => report(hwnd, with_app(|app| app.new_note(None, &[]).map(|_| ()))),
        MENU_MANAGER => {
            manager::open();
        }
        MENU_ALL => report(hwnd, with_app(App::set_all)),
        MENU_SETTINGS => manager::settings(hwnd),
        MENU_EXIT => {
            let result = with_app(|app| {
                if app.exit_pending {
                    return Ok(false);
                }
                app.exit_pending = true;
                let result: io::Result<bool> = (|| {
                    for &note in app.notes.values() {
                        with_note(note, |item| item.save(note)).unwrap()?;
                    }
                    app.save_state()?;
                    Ok(true)
                })();
                if result.is_err() {
                    app.exit_pending = false;
                }
                result
            });
            match result {
                Some(Ok(true)) => unsafe {
                    UnregisterHotKey(hwnd, HOTKEY);
                    PostQuitMessage(0);
                },
                Some(Err(err)) => error(hwnd, err),
                None => unsafe {
                    SetTimer(hwnd, EXIT_RETRY_TIMER, 100, None);
                },
                _ => (),
            }
        }
        _ => (),
    }
}

impl App {
    fn measure(&mut self) -> io::Result<()> {
        let Some(bench) = &self.benchmark else {
            return Ok(());
        };
        let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            ..Default::default()
        };
        if unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
                counters.cb,
            )
        } == 0
        {
            return Err(last_error());
        }
        let visible = self
            .notes
            .values()
            .filter(|&&note| unsafe { IsWindowVisible(note) != 0 && IsIconic(note) == 0 })
            .count();
        let private = counters.PrivateWorkingSetSize;
        let (thumbnails, thumbnail_bytes) = GDI.with(|cell| cell.borrow().images.usage());
        fs::write(
            &bench.result,
            format!(
                "notes={}\nvisible={}\nprivate_working_set_bytes={}\nworking_set_bytes={}\nprivate_commit_bytes={}\nthumbnail_count={thumbnails}\nthumbnail_bytes={thumbnail_bytes}\n",
                self.notes.len(),
                visible,
                private,
                counters.WorkingSetSize,
                counters.PrivateUsage
            ),
        )
    }
}

fn benchmark_text(index: usize) -> String {
    let mut text = format!("# Note {}\n\n", index + 1);
    let paragraph = "## Work in progress\n- [ ] Review **bold**, *italic*, and ***both*** today.\n- [x] Mark ~~obsolete~~ tasks complete.\n1. Check the `build` output.\n2. Read [docs](https://example.org/docs).\n- Record what changed and the next step.\n\n";
    while text.len() < 5000 {
        text.push_str(paragraph);
    }
    text
}

fn benchmark_image(path: &Path, seed: u8) -> io::Result<()> {
    use std::io::Write;
    const WIDTH: u32 = 1024;
    const HEIGHT: u32 = 600;
    const HEADER: u32 = 54;
    let mut file = io::BufWriter::new(fs::File::create(path)?);
    let pixel_bytes = WIDTH * HEIGHT * 3;
    let mut header = [0_u8; HEADER as usize];
    header[..2].copy_from_slice(b"BM");
    for (index, value) in [
        (2, pixel_bytes + HEADER),
        (10, HEADER),
        (14, 40),
        (18, WIDTH),
        (22, HEIGHT),
        (34, pixel_bytes),
    ] {
        header[index..index + 4].copy_from_slice(&value.to_le_bytes());
    }
    header[26] = 1;
    header[28] = 24;
    file.write_all(&header)?;
    let mut row = [0_u8; WIDTH as usize * 3];
    for y in 0..HEIGHT {
        for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[seed.wrapping_mul(15), (y / 3) as u8, (x / 4) as u8]);
        }
        file.write_all(&row)?;
    }
    file.flush()
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    with_app(|app| unsafe {
        PostMessageW(app.controller, FOREGROUND_CHANGED, 0, 0);
    });
}

fn extended_style(mode: Mode, taskbar: bool) -> u32 {
    if mode == Mode::Normal && taskbar {
        WS_EX_APPWINDOW
    } else {
        WS_EX_TOOLWINDOW
    }
}

impl App {
    fn sync_desktop(&mut self) {
        let foreground = unsafe { GetForegroundWindow() };
        let host = desktop_host();
        let foreground_owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
        let on_note = self.notes.values().any(|&hwnd| {
            hwnd == foreground_owner && with_note(hwnd, |note| note.protected()) == Some(true)
        });
        self.desktop_focused = !foreground.is_null()
            && (foreground == host
                || foreground == unsafe { GetShellWindow() }
                || self.desktop_focused && on_note);
        for &hwnd in self.notes.values() {
            with_note(hwnd, |note| {
                let over_desktop =
                    self.desktop_focused && note.state.mode != Mode::Top && note.protected();
                if note.over_desktop != over_desktop || note.state.mode == Mode::Desktop {
                    note.over_desktop = over_desktop;
                    apply_mode(hwnd, note);
                }
            });
        }
    }
}

fn desktop_overlay(hwnd: HWND) -> HWND {
    // Keep the desktop overlay below permanent topmost windows. Explorer can
    // raise Progman to the front of the non-topmost band while showing it.
    let mut window = unsafe { GetTopWindow(null_mut()) };
    let mut last = HWND_TOPMOST;
    while !window.is_null() {
        if unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST == 0 {
            break;
        }
        if window != hwnd {
            last = window;
        }
        window = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    last
}

fn desktop_host() -> HWND {
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            if !FindWindowExW(hwnd, null_mut(), w!("SHELLDLL_DefView"), null()).is_null() {
                *(data as *mut HWND) = hwnd;
                return 0;
            }
        }
        1
    }
    let mut host: HWND = null_mut();
    unsafe {
        EnumWindows(Some(find), (&mut host as *mut HWND) as LPARAM);
    }
    if host.is_null() {
        unsafe { GetShellWindow() }
    } else {
        host
    }
}

fn desktop_order(hwnd: HWND, host: HWND) -> HWND {
    // Place just above the desktop host when there is a normal window to anchor
    // after. Keep the window top-level so Explorer cannot destroy it on restart.
    if host.is_null() {
        return HWND_BOTTOM;
    }
    let mut previous = unsafe { GetWindow(host, GW_HWNDPREV) };
    while !previous.is_null() {
        let mut class = [0_u16; 16];
        let length = unsafe { GetClassNameW(previous, class.as_mut_ptr(), class.len() as i32) };
        let known = length > 0
            && class[..length as usize]
                .iter()
                .copied()
                .eq("tackmd.Note".encode_utf16())
            && unsafe { GetWindowThreadProcessId(previous, null_mut()) == GetCurrentThreadId() };
        let pinned =
            known && with_note(previous, |note| note.state.mode == Mode::Desktop) == Some(true);
        if previous != hwnd
            && !pinned
            && unsafe {
                IsWindowVisible(previous) != 0
                    && IsIconic(previous) == 0
                    && GetWindowLongW(previous, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0
            }
        {
            return previous;
        }
        previous = unsafe { GetWindow(previous, GW_HWNDPREV) };
    }
    HWND_BOTTOM
}

fn apply_mode(hwnd: HWND, note: &mut Note) {
    note.pending_mode = true;
    note.over_desktop &= note.state.mode != Mode::Top && note.protected();
    note.desktop = if note.state.mode == Mode::Desktop {
        desktop_host()
    } else {
        null_mut()
    };
    let z = match note.state.mode {
        Mode::Top => HWND_TOPMOST,
        Mode::Normal => HWND_NOTOPMOST,
        Mode::Desktop => desktop_order(hwnd, note.desktop),
    };
    unsafe {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let current = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let next = (current & !(WS_EX_APPWINDOW | WS_EX_TOOLWINDOW))
            | extended_style(note.state.mode, note.normal_taskbar);
        if current != next {
            let visible = IsWindowVisible(hwnd) != 0;
            if visible {
                ShowWindow(hwnd, SW_HIDE);
            }
            SetWindowLongW(hwnd, GWL_EXSTYLE, next as i32);
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                flags | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
            if visible {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            configure_dwm(hwnd);
        }
        if note.over_desktop {
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(hwnd, desktop_overlay(hwnd), 0, 0, 0, 0, flags);
        } else {
            if note.state.mode == Mode::Desktop {
                SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            }
            SetWindowPos(hwnd, z, 0, 0, 0, 0, flags);
        }
        InvalidateRect(hwnd, null(), 0);
    }
    note.pending_mode = false;
}

fn intersect_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn dpi_for_state(state: State) -> u32 {
    if state.x != i32::MIN {
        let rect = RECT {
            left: state.x,
            top: state.y,
            right: state.x.saturating_add(state.w.max(1)),
            bottom: state.y.saturating_add(state.h.max(1)),
        };
        unsafe {
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
            if !monitor.is_null() {
                let mut dpi_x = 96;
                let mut dpi_y = 96;
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) >= 0 {
                    return dpi_x.max(96);
                }
            }
        }
    }
    unsafe { GetDpiForSystem() }.max(96)
}

fn expanded_window_bounds(state: State, dpi: u32) -> (i32, i32, i32, i32) {
    let margin = scale(RESIZE_MARGIN_DIP, dpi);
    (
        state.x - margin,
        state.y - margin,
        state.w + margin * 2,
        state.h + margin * 2,
    )
}

fn configure_dwm(hwnd: HWND) {
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let corner = DWMWCP_DONOTROUND;
    let border = DWMWA_COLOR_NONE;
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub fn theme_color(theme: u8) -> u32 {
    match theme {
        1 => rgb(247, 247, 246),
        2 => rgb(37, 39, 44),
        3 => rgb(253, 230, 237),
        4 => rgb(229, 245, 224),
        5 => rgb(229, 239, 253),
        6 => rgb(238, 229, 252),
        _ => rgb(255, 246, 194),
    }
}

fn update_note_color(hwnd: HWND, note: &mut Note, color: u32) {
    let color = color & 0x00ff_ffff;
    if note.state.color != color {
        note.state.color = color;
        note.state_dirty = true;
        note.edit_rev = note.edit_rev.wrapping_add(1);
        unsafe {
            PostMessageW(note.controller, STATE_DIRTY, 0, 0);
            PostMessageW(note.controller, REFRESH_MANAGER, 0, 0);
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

pub fn set_note_theme(hwnd: HWND, theme: u8) {
    let color = theme_color(theme);
    with_note(hwnd, |note| update_note_color(hwnd, note, color));
}

pub fn set_note_custom_color(hwnd: HWND, color: u32) {
    with_note(hwnd, |note| update_note_color(hwnd, note, color));
}

pub fn set_note_opacity(hwnd: HWND, opacity: u8, commit: bool) {
    let changed = with_note(hwnd, |note| {
        let previous = note.state.opacity;
        let next = opacity.clamp(MIN_OPACITY, 100);
        note.state.opacity = next;
        if note.focused && (previous < 100) != (next < 100) {
            focus_caret(hwnd, note);
        }
        if commit {
            note.state_dirty = true;
            unsafe {
                PostMessageW(note.controller, STATE_DIRTY, 0, 0);
            }
        }
        if previous != next {
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if changed {
        unsafe {
            UpdateWindow(hwnd);
        }
    }
}

fn capture(hwnd: HWND, note: &mut Note) -> bool {
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            return false;
        }
    }
    let rect = window_rect(hwnd);
    let margin = note.outer_margin();
    let (x, y, w, h) = (
        rect.left + margin,
        rect.top + margin,
        (rect.right - rect.left - margin * 2).max(1),
        (rect.bottom - rect.top - margin * 2).max(1),
    );
    if (note.state.x, note.state.y, note.state.w, note.state.h) == (x, y, w, h) {
        return false;
    }
    note.state.x = x;
    note.state.y = y;
    note.state.w = w;
    note.state.h = h;
    true
}

fn protected_position(hwnd: HWND, note: &mut Note, lp: LPARAM) {
    if note.pending_mode || lp == 0 {
        return;
    }
    let position = unsafe { &mut *(lp as *mut WINDOWPOS) };
    if note.protected() {
        position.flags &= !SWP_HIDEWINDOW;
        if position.x <= -30_000 && position.y <= -30_000 {
            position.flags |= SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            unsafe {
                PostMessageW(hwnd, SHOW_MODE, 0, 0);
            }
        }
    }
    if note.state.mode == Mode::Desktop && !note.over_desktop && position.flags & SWP_NOZORDER == 0
    {
        position.hwndInsertAfter = desktop_order(hwnd, note.desktop);
    }
}

const PIN_DESKTOP: u32 = 30;
const PIN_NORMAL: u32 = 31;
const PIN_TOP: u32 = 32;
const CUT: u32 = 40;
const COPY: u32 = 41;
const PASTE: u32 = 42;
const UNDO: u32 = 43;
const REDO: u32 = 44;
const THEME: u32 = 50;
const HIDE: u32 = 60;

unsafe extern "system" fn note_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => unsafe {
            let params = (*(lp as *const CREATESTRUCTW)).lpCreateParams;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
        },
        WM_CREATE => {
            configure_dwm(hwnd);
            return 0;
        }
        WM_DWMCOMPOSITIONCHANGED => {
            configure_dwm(hwnd);
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
            return 0;
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        },
        WM_NCCALCSIZE => return 0,
        WM_NCACTIVATE => {
            if unsafe { IsIconic(hwnd) } == 0 {
                return 1;
            }
        }
        WM_NCPAINT => return 0,
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            if with_note(hwnd, |note| paint(hwnd, note)).is_some() {
                return 0;
            }
        }
        WM_NCHITTEST => {
            if let Some(hit) = with_note(hwnd, |note| hit_chrome(hwnd, note, lp)) {
                return hit as LRESULT;
            }
        }
        WM_GETMINMAXINFO => {
            with_note(hwnd, |note| unsafe {
                let sizes = &mut *(lp as *mut MINMAXINFO);
                let margin = note.outer_margin();
                sizes.ptMinTrackSize.x = scale(150, note.dpi) + margin * 2;
                sizes.ptMinTrackSize.y = scale(100, note.dpi) + margin * 2;
            });
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            if msg == WM_KILLFOCUS {
                commit_title_edit(hwnd, false);
            }
            with_note(hwnd, |note| {
                note.focused = msg == WM_SETFOCUS;
                if note.focused {
                    focus_caret(hwnd, note);
                } else {
                    note.image_click = None;
                    note.caret_visible = false;
                    note.caret_rect = None;
                    destroy_caret(hwnd, note);
                    note.editor.high_surrogate = 0;
                    if let Some(edit) = &mut note.title_edit {
                        edit.high_surrogate = 0;
                    }
                }
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            return 0;
        }
        WM_KEYDOWN => {
            if let Some(action) = title_edit_key(hwnd, wp as u16) {
                match action {
                    TitleKeyAction::Handled => (),
                    TitleKeyAction::Commit => commit_title_edit(hwnd, true),
                    TitleKeyAction::Cancel => cancel_title_edit(hwnd),
                }
                return 0;
            }
            let mut handled = false;
            let mut command = 0;
            with_note(hwnd, |note| {
                note.image_click = None;
                let ctrl = down(VK_CONTROL);
                let shift = down(VK_SHIFT);
                let ed = &mut note.editor;
                let key = wp as u16;
                handled = true;
                let mut changed = false;
                match (key, ctrl) {
                    (0x41, true) => {
                        ed.select(0, false);
                        ed.select(ed.text.len(), true);
                    }
                    (0x43, true) => command = COPY,
                    (0x58, true) => command = CUT,
                    (0x56, true) => command = PASTE,
                    (0x5a, true) => command = if shift { REDO } else { UNDO },
                    (0x59, true) => command = REDO,
                    (VK_LEFT | VK_RIGHT, _) => {
                        let forward = key == VK_RIGHT;
                        let selection = ed.selection();
                        let position = if !shift && !selection.is_empty() {
                            if forward {
                                selection.end
                            } else {
                                selection.start
                            }
                        } else if ctrl {
                            ed.word(ed.cursor, forward)
                        } else {
                            ed.character(ed.cursor, forward)
                        };
                        ed.select(position, shift);
                    }
                    (VK_HOME | VK_END, _) => {
                        let right = key == VK_END;
                        let position = if ctrl {
                            if right { ed.text.len() } else { 0 }
                        } else {
                            ed.line_end(right)
                        };
                        ed.select(position, shift);
                    }
                    (VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT, _) => {
                        let inner = note.inner_rect(hwnd);
                        let page = (inner.bottom
                            - inner.top
                            - note.title_height()
                            - scale(21, note.dpi))
                        .max(1);
                        let amount = match key {
                            VK_UP => -1,
                            VK_DOWN => 1,
                            VK_PRIOR => -page,
                            _ => page,
                        };
                        let position = with_layout(hwnd, note, |gdi, dc, ed| {
                            gdi.layout
                                .vertical(dc, ed, &mut gdi.fonts, note.dpi, amount)
                        });
                        if let Some(position) = position {
                            note.editor.select(position, shift);
                        }
                    }
                    (VK_BACK | VK_DELETE, _) => {
                        let mut range = ed.selection();
                        if range.is_empty() {
                            let forward = key == VK_DELETE;
                            let other = if ctrl {
                                ed.word(ed.cursor, forward)
                            } else {
                                ed.character(ed.cursor, forward)
                            };
                            range = ed.cursor.min(other)..ed.cursor.max(other);
                        }
                        changed = ed.replace(range, "");
                    }
                    (VK_RETURN, false) => changed = ed.enter(),
                    (VK_TAB, false) => changed = ed.insert("    "),
                    (VK_ESCAPE, false) => ed.select(ed.cursor, false),
                    _ => handled = false,
                }
                if handled && command == 0 {
                    refresh_editor(hwnd, note, changed, true);
                }
            });
            if command != 0 {
                note_command(hwnd, command);
            }
            if handled {
                return 0;
            }
        }
        WM_CHAR => {
            with_note(hwnd, |note| {
                let value = wp as u16;
                if let Some(edit) = &mut note.title_edit {
                    if (0xd800..=0xdbff).contains(&value) {
                        edit.high_surrogate = value;
                        return;
                    }
                    let high = std::mem::take(&mut edit.high_surrogate);
                    let character = if (0xdc00..=0xdfff).contains(&value) && high != 0 {
                        char::from_u32(
                            0x10000
                                + ((u32::from(high) - 0xd800) << 10)
                                + u32::from(value)
                                - 0xdc00,
                        )
                    } else {
                        char::from_u32(u32::from(value))
                    };
                    if let Some(character) = character.filter(|value| !value.is_control()) {
                        edit.insert(character.encode_utf8(&mut [0; 4]));
                        refresh_title_edit(hwnd, note);
                    }
                    return;
                }
                note.image_click = None;
                if (0xd800..=0xdbff).contains(&value) {
                    note.editor.high_surrogate = value;
                    return;
                }
                let high = std::mem::take(&mut note.editor.high_surrogate);
                let character = if (0xdc00..=0xdfff).contains(&value) && high != 0 {
                    char::from_u32(
                        0x10000 + ((u32::from(high) - 0xd800) << 10) + u32::from(value) - 0xdc00,
                    )
                } else {
                    char::from_u32(u32::from(value))
                };
                if let Some(character) = character.filter(|value| !value.is_control()) {
                    let changed = note.editor.insert(character.encode_utf8(&mut [0; 4]));
                    refresh_editor(hwnd, note, changed, true);
                }
            });
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = point(lp);
            let double = msg == WM_LBUTTONDBLCLK;
            let in_title_edit = with_note(hwnd, |note| {
                note.title_edit.is_some()
                    && unsafe { PtInRect(&note.title_edit_box_rect(note.title_rect(hwnd)), POINT { x, y }) != 0 }
            })
            .unwrap_or(false);
            if in_title_edit {
                with_note(hwnd, |note| {
                    if let Some(pos) = title_hit(hwnd, note, x)
                        && let Some(edit) = &mut note.title_edit
                    {
                        if double {
                            let left = edit.word(edit.character(pos, true), false);
                            let right = edit.word(pos, true);
                            edit.select(left, false);
                            edit.select(right, true);
                        } else {
                            edit.select(pos, down(VK_SHIFT));
                            edit.dragging = true;
                        }
                    }
                    refresh_title_edit(hwnd, note);
                });
                unsafe {
                    SetFocus(hwnd);
                    if !double {
                        SetCapture(hwnd);
                    }
                }
                return 0;
            }
            if with_note(hwnd, |note| note.title_edit.is_some()).unwrap_or(false) {
                commit_title_edit(hwnd, false);
            }
            click(hwnd, lp, double);
            return 0;
        }
        WM_MOUSEMOVE => {
            with_note(hwnd, |note| {
                if note.title_edit.as_ref().is_some_and(|edit| edit.dragging) {
                    let (x, _) = point(lp);
                    if let Some(pos) = title_hit(hwnd, note, x)
                        && let Some(edit) = &mut note.title_edit
                    {
                        edit.select(pos, true);
                    }
                    refresh_title_edit(hwnd, note);
                    return;
                }
                if !note.editor.dragging {
                    return;
                }
                let (x, y) = point(lp);
                let inner = note.inner_rect(hwnd);
                let content_top = inner.top + note.title_height();
                if y < content_top || y >= inner.bottom {
                    let offset = if y < content_top { -1 } else { 1 };
                    scroll(hwnd, note, scale(16, note.dpi) * offset);
                }
                if let Some((position, _)) = editor_hit(hwnd, note, x, y, false) {
                    note.editor.select(position, true);
                    refresh_editor(hwnd, note, false, false);
                }
            });
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            with_note(hwnd, |note| {
                note.editor.dragging = false;
                if let Some(edit) = &mut note.title_edit {
                    edit.dragging = false;
                }
            });
            unsafe {
                if msg == WM_LBUTTONUP && GetCapture() == hwnd {
                    ReleaseCapture();
                }
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            with_note(hwnd, |note| {
                note.image_click = None;
                scroll(
                    hwnd,
                    note,
                    -i32::from((wp >> 16) as i16) * scale(56, note.dpi) / 120,
                )
            });
            return 0;
        }
        WM_CONTEXTMENU | CONTEXT => {
            if with_note(hwnd, |note| note.title_edit.is_some()).unwrap_or(false) {
                commit_title_edit(hwnd, false);
            }
            with_note(hwnd, |note| note.image_click = None);
            let (x, y) = context_menu_origin(hwnd, lp);
            let pin_only = msg == CONTEXT && wp == 1;
            note_context(hwnd, x, y, pin_only);
            return 0;
        }
        WM_SETCURSOR => {
            let hit = lp as u16 as u32;
            let icon = if hit == HTCLIENT {
                with_note(hwnd, |note| {
                    let mut cursor = POINT::default();
                    unsafe {
                        GetCursorPos(&mut cursor);
                        ScreenToClient(hwnd, &mut cursor);
                    }
                    if unsafe { PtInRect(&note.new_note_button(), cursor) } != 0 {
                        IDC_HAND
                    } else if note.title_edit.is_some()
                        && unsafe {
                            PtInRect(&note.title_edit_box_rect(note.title_rect(hwnd)), cursor) != 0
                        }
                    {
                        IDC_IBEAM
                    } else if cursor.y < note.inner_rect(hwnd).top + note.title_height() {
                        IDC_ARROW
                    } else {
                        IDC_IBEAM
                    }
                })
            } else {
                resize_edge(hit).map(|(_, icon)| icon)
            };
            if let Some(icon) = icon {
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), icon));
                }
                return 1;
            }
        }
        WM_NCLBUTTONDBLCLK => {
            if wp as u32 == HTCAPTION {
                let (x, y) = point(lp);
                let mut pt = POINT { x, y };
                unsafe {
                    ScreenToClient(hwnd, &mut pt);
                }
                let on_title = with_note(hwnd, |note| {
                    let title_rect = note.title_rect(hwnd);
                    unsafe { PtInRect(&note.title_label_rect(title_rect), pt) != 0 }
                })
                .unwrap_or(false);
                if on_title {
                    // Focus before entering inline edit so any activation focus bounce
                    // (WM_SETFOCUS -> WM_KILLFOCUS -> WM_SETFOCUS) cannot immediately commit it.
                    if with_note(hwnd, |note| !note.focused).unwrap_or(false) {
                        unsafe {
                            SetFocus(hwnd);
                        }
                    }
                    with_note(hwnd, |note| {
                        note.image_click = None;
                        note.editor.dragging = false;
                        note.title_edit = Some(TitleEdit::new(&note.title));
                        if note.focused {
                            focus_caret(hwnd, note);
                        }
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                        }
                    });
                }
                return 0;
            }
        }
        WM_NCLBUTTONDOWN => {
            if with_note(hwnd, |note| note.title_edit.is_some()).unwrap_or(false) {
                commit_title_edit(hwnd, false);
            }
            if let Some((edge, icon)) = resize_edge(wp as u32) {
                if unsafe { IsZoomed(hwnd) == 0 } {
                    unsafe {
                        SetCursor(LoadCursorW(null_mut(), icon));
                        DefWindowProcW(hwnd, WM_SYSCOMMAND, SC_SIZE as usize + edge, lp);
                    }
                }
                return 0;
            }
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let paths = images::image_files(drop);
            unsafe {
                DragFinish(drop);
            }
            let outcome = with_note(hwnd, |note| {
                note.image_click = None;
                let markup = images::import(&note.path, &paths)?;
                insert_images(hwnd, note, &markup);
                Ok(())
            });
            report(hwnd, outcome);
            return 0;
        }
        WM_DPICHANGED => {
            let rect = unsafe { *(lp as *const RECT) };
            with_note(hwnd, |note| note.dpi = (wp as u16 as u32).max(1));
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            with_note(hwnd, |note| {
                if note.focused {
                    focus_caret(hwnd, note);
                }
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            return 0;
        }
        WM_WINDOWPOSCHANGING => {
            with_note(hwnd, |note| protected_position(hwnd, note, lp));
        }
        WM_WINDOWPOSCHANGED => {
            with_note(hwnd, |note| {
                let pos = unsafe { &*(lp as *const WINDOWPOS) };
                if pos.flags & (SWP_NOMOVE | SWP_NOSIZE) != (SWP_NOMOVE | SWP_NOSIZE) {
                    if capture(hwnd, note) {
                        note.state_dirty = true;
                        unsafe {
                            PostMessageW(note.controller, STATE_DIRTY, 0, 0);
                        }
                    }
                    unsafe {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            });
        }
        WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
            with_note(hwnd, |note| {
                if note.protected() {
                    unsafe {
                        PostMessageW(hwnd, SHOW_MODE, 0, 0);
                    }
                }
            });
        }
        WM_SYSCOMMAND if wp & 0xfff0 == SC_MINIMIZE as usize => {
            if with_note(hwnd, |note| note.protected()) == Some(true) {
                return 0;
            }
        }
        SHOW_MODE => {
            if with_note(hwnd, |note| note.protected()) == Some(true) {
                unsafe {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                with_note(hwnd, |note| apply_mode(hwnd, note));
            }
            return 0;
        }
        WM_TIMER if wp == SAVE_TIMER => {
            save_note(hwnd);
            return 0;
        }
        WM_TIMER if wp == CARET_TIMER => {
            with_note(hwnd, |note| {
                if note.focused && note.state.opacity < 100 {
                    note.caret_visible = !note.caret_visible;
                    if let Some(mut rc) = note.caret_rect {
                        let inner = note.inner_rect(hwnd);
                        let content_top = inner.top + note.title_height();
                        rc.left = (rc.left - 2).max(inner.left);
                        rc.right = (rc.right + 2).min(inner.right);
                        if note.title_edit.is_some() {
                            rc.top = rc.top.max(inner.top);
                            rc.bottom = rc.bottom.min(content_top);
                        } else {
                            rc.top = rc.top.max(content_top);
                            rc.bottom = rc.bottom.min(inner.bottom);
                        }
                        if rc.left < rc.right && rc.top < rc.bottom {
                            unsafe {
                                InvalidateRect(hwnd, &rc, 0);
                            }
                        }
                    }
                } else {
                    unsafe {
                        KillTimer(hwnd, CARET_TIMER);
                    }
                }
            });
            return 0;
        }
        SAVE_NOW => {
            save_note(hwnd);
            return 0;
        }
        WM_CLOSE => {
            if with_note(hwnd, |note| note.title_edit.is_some()).unwrap_or(false) {
                commit_title_edit(hwnd, false);
            }
            with_note(hwnd, |note| unsafe {
                PostMessageW(note.controller, CLOSE_NOTE, hwnd as usize, 0);
            });
            return 0;
        }
        _ => (),
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn save_note(hwnd: HWND) {
    if let Some(Err(err)) = with_note(hwnd, |note| note.save(hwnd)) {
        error(hwnd, err);
        unsafe {
            if IsWindow(hwnd) != 0 {
                SetTimer(hwnd, SAVE_TIMER, 5000, None);
            }
        }
    }
}

fn down(key: u16) -> bool {
    unsafe { GetKeyState(i32::from(key)) < 0 }
}

fn resize_edge(hit: u32) -> Option<(usize, *const u16)> {
    match hit {
        HTLEFT => Some((WMSZ_LEFT as usize, IDC_SIZEWE)),
        HTRIGHT => Some((WMSZ_RIGHT as usize, IDC_SIZEWE)),
        HTTOP => Some((WMSZ_TOP as usize, IDC_SIZENS)),
        HTTOPLEFT => Some((WMSZ_TOPLEFT as usize, IDC_SIZENWSE)),
        HTTOPRIGHT => Some((WMSZ_TOPRIGHT as usize, IDC_SIZENESW)),
        HTBOTTOM => Some((WMSZ_BOTTOM as usize, IDC_SIZENS)),
        HTBOTTOMLEFT => Some((WMSZ_BOTTOMLEFT as usize, IDC_SIZENESW)),
        HTBOTTOMRIGHT => Some((WMSZ_BOTTOMRIGHT as usize, IDC_SIZENWSE)),
        _ => None,
    }
}

fn hit_chrome(hwnd: HWND, note: &Note, lp: LPARAM) -> u32 {
    let (x, y) = point(lp);
    let mut pt = POINT { x, y };
    unsafe {
        ScreenToClient(hwnd, &mut pt);
    }
    let rect = client_rect(hwnd);
    let edge = note.outer_margin() + scale(1, note.dpi);
    if unsafe { IsZoomed(hwnd) == 0 } {
        let sides = (pt.x < edge, pt.x >= rect.right - edge);
        if pt.y < edge {
            return if sides.0 {
                HTTOPLEFT
            } else if sides.1 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
        }
        if pt.y >= rect.bottom - edge {
            return if sides.0 {
                HTBOTTOMLEFT
            } else if sides.1 {
                HTBOTTOMRIGHT
            } else {
                HTBOTTOM
            };
        }
        if sides.0 {
            return HTLEFT;
        }
        if sides.1 {
            return HTRIGHT;
        }
    }
    let inner = note.inner_rect(hwnd);
    let title_rect = RECT {
        bottom: inner.top + note.title_height(),
        ..inner
    };
    if pt.y < title_rect.bottom
        && pt.x < inner.right - scale(94, note.dpi)
        && unsafe { PtInRect(&note.new_note_button(), pt) } == 0
        && !(note.title_edit.is_some()
            && unsafe { PtInRect(&note.title_edit_box_rect(title_rect), pt) } != 0)
    {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

enum TitleKeyAction {
    Handled,
    Commit,
    Cancel,
}

struct TitleMetrics {
    scroll: i32,
    total_width: i32,
    caret_rect: RECT,
}

fn measure_text_width(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let mut stack = [0u16; 256];
    let mut heap = Vec::new();
    let mut len = 0usize;
    let units: &[u16] = if text.len() <= stack.len() {
        for unit in text.encode_utf16() {
            stack[len] = unit;
            len += 1;
        }
        &stack[..len]
    } else {
        heap.extend(text.encode_utf16());
        &heap
    };
    let mut size = SIZE::default();
    unsafe {
        let prev = SelectObject(dc, font);
        GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
        SelectObject(dc, prev);
    }
    size.cx
}

fn title_edit_metrics(dc: HDC, font: HFONT, edit: &TitleEdit, label_rect: RECT, box_rect: RECT, dpi: u32) -> TitleMetrics {
    let total_width = measure_text_width(dc, font, &edit.text);
    let cursor_x = measure_text_width(dc, font, &edit.text[..edit.cursor]);
    let caret_w = scale(1, dpi).max(1);
    let view_w = (label_rect.right - label_rect.left - caret_w).max(1);
    let mut scroll = edit.scroll;
    if cursor_x < scroll {
        scroll = cursor_x;
    }
    if cursor_x > scroll + view_w {
        scroll = cursor_x - view_w;
    }
    scroll = scroll.clamp(0, (total_width - view_w).max(0));
    let mut tm = TEXTMETRICW::default();
    unsafe {
        let prev = SelectObject(dc, font);
        GetTextMetricsW(dc, &mut tm);
        SelectObject(dc, prev);
    }
    let box_h = (box_rect.bottom - box_rect.top - 2).max(1);
    let caret_h = if tm.tmHeight > 0 { tm.tmHeight } else { scale(16, dpi) }
        .min(box_h)
        .max(1);
    let cy = label_rect.top + (label_rect.bottom - label_rect.top - caret_h) / 2;
    let cx = (label_rect.left - scroll + cursor_x)
        .clamp(label_rect.left, label_rect.right.max(label_rect.left));
    TitleMetrics {
        scroll,
        total_width,
        caret_rect: RECT {
            left: cx,
            top: cy,
            right: cx + caret_w,
            bottom: cy + caret_h,
        },
    }
}

fn title_hit(hwnd: HWND, note: &Note, x: i32) -> Option<usize> {
    let edit = note.title_edit.as_ref()?;
    let title_rect = note.title_rect(hwnd);
    let label_rect = note.title_label_rect(title_rect);
    let target = (x - label_rect.left + edit.scroll).max(0);
    if edit.text.is_empty() || target == 0 {
        return Some(0);
    }
    GDI.with(|cell| {
        let mut gdi = cell.try_borrow_mut().ok()?;
        let dc = unsafe { GetDC(hwnd) };
        if dc.is_null() {
            return None;
        }
        let font = gdi.fonts.get(note.dpi, 0, 1);
        let units: Vec<u16> = edit.text.encode_utf16().collect();
        let mut extents = vec![0i32; units.len()];
        let mut size = SIZE::default();
        unsafe {
            let prev = SelectObject(dc, font);
            GetTextExtentExPointW(
                dc,
                units.as_ptr(),
                units.len() as i32,
                i32::MAX,
                null_mut(),
                extents.as_mut_ptr(),
                &mut size,
            );
            SelectObject(dc, prev);
            ReleaseDC(hwnd, dc);
        }
        let mut prev_w = 0i32;
        let mut utf16_len = 0usize;
        for (byte_idx, ch) in edit.text.char_indices() {
            utf16_len += ch.len_utf16();
            let next_w = extents[utf16_len - 1];
            if target < prev_w + (next_w - prev_w) / 2 {
                return Some(byte_idx);
            }
            prev_w = next_w;
        }
        Some(edit.text.len())
    })
}

fn refresh_title_edit(hwnd: HWND, note: &mut Note) {
    if note.focused && note.state.opacity < 100 {
        note.caret_visible = true;
        restart_caret_timer(hwnd);
    }
    let title_rect = note.title_rect(hwnd);
    let label_rect = note.title_label_rect(title_rect);
    let box_rect = note.title_edit_box_rect(title_rect);
    let metrics = GDI.with(|cell| {
        let mut gdi = cell.try_borrow_mut().ok()?;
        let dc = unsafe { GetDC(hwnd) };
        if dc.is_null() {
            return None;
        }
        let font = gdi.fonts.get(note.dpi, 0, 1);
        let edit = note.title_edit.as_ref()?;
        let metrics = title_edit_metrics(dc, font, edit, label_rect, box_rect, note.dpi);
        unsafe {
            ReleaseDC(hwnd, dc);
        }
        Some(metrics)
    });
    if let Some(metrics) = metrics {
        if let Some(edit) = &mut note.title_edit {
            edit.scroll = metrics.scroll;
        }
        if note.focused {
            note.caret_rect = Some(metrics.caret_rect);
            unsafe {
                SetCaretPos(metrics.caret_rect.left, metrics.caret_rect.top);
            }
        }
    }
    unsafe {
        InvalidateRect(hwnd, &title_rect, 0);
    }
}

fn title_edit_key(hwnd: HWND, key: u16) -> Option<TitleKeyAction> {
    let mut action = TitleKeyAction::Handled;
    let in_edit = with_note(hwnd, |note| {
        let Some(edit) = &mut note.title_edit else {
            return false;
        };
        let ctrl = down(VK_CONTROL);
        let shift = down(VK_SHIFT);
        match (key, ctrl) {
            (VK_RETURN, false) => {
                action = TitleKeyAction::Commit;
                return true;
            }
            (VK_ESCAPE, false) => {
                action = TitleKeyAction::Cancel;
                return true;
            }
            (0x41, true) => {
                edit.select(0, false);
                edit.select(edit.text.len(), true);
            }
            (0x43, true) => edit.copy(hwnd),
            (0x58, true) => {
                edit.copy(hwnd);
                edit.insert("");
            }
            (0x56, true) => {
                if let Some(text) = editor::clipboard_text(hwnd) {
                    edit.insert(&text);
                }
            }
            (VK_LEFT | VK_RIGHT, _) => {
                let forward = key == VK_RIGHT;
                let selection = edit.selection();
                let position = if !shift && !selection.is_empty() {
                    if forward {
                        selection.end
                    } else {
                        selection.start
                    }
                } else if ctrl {
                    edit.word(edit.cursor, forward)
                } else {
                    edit.character(edit.cursor, forward)
                };
                edit.select(position, shift);
            }
            (VK_HOME | VK_END, _) => {
                let position = if key == VK_END { edit.text.len() } else { 0 };
                edit.select(position, shift);
            }
            (VK_BACK | VK_DELETE, _) => {
                let mut range = edit.selection();
                if range.is_empty() {
                    let forward = key == VK_DELETE;
                    let other = if ctrl {
                        edit.word(edit.cursor, forward)
                    } else {
                        edit.character(edit.cursor, forward)
                    };
                    range = edit.cursor.min(other)..edit.cursor.max(other);
                }
                edit.replace(range, "");
            }
            _ => (),
        }
        refresh_title_edit(hwnd, note);
        true
    })
    .unwrap_or(false);
    in_edit.then_some(action)
}

fn cancel_title_edit(hwnd: HWND) {
    with_note(hwnd, |note| {
        if note.title_edit.take().is_some() {
            if note.focused {
                focus_caret(hwnd, note);
            }
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }
    });
}

fn commit_title_edit(hwnd: HWND, keep_on_error: bool) {
    let Some(edit) = with_note(hwnd, |note| note.title_edit.take()).flatten() else {
        return;
    };
    let raw = edit.text.trim();
    let raw = raw.strip_suffix(".md").unwrap_or(raw);
    let rename_err = if raw.is_empty() {
        None
    } else if let Ok(clean) = storage::name(raw) {
        let new = PathBuf::from(format!("{clean}.md"));
        let old = with_app(|app| {
            app.notes
                .iter()
                .find(|&(_, &window)| window == hwnd)
                .map(|(path, _)| path.clone())
        })
        .flatten();
        if let Some(old) = old
            && new != old
        {
            match with_app(|app| {
                app.rename(&old, &new)?;
                manager::refresh_soon(app.manager);
                Ok::<_, io::Error>(())
            }) {
                Some(Err(err)) => Some(err),
                _ => None,
            }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(err) = rename_err {
        error(hwnd, err);
        if keep_on_error {
            with_note(hwnd, |note| {
                note.title_edit = Some(edit);
                if note.focused {
                    focus_caret(hwnd, note);
                }
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            unsafe {
                SetFocus(hwnd);
            }
            return;
        }
    }
    with_note(hwnd, |note| {
        if note.focused {
            focus_caret(hwnd, note);
        }
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
    });
}

fn paint_titlebar(
    dc: HDC,
    note: &Note,
    title_rect: RECT,
    palette: Palette,
    fonts: &mut Fonts,
    brushes: &mut Brushes,
    icons: &mut Icons,
    title_caret: Option<RECT>,
) {
    brushes.fill(dc, title_rect, palette.title);
    let new_note = note.new_note_button();
    icons.draw(
        dc,
        '\u{E710}',
        RECT {
            top: title_rect.top,
            ..new_note
        },
        14,
        note.dpi,
        palette.text,
    );
    let label_rect = note.title_label_rect(title_rect);
    if let Some(edit) = &note.title_edit {
        let box_rect = note.title_edit_box_rect(title_rect);
        brushes.fill(dc, box_rect, palette.paper);
        let border = mix_color(palette.paper, palette.text, 96);
        brushes.fill(
            dc,
            RECT {
                bottom: box_rect.top + 1,
                ..box_rect
            },
            border,
        );
        brushes.fill(
            dc,
            RECT {
                top: box_rect.bottom - 1,
                ..box_rect
            },
            border,
        );
        brushes.fill(
            dc,
            RECT {
                right: box_rect.left + 1,
                ..box_rect
            },
            border,
        );
        brushes.fill(
            dc,
            RECT {
                left: box_rect.right - 1,
                ..box_rect
            },
            border,
        );
        let font = fonts.get(note.dpi, 0, 1);
        let caret_w = scale(1, note.dpi).max(1);
        let saved = unsafe { SaveDC(dc) };
        unsafe {
            IntersectClipRect(
                dc,
                label_rect.left,
                box_rect.top + 1,
                label_rect.right + caret_w,
                box_rect.bottom - 1,
            );
        }
        let metrics = title_edit_metrics(dc, font, edit, label_rect, box_rect, note.dpi);
        let sel = edit.selection();
        if !sel.is_empty() {
            let x0 = label_rect.left - edit.scroll
                + measure_text_width(dc, font, &edit.text[..sel.start]);
            let x1 = label_rect.left - edit.scroll
                + measure_text_width(dc, font, &edit.text[..sel.end]);
            brushes.fill(
                dc,
                RECT {
                    left: x0,
                    top: metrics.caret_rect.top,
                    right: x1.max(x0 + 1),
                    bottom: metrics.caret_rect.bottom,
                },
                palette.selection,
            );
        }
        let draw_rect = RECT {
            left: label_rect.left - edit.scroll,
            right: label_rect.left - edit.scroll + metrics.total_width + scale(8, note.dpi),
            ..label_rect
        };
        draw_text(
            dc,
            font,
            &edit.text,
            draw_rect,
            palette.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        if let Some(caret) = title_caret {
            brushes.fill(dc, caret, palette.text);
        }
        unsafe {
            RestoreDC(dc, saved);
        }
    } else {
        draw_text(
            dc,
            fonts.get(note.dpi, 0, 1),
            &note.title,
            label_rect,
            palette.text,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
    let color_rect = RECT {
        left: title_rect.right - scale(93, note.dpi),
        right: title_rect.right - scale(64, note.dpi),
        ..title_rect
    };
    icons.draw(dc, '\u{E790}', color_rect, 13, note.dpi, palette.text);
    let pin = match note.state.mode {
        Mode::Desktop => '\u{E896}',
        Mode::Normal => '\u{E737}',
        Mode::Top => '\u{E898}',
    };
    let pin_rect = RECT {
        left: title_rect.right - scale(64, note.dpi),
        right: title_rect.right - scale(35, note.dpi),
        ..title_rect
    };
    icons.draw(dc, pin, pin_rect, 13, note.dpi, palette.text);
    let close = RECT {
        left: title_rect.right - scale(35, note.dpi),
        ..title_rect
    };
    icons.draw(dc, '\u{E8BB}', close, 12, note.dpi, palette.text);
}

fn paint_scrollbar(
    dc: HDC,
    note: &Note,
    viewport: RECT,
    layout_height: i32,
    palette: Palette,
    brushes: &mut Brushes,
) {
    let view = (viewport.bottom - viewport.top).max(0);
    let max_scroll = (layout_height - view).max(0);
    if max_scroll != 0 && view > 0 {
        let thumb = (view * view / layout_height)
            .max(scale(15, note.dpi))
            .min(view);
        let y = viewport.top
            + (i64::from(view - thumb) * i64::from(note.editor.scroll) / i64::from(max_scroll))
                as i32;
        brushes.fill(
            dc,
            RECT {
                left: viewport.right - scale(4, note.dpi),
                right: viewport.right - scale(2, note.dpi),
                top: y,
                bottom: y + thumb,
            },
            palette.muted,
        );
    }
}

fn context_menu_origin(hwnd: HWND, lp: LPARAM) -> (i32, i32) {
    let (mut x, mut y) = point(lp);
    if (x, y) == (-1, -1) {
        let rect = window_rect(hwnd);
        let (margin, text_x, title_h) = with_note(hwnd, |note| {
            (
                note.outer_margin(),
                scale(12, note.dpi),
                note.title_height(),
            )
        })
        .unwrap_or((0, 12, 31));
        x = rect.left + margin + text_x;
        y = rect.top + margin + title_h;
    }
    (x, y)
}

fn paint(hwnd: HWND, note: &mut Note) {
    let mut paint = PAINTSTRUCT::default();
    let target = unsafe { BeginPaint(hwnd, &mut paint) };
    if target.is_null() {
        return;
    }
    unsafe {
        HideCaret(hwnd);
    }
    paint_to_dc(hwnd, note, target, paint.rcPaint);
    unsafe {
        if note.focused {
            ShowCaret(hwnd);
        }
        EndPaint(hwnd, &paint);
    }
}

fn paint_to_dc(hwnd: HWND, note: &mut Note, target: HDC, clip: RECT) {
    GDI.with(|cell| {
        let Ok(mut gdi) = cell.try_borrow_mut() else {
            return;
        };
        let Gdi {
            fonts,
            brushes,
            images,
            icons,
            layout,
            scratch,
        } = &mut *gdi;
        let clip_w = clip.right - clip.left;
        let clip_h = clip.bottom - clip.top;
        if clip_w <= 0 || clip_h <= 0 {
            return;
        }
        let inner = note.inner_rect(hwnd);
        let content_top = inner.top + note.title_height();
        let title_rect = RECT {
            bottom: content_top,
            ..inner
        };
        let palette = Palette::custom(note.state.color);
        let alpha = note.alpha_byte();
        let view = (inner.bottom - content_top).max(0);
        let inner_w = (inner.right - inner.left).max(0);
        let editor_focused = note.focused && note.title_edit.is_none();

        let clip_inner = intersect_rect(clip, inner);
        let has_content = clip_inner.top < clip_inner.bottom
            && clip_inner.bottom > content_top
            && clip_inner.left < clip_inner.right;
        let mut caret_rect = None;
        let mut title_caret_rect = None;
        let label_rect = note.title_label_rect(title_rect);
        let box_rect = note.title_edit_box_rect(title_rect);
        if let Some(edit) = &mut note.title_edit {
            let font = fonts.get(note.dpi, 0, 1);
            let metrics = title_edit_metrics(target, font, edit, label_rect, box_rect, note.dpi);
            edit.scroll = metrics.scroll;
            if note.focused {
                note.caret_rect = Some(metrics.caret_rect);
                unsafe {
                    SetCaretPos(metrics.caret_rect.left, metrics.caret_rect.top);
                }
                if note.state.opacity < 100 && note.caret_visible {
                    title_caret_rect = Some(metrics.caret_rect);
                }
            } else {
                note.caret_rect = None;
            }
        }
        if has_content {
            let saved_target = unsafe { SaveDC(target) };
            layout.build(
                target,
                &note.editor,
                fonts,
                images,
                LayoutParams {
                    dpi: note.dpi,
                    width: inner_w,
                    focused: editor_focused,
                    file: &note.path,
                },
            );
            note.editor.scroll = note.editor.scroll.min((layout.height - view).max(0));
            if editor_focused {
                let caret = layout.caret(target, &note.editor, fonts, note.dpi);
                position_caret(hwnd, note, caret);
                let rect = caret_client_rect(note, inner, caret);
                note.caret_rect = Some(rect);
                if note.state.opacity < 100 && note.caret_visible {
                    caret_rect = Some(rect);
                }
            } else if note.title_edit.is_none() {
                note.caret_rect = None;
            }
            unsafe {
                RestoreDC(target, saved_target);
            }
        }

        let max_strip_w = clip_w.min(MAX_SCRATCH_PIXELS);
        let mut sx0 = clip.left;
        while sx0 < clip.right {
            let sx1 = (sx0 + max_strip_w).min(clip.right);
            let strip_w = sx1 - sx0;
            let max_strip_h = (MAX_SCRATCH_PIXELS / strip_w).max(1);
            let mut sy0 = clip.top;
            while sy0 < clip.bottom {
                let sy1 = (sy0 + max_strip_h).min(clip.bottom);
                let strip = RECT {
                    left: sx0,
                    top: sy0,
                    right: sx1,
                    bottom: sy1,
                };
                let Some((dc, previous)) = scratch.begin(target, strip, inner) else {
                    sy0 = sy1;
                    continue;
                };
                let strip_inner = intersect_rect(strip, inner);
                if strip_inner.left < strip_inner.right && strip_inner.top < strip_inner.bottom {
                    let saved = unsafe { SaveDC(dc) };
                    unsafe {
                        IntersectClipRect(
                            dc,
                            strip_inner.left,
                            strip_inner.top,
                            strip_inner.right,
                            strip_inner.bottom,
                        );
                    }
                    brushes.fill(dc, strip_inner, palette.paper);
                    if strip_inner.top < content_top {
                        paint_titlebar(
                            dc,
                            note,
                            title_rect,
                            palette,
                            fonts,
                            brushes,
                            icons,
                            title_caret_rect,
                        );
                    }
                    if strip_inner.bottom > content_top {
                        let viewport = RECT {
                            top: content_top,
                            ..inner
                        };
                        unsafe {
                            IntersectClipRect(
                                dc,
                                viewport.left,
                                viewport.top,
                                viewport.right,
                                viewport.bottom,
                            );
                        }
                        layout.draw(
                            dc,
                            &note.editor,
                            &mut Paint {
                                fonts,
                                brushes,
                                images,
                            },
                            DrawParams {
                                dpi: note.dpi,
                                left: inner.left,
                                top: content_top,
                                clip: strip_inner,
                                focused: editor_focused,
                                palette,
                                hwnd,
                                viewport,
                                file: &note.path,
                            },
                        );
                        paint_scrollbar(dc, note, viewport, layout.height, palette, brushes);
                        if let Some(caret) = caret_rect {
                            brushes.fill(dc, caret, palette.text);
                        }
                    }
                    unsafe {
                        RestoreDC(dc, saved);
                    }
                }
                scratch.premultiply(strip, strip_inner, alpha);
                scratch.end(target, strip, previous);
                sy0 = sy1;
            }
            sx0 = sx1;
        }
    });
}

fn focus_caret(hwnd: HWND, note: &mut Note) {
    note.caret_visible = true;
    sync_caret(hwnd, note);
    if note.title_edit.is_some() {
        refresh_title_edit(hwnd, note);
        return;
    }
    if let Some(caret) = with_layout(hwnd, note, |gdi, dc, ed| {
        gdi.layout.caret(dc, ed, &mut gdi.fonts, note.dpi)
    }) {
        position_caret(hwnd, note, caret);
        note.caret_rect = Some(caret_client_rect(note, note.inner_rect(hwnd), caret));
    }
}

fn sync_caret(hwnd: HWND, note: &mut Note) {
    destroy_caret(hwnd, note);
    if !note.focused {
        return;
    }
    let w = scale(1, note.dpi).max(1);
    let h = scale(17, note.dpi).max(1);
    unsafe {
        if note.state.opacity < 100 {
            let row_bytes = (((w + 15) / 16) * 2) as usize;
            let zeros = vec![0u8; row_bytes * h as usize];
            let bmp = CreateBitmap(w, h, 1, 1, zeros.as_ptr().cast());
            note.caret_bitmap = bmp;
            CreateCaret(hwnd, bmp, w, h);
            note.has_caret = true;
            ShowCaret(hwnd);
            restart_caret_timer(hwnd);
        } else {
            CreateCaret(hwnd, null_mut(), w, h);
            note.has_caret = true;
            ShowCaret(hwnd);
        }
    }
}

fn destroy_caret(hwnd: HWND, note: &mut Note) {
    unsafe {
        if !hwnd.is_null() {
            KillTimer(hwnd, CARET_TIMER);
        }
        if note.has_caret {
            DestroyCaret();
            note.has_caret = false;
        }
        if !note.caret_bitmap.is_null() {
            DeleteObject(note.caret_bitmap);
            note.caret_bitmap = null_mut();
        }
    }
}

fn restart_caret_timer(hwnd: HWND) {
    unsafe {
        let blink = GetCaretBlinkTime();
        if blink != 0 && blink != u32::MAX {
            SetTimer(hwnd, CARET_TIMER, blink, None);
        } else {
            KillTimer(hwnd, CARET_TIMER);
        }
    }
}

fn caret_client_rect(note: &Note, inner: RECT, (x, y, height): (i32, i32, i32)) -> RECT {
    let top = inner.top + note.title_height();
    let cx = inner.left + x;
    let cy = top + y + (height - scale(17, note.dpi)) / 2 - note.editor.scroll;
    RECT {
        left: cx,
        top: cy,
        right: cx + scale(1, note.dpi).max(1),
        bottom: cy + scale(17, note.dpi).max(1),
    }
}

fn with_layout<T>(
    hwnd: HWND,
    note: &Note,
    action: impl FnOnce(&mut Gdi, HDC, &Editor) -> T,
) -> Option<T> {
    with_layout_focus(hwnd, note, note.focused, action)
}

fn with_layout_focus<T>(
    hwnd: HWND,
    note: &Note,
    focused: bool,
    action: impl FnOnce(&mut Gdi, HDC, &Editor) -> T,
) -> Option<T> {
    GDI.with(|cell| {
        let mut gdi = cell.try_borrow_mut().ok()?;
        let dc = unsafe { GetDC(hwnd) };
        if dc.is_null() {
            return None;
        }
        let saved = unsafe { SaveDC(dc) };
        let Gdi {
            fonts,
            images,
            layout,
            ..
        } = &mut *gdi;
        let inner = note.inner_rect(hwnd);
        layout.build(
            dc,
            &note.editor,
            fonts,
            images,
            LayoutParams {
                dpi: note.dpi,
                width: (inner.right - inner.left).max(0),
                focused,
                file: &note.path,
            },
        );
        let value = action(&mut gdi, dc, &note.editor);
        unsafe {
            RestoreDC(dc, saved);
            ReleaseDC(hwnd, dc);
        }
        Some(value)
    })
}

fn position_caret(hwnd: HWND, note: &Note, caret: (i32, i32, i32)) {
    let inner = note.inner_rect(hwnd);
    let top = inner.top + note.title_height();
    let rect = caret_client_rect(note, inner, caret);
    unsafe {
        SetCaretPos(
            rect.left,
            if rect.top >= top && rect.top < inner.bottom {
                rect.top
            } else {
                -100
            },
        );
    }
}

fn refresh_editor(hwnd: HWND, note: &mut Note, changed: bool, reveal: bool) {
    if changed {
        note.edit_rev = note.edit_rev.wrapping_add(1);
        note.queue_save(hwnd);
        if !note.controller.is_null() {
            unsafe {
                PostMessageW(note.controller, REFRESH_MANAGER, 0, 0);
            }
        }
    }
    if note.focused && note.state.opacity < 100 {
        note.caret_visible = true;
        restart_caret_timer(hwnd);
    }
    if reveal
        && let Some((caret, total)) = with_layout(hwnd, note, |gdi, dc, ed| {
            (
                gdi.layout.caret(dc, ed, &mut gdi.fonts, note.dpi),
                gdi.layout.height,
            )
        })
    {
        let inner = note.inner_rect(hwnd);
        let view = (inner.bottom - inner.top - note.title_height()).max(0);
        let (_, y, height) = caret;
        if y < note.editor.scroll {
            note.editor.scroll = y;
        }
        if y + height > note.editor.scroll + view {
            note.editor.scroll = y + height - view;
        }
        note.editor.scroll = note.editor.scroll.clamp(0, (total - view).max(0));
        if note.focused {
            position_caret(hwnd, note, caret);
            note.caret_rect = Some(caret_client_rect(note, inner, caret));
        }
    }
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn scroll(hwnd: HWND, note: &mut Note, delta: i32) {
    if let Some(height) = with_layout(hwnd, note, |gdi, _, _| gdi.layout.height) {
        let inner = note.inner_rect(hwnd);
        let area = (inner.bottom - inner.top - note.title_height()).max(0);
        note.editor.scroll = (note.editor.scroll + delta).clamp(0, (height - area).max(0));
        unsafe {
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

fn editor_hit(hwnd: HWND, note: &Note, x: i32, y: i32, formatted: bool) -> Option<(usize, Action)> {
    let inner = note.inner_rect(hwnd);
    with_layout_focus(hwnd, note, note.focused && !formatted, |gdi, dc, ed| {
        gdi.layout.hit(
            dc,
            ed,
            &mut gdi.fonts,
            note.dpi,
            x - inner.left,
            y - (inner.top + note.title_height()) + ed.scroll,
        )
    })
}

fn click(hwnd: HWND, lp: LPARAM, double: bool) {
    if let Some(target) = click_action(hwnd, lp, double) {
        let handle = unsafe {
            ShellExecuteW(
                hwnd,
                w!("open"),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if handle as usize <= 32 {
            error(hwnd, "Windows could not open the target.");
        }
    }
}

fn click_action(hwnd: HWND, lp: LPARAM, double: bool) -> Option<Vec<u16>> {
    let (x, y) = point(lp);
    let mut follow = None;
    let mut focus = false;
    let mut refresh_after_focus = false;
    let mut image_hit = None;
    let mut open_appearance = None;
    with_note(hwnd, |note| {
        let pending_image = note.image_click.take();
        let inner = note.inner_rect(hwnd);
        let content_top = inner.top + note.title_height();
        if y < content_top {
            let right = inner.right;
            if y < inner.top || x < inner.left || x >= right {
                return;
            }
            if unsafe { PtInRect(&note.new_note_button(), POINT { x, y }) } != 0 {
                if !double {
                    unsafe {
                        PostMessageW(note.controller, NEW_NOTE, 0, 0);
                    }
                }
            } else if x >= right - scale(35, note.dpi) {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            } else if x >= right - scale(64, note.dpi) {
                let mut location = POINT { x, y: content_top };
                unsafe {
                    ClientToScreen(hwnd, &mut location);
                    PostMessageW(hwnd, CONTEXT, 1, packed(location.x, location.y));
                }
            } else if x >= right - scale(93, note.dpi) {
                let mut top_left = POINT {
                    x: right - scale(93, note.dpi),
                    y: inner.top,
                };
                let mut bottom_right = POINT {
                    x: right - scale(64, note.dpi),
                    y: content_top,
                };
                unsafe {
                    ClientToScreen(hwnd, &mut top_left);
                    ClientToScreen(hwnd, &mut bottom_right);
                }
                open_appearance = Some((
                    note.dpi,
                    RECT {
                        left: top_left.x,
                        top: top_left.y,
                        right: bottom_right.x,
                        bottom: bottom_right.y,
                    },
                    note.state.color,
                    note.state.opacity,
                ));
            }
            return;
        }
        if double && let Some(path) = pending_image {
            follow = path.is_file().then(|| wide(path));
            return;
        }
        let ctrl = down(VK_CONTROL);
        let Some((position, action)) = editor_hit(hwnd, note, x, y, false) else {
            return;
        };
        match action {
            Action::Check(at) => {
                let value = if note.editor.text.as_bytes()[at] == b' ' {
                    "x"
                } else {
                    " "
                };
                let cursor = note.editor.cursor;
                let anchor = note.editor.anchor;
                let changed = note.editor.replace(at..at + 1, value);
                note.editor.cursor = cursor;
                note.editor.anchor = anchor;
                refresh_editor(hwnd, note, changed, false);
                return;
            }
            Action::Image(range) => {
                image_hit = images::image_path(&note.path, &note.editor.text[range]);
                note.editor.select(position, false);
                focus = true;
                if note.focused {
                    refresh_editor(hwnd, note, false, true);
                } else {
                    refresh_after_focus = true;
                }
                return;
            }
            Action::Link(range) if ctrl || !note.focused => {
                let target = &note.editor.text[range];
                if ["https://", "http://", "mailto:"].iter().any(|prefix| {
                    target
                        .get(..prefix.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                }) {
                    follow = Some(wide(target));
                } else if let Some(path) =
                    images::image_path(&note.path, target).filter(|path| storage::is_note(path))
                {
                    follow = Some(wide(path));
                }
                return;
            }
            _ => (),
        }
        focus = true;
        if double {
            let left = note
                .editor
                .word(note.editor.character(position, true), false);
            let right = note.editor.word(position, true);
            note.editor.select(left, false);
            note.editor.select(right, true);
        } else {
            note.editor.select(position, down(VK_SHIFT));
            note.editor.dragging = true;
        }
        refresh_editor(hwnd, note, false, true);
    });
    if let Some((dpi, anchor, color, opacity)) = open_appearance {
        if !appearance::was_recently_closed(hwnd) {
            appearance::open(hwnd, dpi, anchor, color, opacity);
        }
        return None;
    }
    if focus {
        unsafe {
            SetFocus(hwnd);
            if !double {
                SetCapture(hwnd);
            }
        }
        if image_hit.is_some() || refresh_after_focus {
            with_note(hwnd, |note| {
                if image_hit.is_some() {
                    note.image_click = image_hit;
                }
                if refresh_after_focus {
                    refresh_editor(hwnd, note, false, true);
                }
            });
        }
    }
    follow
}

fn packed(x: i32, y: i32) -> LPARAM {
    i32::from(x as u16) as LPARAM | (i32::from(y as u16) as LPARAM) << 16
}

fn note_context(hwnd: HWND, x: i32, y: i32, pin_only: bool) {
    let Some((mode, color)) = with_note(hwnd, |note| (note.state.mode, note.state.color)) else {
        return;
    };
    let check = |value| {
        if value == mode {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        }
    };
    let theme_check = |value: u8| {
        let selected = if value == 7 {
            ![0, 1, 2, 3, 4, 5, 6]
                .into_iter()
                .any(|theme| theme_color(theme) == color)
        } else {
            theme_color(value) == color
        };
        if selected { MF_CHECKED } else { MF_UNCHECKED }
    };
    let mut items = vec![
        (30, "Desktop only", check(Mode::Desktop)),
        (31, "Normal window", check(Mode::Normal)),
        (32, "On top only", check(Mode::Top)),
    ];
    if !pin_only {
        items.extend([
            (0, "", MF_SEPARATOR),
            (43, "Undo\tCtrl+Z", 0),
            (44, "Redo\tCtrl+Y", 0),
            (40, "Cut\tCtrl+X", 0),
            (41, "Copy\tCtrl+C", 0),
            (42, "Paste\tCtrl+V", 0),
            (0, "", MF_SEPARATOR),
            (50, "Yellow", theme_check(0)),
            (51, "Light", theme_check(1)),
            (52, "Dark", theme_check(2)),
            (53, "Pink", theme_check(3)),
            (54, "Green", theme_check(4)),
            (55, "Blue", theme_check(5)),
            (56, "Purple", theme_check(6)),
            (57, "Custom...", theme_check(7)),
            (0, "", MF_SEPARATOR),
            (60, "Hide note", 0),
        ]);
    }
    note_command(hwnd, popup(hwnd, x, y, &items));
}

fn note_command(hwnd: HWND, command: u32) {
    if command == 57 {
        if let Some(initial) = with_note(hwnd, |note| note.state.color)
            && let Some(color) = appearance::pick_custom_color(hwnd, initial)
        {
            set_note_custom_color(hwnd, color);
        }
        return;
    }
    report(
        hwnd,
        with_note(hwnd, |note| {
            let changed = match command {
                PIN_DESKTOP | PIN_NORMAL | PIN_TOP => {
                    let mode = match command {
                        PIN_DESKTOP => Mode::Desktop,
                        PIN_TOP => Mode::Top,
                        _ => Mode::Normal,
                    };
                    if note.state.mode != mode {
                        note.state.mode = mode;
                        note.state_dirty = true;
                        apply_mode(hwnd, note);
                        unsafe {
                            PostMessageW(note.controller, STATE_DIRTY, 0, 0);
                        }
                    }
                    return Ok(());
                }
                HIDE => {
                    unsafe {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    return Ok(());
                }
                THEME..=56 => {
                    update_note_color(hwnd, note, theme_color((command - THEME) as u8));
                    return Ok(());
                }
                COPY => {
                    note.editor.copy(hwnd);
                    return Ok(());
                }
                CUT => {
                    note.editor.copy(hwnd);
                    note.editor.insert("")
                }
                UNDO | REDO => note.editor.undo(command == REDO),
                PASTE => {
                    if let Some(markup) = images::paste(hwnd, &note.path)? {
                        insert_images(hwnd, note, &markup);
                        return Ok(());
                    }
                    editor::clipboard_text(hwnd).is_some_and(|text| note.editor.insert(&text))
                }
                _ => return Ok(()),
            };
            refresh_editor(hwnd, note, changed, true);
            Ok(())
        }),
    );
}

fn insert_images(hwnd: HWND, note: &mut Note, markup: &str) {
    if markup.is_empty() {
        return;
    }
    let range = note.editor.selection();
    let before = &note.editor.text[..range.start];
    let after = &note.editor.text[range.end..];
    let prefix = if before.is_empty() || before.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let suffix = if after.starts_with('\n') { "" } else { "\n" };
    let changed = note.editor.insert(&format!("{prefix}{markup}{suffix}"));
    if suffix.is_empty() && note.editor.cursor < note.editor.text.len() {
        note.editor.select(note.editor.cursor + 1, false);
    }
    refresh_editor(hwnd, note, changed, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_change_does_not_paint_legacy_nonclient_border() {
        let class = w!("tackmd.NoteTestNc");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let _ = registration(class, Some(note_proc), CS_DBLCLKS);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!("Test"),
                NOTE_STYLE,
                0,
                0,
                120,
                120,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let dc = GetWindowDC(hwnd);
            assert!(!dc.is_null());
            let fill = rgb(255, 246, 194);
            let brush = CreateSolidBrush(fill);
            let rect = RECT {
                left: 0,
                top: 0,
                right: 120,
                bottom: 120,
            };
            FillRect(dc, &rect, brush);
            for (msg, wp, lp) in [
                (WM_NCACTIVATE, 0, 0),
                (WM_NCACTIVATE, 1, 0),
                (WM_NCPAINT, 1, 0),
            ] {
                SendMessageW(hwnd, msg, wp, lp);
                for (x, y) in [(0, 0), (1, 1), (3, 3), (119, 119)] {
                    assert_eq!(
                        GetPixel(dc, x, y),
                        fill,
                        "unexpected pixel at ({x}, {y}) after msg {msg:#x} wp={wp}"
                    );
                }
            }
            DeleteObject(brush);
            ReleaseDC(hwnd, dc);
            DestroyWindow(hwnd);
            UnregisterClassW(class, hinstance);
        }
    }

    #[test]
    fn normal_mode_extended_style_respects_taskbar_setting() {
        assert_eq!(extended_style(Mode::Normal, true), WS_EX_APPWINDOW);
        assert_eq!(extended_style(Mode::Normal, false), WS_EX_TOOLWINDOW);
        assert_eq!(extended_style(Mode::Desktop, true), WS_EX_TOOLWINDOW);
        assert_eq!(extended_style(Mode::Desktop, false), WS_EX_TOOLWINDOW);
        assert_eq!(extended_style(Mode::Top, true), WS_EX_TOOLWINDOW);
        assert_eq!(extended_style(Mode::Top, false), WS_EX_TOOLWINDOW);
    }

    #[test]
    fn state_saves_and_closing_notes_do_not_scramble_recent_order() {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;

        let dir = std::env::temp_dir().join(format!("tackmd-sort-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let base_state = State {
            x: 100,
            y: 100,
            w: 300,
            h: 240,
            mode: Mode::Normal,
            visible: false,
            pinned: false,
            color: storage::DEFAULT_CUSTOM_COLOR,
            opacity: 100,
        };
        let test_note = dir.join("Test note.md");
        let note3 = dir.join("New note 3.md");
        let note13 = dir.join("New note 13.md");
        for path in [&test_note, &note3, &note13] {
            fs::write(path, storage::update_frontmatter("initial", base_state)).unwrap();
        }

        let set_mtime = |path: &Path, ticks: u64| {
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            let ft = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            unsafe {
                assert_ne!(SetFileTime(file.as_raw_handle(), null(), null(), &ft), 0);
            }
        };
        use std::os::windows::io::AsRawHandle;
        let t_test = 133_800_000_000_000_000u64;
        let t_3 = 133_700_000_000_000_000u64;
        let t_13 = 133_600_000_000_000_000u64;
        set_mtime(&test_note, t_test);
        set_mtime(&note3, t_3);
        set_mtime(&note13, t_13);

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut store = Store::temporary(dir.clone());
        store.states.insert(PathBuf::from("Test note.md"), base_state);
        store.states.insert(PathBuf::from("New note 3.md"), base_state);
        store.states.insert(PathBuf::from("New note 13.md"), base_state);

        let mut app = App {
            controller: null_mut(),
            store,
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };

        // 1. Open New note 3 and edit its body -> only New note 3 gets a newer mtime.
        app.show_note(Path::new("New note 3.md"), false).unwrap();
        let hwnd3 = *app.notes.get(Path::new("New note 3.md")).unwrap();
        with_note(hwnd3, |note| {
            note.editor.select(note.editor.text.len(), false);
            assert!(note.editor.insert(" dwdwh"));
            note.dirty = true;
            note.save(hwnd3).unwrap();
        })
        .unwrap();

        let mtime = |p: &Path| fs::metadata(p).unwrap().last_write_time();
        let t_3_edited = mtime(&note3);
        assert!(t_3_edited > t_test);
        assert_eq!(mtime(&test_note), t_test);
        assert_eq!(mtime(&note13), t_13);

        // 2. Change color of New note 3 and flush state -> order and other notes' mtimes stay intact.
        app.set_note_color(Path::new("New note 3.md"), theme_color(3))
            .unwrap();
        app.mark_state();
        app.save_state().unwrap();
        assert_eq!(mtime(&note3), t_3_edited);
        assert_eq!(mtime(&test_note), t_test);
        assert_eq!(mtime(&note13), t_13);

        // 3. Close New note 3 and trigger save_state -> New note 3 stays newest, not buried!
        app.hide_note(Path::new("New note 3.md"), false).unwrap();
        app.mark_state();
        app.save_state().unwrap();
        assert_eq!(mtime(&note3), t_3_edited);
        assert_eq!(mtime(&test_note), t_test);
        assert_eq!(mtime(&note13), t_13);
        let note3_text = fs::read_to_string(&note3).unwrap();
        assert!(note3_text.contains("dwdwh"));
        assert!(!storage::state_from_text(&note3_text).unwrap().visible);
        assert_eq!(
            storage::state_from_text(&note3_text).unwrap().color,
            theme_color(3)
        );

        // 4. Open and close New note 13 without editing -> keeps its original mtime and position.
        app.show_note(Path::new("New note 13.md"), false).unwrap();
        app.save_state().unwrap();
        app.hide_note(Path::new("New note 13.md"), false).unwrap();
        app.mark_state();
        app.save_state().unwrap();
        assert_eq!(mtime(&note3), t_3_edited);
        assert_eq!(mtime(&test_note), t_test);
        assert_eq!(mtime(&note13), t_13);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn configure_updates_and_persists_preview_lines() {
        let dir = std::env::temp_dir().join(format!("tackmd-app-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let store = Store::temporary(dir.clone());
        let mut app = App {
            controller: null_mut(),
            store,
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };
        assert_eq!(app.store.preview_lines, storage::DEFAULT_PREVIEW_LINES);

        app.configure(dir.clone(), false, true, 6).unwrap();
        assert_eq!(app.store.preview_lines, 6);
        let saved = fs::read_to_string(dir.join("config.ini")).unwrap();
        assert!(saved.contains("preview_lines=6\n"), "saved config: {saved}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinning_open_and_closed_notes_persists_without_scrambling_mtime() {
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;

        let dir = std::env::temp_dir().join(format!("tackmd-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let closed_path = dir.join("Closed.md");
        let open_path = dir.join("Open.md");
        fs::write(&closed_path, "Plain closed note without frontmatter").unwrap();
        fs::write(
            &open_path,
            storage::update_frontmatter("Open note", State::default()),
        )
        .unwrap();

        let set_mtime = |path: &Path, ticks: u64| {
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            let ft = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            unsafe {
                assert_ne!(SetFileTime(file.as_raw_handle(), null(), null(), &ft), 0);
            }
        };
        let t_closed = 133_700_000_000_000_000u64;
        let t_open = 133_800_000_000_000_000u64;
        set_mtime(&closed_path, t_closed);
        set_mtime(&open_path, t_open);

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut app = App {
            controller: null_mut(),
            store: Store::temporary(dir.clone()),
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };

        let closed_rel = Path::new("Closed.md");
        let open_rel = Path::new("Open.md");

        assert!(!app.is_pinned(closed_rel));
        app.set_note_pinned(closed_rel, true).unwrap();
        assert!(app.is_pinned(closed_rel));
        assert_eq!(
            fs::metadata(&closed_path).unwrap().last_write_time(),
            t_closed
        );
        assert!(
            storage::state_from_text(&fs::read_to_string(&closed_path).unwrap())
                .unwrap()
                .pinned
        );

        app.show_note(open_rel, false).unwrap();
        assert!(!app.is_pinned(open_rel));
        app.set_note_pinned(open_rel, true).unwrap();
        assert!(app.is_pinned(open_rel));
        assert!(app.live_note_snapshot(open_rel).unwrap().0.pinned);
        app.hide_note(open_rel, false).unwrap();
        assert!(app.is_pinned(open_rel));
        assert_eq!(fs::metadata(&open_path).unwrap().last_write_time(), t_open);

        app.set_note_pinned(closed_rel, false).unwrap();
        assert!(!app.is_pinned(closed_rel));
        assert_eq!(
            fs::metadata(&closed_path).unwrap().last_write_time(),
            t_closed
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_click_image_focuses_alt_text_and_double_click_opens_viewer() {
        let dir = std::env::temp_dir().join(format!("tackmd-img-click-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let assets = dir.join(".assets");
        fs::create_dir_all(&assets).unwrap();
        let img_path = assets.join("pic.png");
        fs::write(&img_path, b"not-a-png-just-a-file").unwrap();
        let note_path = dir.join("Note.md");
        fs::write(&note_path, "![](.assets/pic.png)\nsecond line").unwrap();

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut app = App {
            controller: null_mut(),
            store: Store::temporary(dir.clone()),
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };
        let rel = Path::new("Note.md");
        app.show_note(rel, false).unwrap();
        let hwnd = *app.notes.get(rel).unwrap();

        // Put cursor on line 1 and simulate focused note so the image renders as a thumbnail.
        let hit_pt = with_note(hwnd, |note| {
            note.focused = true;
            note.editor.select(note.editor.text.len(), false);
            with_layout(hwnd, note, |gdi, dc, ed| {
                for y in 0..200 {
                    for x in 0..200 {
                        if let (_, Action::Image(_)) =
                            gdi.layout.hit(dc, ed, &mut gdi.fonts, note.dpi, x, y)
                        {
                            let margin = note.outer_margin();
                            return POINT {
                                x: x + margin,
                                y: y + margin + note.title_height(),
                            };
                        }
                    }
                }
                POINT::default()
            })
            .unwrap()
        })
        .unwrap();
        assert!(hit_pt.y > 0);

        // 1. Single click places cursor inside `![|]` and does NOT open viewer or start drag.
        let single = click_action(hwnd, packed(hit_pt.x, hit_pt.y), false);
        assert!(single.is_none());
        with_note(hwnd, |note| {
            assert_eq!(note.editor.cursor, 2);
            assert_eq!(note.editor.anchor, 2);
            assert!(!note.editor.dragging);
            assert!(note.image_click.is_some());
        })
        .unwrap();

        // 2. Typing clears pending double-click, and single-click edit inserts alt text.
        unsafe {
            SendMessageW(hwnd, WM_CHAR, 'a' as usize, 0);
        }
        with_note(hwnd, |note| {
            assert_eq!(note.editor.text, "![a](.assets/pic.png)\nsecond line");
            assert!(note.image_click.is_none());
        })
        .unwrap();

        // 3. Double-clicking inside raw mode selects word instead of opening viewer.
        let raw_pt = with_note(hwnd, |note| {
            with_layout(hwnd, note, |gdi, dc, ed| {
                let (cx, cy, _) = gdi.layout.caret(dc, ed, &mut gdi.fonts, note.dpi);
                let margin = note.outer_margin();
                POINT {
                    x: cx + margin,
                    y: cy + margin + note.title_height() + 2,
                }
            })
            .unwrap()
        })
        .unwrap();
        assert!(click_action(hwnd, packed(raw_pt.x, raw_pt.y), false).is_none());
        assert!(click_action(hwnd, packed(raw_pt.x, raw_pt.y), true).is_none());
        with_note(hwnd, |note| {
            assert_eq!(note.editor.selection(), 0..22);
            // Move back to line 1 so thumbnail renders again.
            note.editor.select(note.editor.text.len(), false);
        })
        .unwrap();

        // 4. Single-clicking an image with existing alt text places cursor at the end (`![a|]`).
        assert!(click_action(hwnd, packed(hit_pt.x, hit_pt.y), false).is_none());
        with_note(hwnd, |note| {
            assert_eq!(note.editor.cursor, 3);
            assert_eq!(note.editor.anchor, 3);
            assert!(note.image_click.is_some());
        })
        .unwrap();

        // 5. Double click (WM_LBUTTONDOWN followed by WM_LBUTTONDBLCLK at same coords) opens viewer!
        let dbl = click_action(hwnd, packed(hit_pt.x, hit_pt.y), true);
        assert_eq!(dbl, Some(wide(dir.join(".assets/pic.png"))));
        with_note(hwnd, |note| {
            assert_eq!(note.editor.cursor, 3);
            assert_eq!(note.editor.anchor, 3);
            assert!(note.image_click.is_none());
        })
        .unwrap();

        unsafe {
            DestroyWindow(hwnd);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn note_window_omits_thickframe_and_preserves_edge_resize() {
        unsafe extern "system" fn grow_timer(hwnd: HWND, _: u32, id: usize, _: u32) {
            unsafe {
                KillTimer(hwnd, id);
                PostMessageW(hwnd, WM_KEYDOWN, VK_RIGHT as usize, 0);
                PostMessageW(hwnd, WM_KEYDOWN, VK_DOWN as usize, 0);
                PostMessageW(hwnd, WM_KEYDOWN, VK_RETURN as usize, 0);
            }
        }
        unsafe extern "system" fn shrink_timer(hwnd: HWND, _: u32, id: usize, _: u32) {
            unsafe {
                KillTimer(hwnd, id);
                for _ in 0..250 {
                    PostMessageW(hwnd, WM_KEYDOWN, VK_LEFT as usize, 0);
                    PostMessageW(hwnd, WM_KEYDOWN, VK_UP as usize, 0);
                }
                PostMessageW(hwnd, WM_KEYDOWN, VK_RETURN as usize, 0);
            }
        }

        let dir = std::env::temp_dir().join(format!("tackmd-no-thickframe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Note.md"), "Body").unwrap();

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut app = App {
            controller: null_mut(),
            store: Store::temporary(dir.clone()),
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };
        let rel = Path::new("Note.md");
        app.show_note(rel, false).unwrap();
        let hwnd = *app.notes.get(rel).unwrap();

        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_eq!(style & WS_THICKFRAME, 0);
            assert_eq!(style & WS_MAXIMIZEBOX, 0);
            assert_eq!(style & NOTE_STYLE, NOTE_STYLE);

            let rect = window_rect(hwnd);
            let (margin, dpi) = with_note(hwnd, |note| (note.outer_margin(), note.dpi)).unwrap();
            let mid_x = (rect.left + rect.right) / 2;
            let mid_y = (rect.top + rect.bottom) / 2;
            let edges = [
                // Outer transparent ring
                (rect.left, mid_y, HTLEFT, IDC_SIZEWE),
                (rect.right - 1, mid_y, HTRIGHT, IDC_SIZEWE),
                (mid_x, rect.top, HTTOP, IDC_SIZENS),
                (rect.left, rect.top, HTTOPLEFT, IDC_SIZENWSE),
                (rect.right - 1, rect.top, HTTOPRIGHT, IDC_SIZENESW),
                (mid_x, rect.bottom - 1, HTBOTTOM, IDC_SIZENS),
                (rect.left, rect.bottom - 1, HTBOTTOMLEFT, IDC_SIZENESW),
                (rect.right - 1, rect.bottom - 1, HTBOTTOMRIGHT, IDC_SIZENWSE),
                // 1-DIP inner edge
                (rect.left + margin, mid_y, HTLEFT, IDC_SIZEWE),
                (rect.right - margin - 1, mid_y, HTRIGHT, IDC_SIZEWE),
                (mid_x, rect.top + margin, HTTOP, IDC_SIZENS),
                (rect.left + margin, rect.top + margin, HTTOPLEFT, IDC_SIZENWSE),
                (rect.right - margin - 1, rect.top + margin, HTTOPRIGHT, IDC_SIZENESW),
                (mid_x, rect.bottom - margin - 1, HTBOTTOM, IDC_SIZENS),
                (rect.left + margin, rect.bottom - margin - 1, HTBOTTOMLEFT, IDC_SIZENESW),
                (rect.right - margin - 1, rect.bottom - margin - 1, HTBOTTOMRIGHT, IDC_SIZENWSE),
            ];
            for (x, y, expected_hit, expected_cursor) in edges {
                let hit = SendMessageW(hwnd, WM_NCHITTEST, 0, packed(x, y));
                assert_eq!(hit, expected_hit as LRESULT);
                let handled = SendMessageW(hwnd, WM_SETCURSOR, hwnd as usize, hit as LPARAM);
                assert_eq!(handled, 1);
                assert_eq!(GetCursor(), LoadCursorW(null_mut(), expected_cursor));
            }

            SendMessageW(hwnd, WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0);
            assert_eq!(IsZoomed(hwnd), 0);
            SendMessageW(hwnd, WM_NCLBUTTONDBLCLK, HTTOP as usize, 0);
            assert_eq!(IsZoomed(hwnd), 0);

            let initial_w = rect.right - rect.left;
            let initial_h = rect.bottom - rect.top;
            SetTimer(hwnd, 100, 15, Some(grow_timer));
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                HTBOTTOMRIGHT as usize,
                packed(rect.right - 1, rect.bottom - 1),
            );
            let grown = window_rect(hwnd);
            assert!(grown.right - grown.left > initial_w);
            assert!(grown.bottom - grown.top > initial_h);

            SetTimer(hwnd, 101, 15, Some(shrink_timer));
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                HTBOTTOMRIGHT as usize,
                packed(grown.right - 1, grown.bottom - 1),
            );
            let shrunk = window_rect(hwnd);
            with_note(hwnd, |note| {
                assert_eq!(note.state.w, (shrunk.right - shrunk.left) - margin * 2);
                assert_eq!(note.state.h, (shrunk.bottom - shrunk.top) - margin * 2);
                assert_eq!(note.state.w, scale(150, dpi));
                assert_eq!(note.state.h, scale(100, dpi));
            })
            .unwrap();
            assert_eq!(shrunk.right - shrunk.left, scale(150, dpi) + margin * 2);
            assert_eq!(shrunk.bottom - shrunk.top, scale(100, dpi) + margin * 2);

            DestroyWindow(hwnd);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dwm_transparency_bounds_persistence_and_hit_testing() {
        let dir = std::env::temp_dir().join(format!("tackmd-outer-margin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let saved_state = State {
            x: 0,
            y: 0,
            w: 300,
            h: 240,
            mode: Mode::Normal,
            visible: true,
            pinned: false,
            color: storage::DEFAULT_CUSTOM_COLOR,
            opacity: 100,
        };
        let note_path = dir.join("Note.md");
        fs::write(&note_path, storage::update_frontmatter("Body", saved_state)).unwrap();

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut app = App {
            controller: null_mut(),
            store: Store::temporary(dir.clone()),
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };
        let rel = Path::new("Note.md");
        app.show_note(rel, false).unwrap();
        let hwnd = *app.notes.get(rel).unwrap();

        let (dpi, margin, title_h) =
            with_note(hwnd, |note| (note.dpi, note.outer_margin(), note.title_height())).unwrap();
        assert_eq!(margin, scale(8, dpi));

        // 1. DWM attributes set on WM_CREATE and re-applied on WM_DWMCOMPOSITIONCHANGED.
        unsafe {
            for trigger in [false, true] {
                if trigger {
                    SendMessageW(hwnd, WM_DWMCOMPOSITIONCHANGED, 0, 0);
                }
                let mut corner: DWM_WINDOW_CORNER_PREFERENCE = 0;
                if DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&mut corner as *mut DWM_WINDOW_CORNER_PREFERENCE).cast(),
                    std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
                ) >= 0
                {
                    assert_eq!(corner, DWMWCP_DONOTROUND);
                }
                let mut border: u32 = 0;
                if DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR as u32,
                    (&mut border as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                ) >= 0
                {
                    assert_eq!(border, DWMWA_COLOR_NONE);
                }
            }
        }

        // 2. Expanded HWND bounds and MINMAXINFO, while saved visual state is unshifted.
        let rect = window_rect(hwnd);
        assert_eq!(rect.left, -margin);
        assert_eq!(rect.top, -margin);
        assert_eq!(rect.right, 300 + margin);
        assert_eq!(rect.bottom, 240 + margin);
        with_note(hwnd, |note| {
            assert_eq!(note.state.x, 0);
            assert_eq!(note.state.y, 0);
            assert_eq!(note.state.w, 300);
            assert_eq!(note.state.h, 240);
            assert!(!note.state_dirty);
        })
        .unwrap();

        let mut minmax = MINMAXINFO::default();
        unsafe {
            SendMessageW(
                hwnd,
                WM_GETMINMAXINFO,
                0,
                (&mut minmax as *mut MINMAXINFO) as LPARAM,
            );
        }
        assert_eq!(minmax.ptMinTrackSize.x, scale(150, dpi) + margin * 2);
        assert_eq!(minmax.ptMinTrackSize.y, scale(100, dpi) + margin * 2);

        // 3. WM_NCHITTEST interior titlebar, buttons, content, and 1-DIP inner edge vs interior.
        let inner_edge = scale(1, dpi);
        let title_drag_x = rect.left + margin + scale(45, dpi);
        let title_drag_y = rect.top + margin + inner_edge;
        assert_eq!(
            unsafe { SendMessageW(hwnd, WM_NCHITTEST, 0, packed(title_drag_x, title_drag_y)) },
            HTCAPTION as LRESULT
        );
        // Right above inner edge (inside 1-DIP inner border) is HTTOP.
        assert_eq!(
            unsafe { SendMessageW(hwnd, WM_NCHITTEST, 0, packed(title_drag_x, rect.top + margin)) },
            HTTOP as LRESULT
        );
        // Plus button in titlebar is HTCLIENT.
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(rect.left + margin + scale(15, dpi), rect.top + margin + scale(15, dpi)),
                )
            },
            HTCLIENT as LRESULT
        );
        // Close button interior is HTCLIENT, while its 1-DIP right edge is HTRIGHT.
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(rect.right - margin - scale(10, dpi), rect.top + margin + scale(15, dpi)),
                )
            },
            HTCLIENT as LRESULT
        );
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(rect.right - margin - 1, rect.top + margin + scale(15, dpi)),
                )
            },
            HTRIGHT as LRESULT
        );
        // Content interior is HTCLIENT.
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(rect.left + margin + scale(20, dpi), rect.top + margin + title_h + 10),
                )
            },
            HTCLIENT as LRESULT
        );

        // 4. Keyboard context menu fallback is offset by outer margin.
        let menu_pos = context_menu_origin(hwnd, packed(-1, -1));
        assert_eq!(menu_pos, (scale(12, dpi), title_h));

        // 5. Moving/resizing saves only the inner visual UI rectangle, and DPI change scales the 8-DIP margin.
        let dpi_144 = 144u32;
        let margin_144 = scale(8, dpi_144);
        assert_eq!(margin_144, 12);
        let scaled_rect = RECT {
            left: 100 - margin_144,
            top: 120 - margin_144,
            right: 100 + 450 + margin_144,
            bottom: 120 + 360 + margin_144,
        };
        unsafe {
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                (dpi_144 as usize) | ((dpi_144 as usize) << 16),
                (&scaled_rect as *const RECT) as LPARAM,
            );
        }
        let mut minmax_144 = MINMAXINFO::default();
        unsafe {
            SendMessageW(
                hwnd,
                WM_GETMINMAXINFO,
                0,
                (&mut minmax_144 as *mut MINMAXINFO) as LPARAM,
            );
        }
        assert_eq!(
            minmax_144.ptMinTrackSize.x,
            scale(150, dpi_144) + margin_144 * 2
        );
        assert_eq!(
            minmax_144.ptMinTrackSize.y,
            scale(100, dpi_144) + margin_144 * 2
        );
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(scaled_rect.left + margin_144 + scale(1, dpi_144) - 1, 200),
                )
            },
            HTLEFT as LRESULT
        );
        assert_eq!(
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    0,
                    packed(scaled_rect.left + margin_144 + scale(1, dpi_144), 200),
                )
            },
            HTCLIENT as LRESULT
        );

        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                50 - margin_144,
                60 - margin_144,
                340 + margin_144 * 2,
                260 + margin_144 * 2,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
        app.hide_note(rel, true).unwrap();
        let persisted = storage::state_from_text(&fs::read_to_string(&note_path).unwrap()).unwrap();
        assert_eq!(persisted.x, 50);
        assert_eq!(persisted.y, 60);
        assert_eq!(persisted.w, 340);
        assert_eq!(persisted.h, 260);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn banded_dib_premultiplied_alpha_opacity_and_translucent_caret() {
        let dir = std::env::temp_dir().join(format!("tackmd-alpha-paint-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Large visual size (900x700) exceeds 600 KiB so multi-strip banding is exercised.
        let saved_state = State {
            x: 40,
            y: 40,
            w: 900,
            h: 700,
            mode: Mode::Normal,
            visible: true,
            pinned: false,
            color: rgb(255, 246, 194),
            opacity: 100,
        };
        fs::write(
            dir.join("Note.md"),
            storage::update_frontmatter("Hello world", saved_state),
        )
        .unwrap();

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let mut app = App {
            controller: null_mut(),
            store: Store::temporary(dir.clone()),
            manager: null_mut(),
            notes: BTreeMap::new(),
            watcher: None,
            taskbar_created: 0,
            state_dirty: false,
            benchmark: None,
            exit_pending: false,
            foreground_hook: null_mut(),
            desktop_focused: false,
        };
        let rel = Path::new("Note.md");
        app.show_note(rel, false).unwrap();
        let hwnd = *app.notes.get(rel).unwrap();

        let full = client_rect(hwnd);
        let (w, h) = (full.right, full.bottom);
        assert!(i64::from(w) * i64::from(h) * 4 > i64::from(MAX_SCRATCH_BYTES));
        let (margin, title_h) = with_note(hwnd, |note| (note.outer_margin(), note.title_height())).unwrap();

        // Create a 32-bit top-down BI_RGB target DIB to capture exact per-pixel BGRA output.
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
        let mut bits: *mut c_void = null_mut();
        let target_dc = unsafe { CreateCompatibleDC(null_mut()) };
        let target_bmp = unsafe {
            CreateDIBSection(target_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0)
        };
        assert!(!target_bmp.is_null() && !bits.is_null());
        let old = unsafe { SelectObject(target_dc, target_bmp) };
        let pixel_at = |x: i32, y: i32| -> u32 {
            unsafe {
                GdiFlush();
                *bits.cast::<u32>().add((y * w + x) as usize)
            }
        };

        // 1. Paint at 100% opacity while focused: outer ring is 0x00000000, inner has A=0xFF.
        unsafe {
            SendMessageW(hwnd, WM_SETFOCUS, 0, 0);
        }
        with_note(hwnd, |note| {
            assert!(note.has_caret);
            assert!(note.caret_bitmap.is_null());
            paint_to_dc(hwnd, note, target_dc, full);
        })
        .unwrap();

        for &(x, y) in &[
            (0, 0),
            (margin - 1, margin - 1),
            (w - 1, 0),
            (0, h - 1),
            (w - 1, h - 1),
            (w / 2, margin - 1),
            (w / 2, h - margin),
        ] {
            assert_eq!(pixel_at(x, y), 0x0000_0000, "outer pixel ({x}, {y}) must be transparent");
        }
        // Bottom band pixel inside inner paper rect (proves banding worked without alpha-zeroing fallback).
        let paper = rgb(255, 246, 194);
        let expected_paper_100 = 0xff00_0000
            | ((paper >> 16) & 0xff)
            | (paper & 0xff00)
            | ((paper & 0xff) << 16);
        assert_eq!(pixel_at(w / 2, h - margin - 2), expected_paper_100);
        // Titlebar pixel inside inner rect.
        let title_px = pixel_at(w / 2, margin + 2);
        assert_eq!(title_px >> 24, 0xff);

        // 2. Switch to 50% opacity: NO WS_EX_LAYERED, blank 1bpp system caret, premultiplied pixels & caret.
        set_note_opacity(hwnd, 50, true);
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        assert_eq!(ex_style & WS_EX_LAYERED, 0);

        let caret_pos = with_note(hwnd, |note| {
            assert!(note.has_caret);
            assert!(!note.caret_bitmap.is_null());
            let mut bm = BITMAP::default();
            unsafe {
                assert_ne!(
                    GetObjectW(
                        note.caret_bitmap,
                        std::mem::size_of::<BITMAP>() as i32,
                        (&mut bm as *mut BITMAP).cast()
                    ),
                    0
                );
            }
            assert_eq!(bm.bmBitsPixel, 1);
            paint_to_dc(hwnd, note, target_dc, full);
            note.caret_rect.unwrap()
        })
        .unwrap();

        let alpha50 = (50u32 * 255 + 50) / 100;
        assert_eq!(pixel_at(0, 0), 0x0000_0000);
        let paper_50 = pixel_at(w / 2, h - margin - 2);
        assert_eq!(paper_50 >> 24, alpha50);
        // Premultiplied channel <= alpha50.
        assert!((paper_50 & 0xff) <= alpha50);
        assert!(((paper_50 >> 8) & 0xff) <= alpha50);
        assert!(((paper_50 >> 16) & 0xff) <= alpha50);

        // Premultiplied caret pixel at caret_rect matches premultiplied palette.text.
        assert!(caret_pos.left >= margin);
        assert!(caret_pos.top >= margin + title_h);
        let text_color = Palette::custom(paper).text;
        let expected_caret = (((((text_color >> 16) & 0xff) * alpha50) + 127) / 255)
            | (((((text_color >> 8) & 0xff) * alpha50) + 127) / 255) << 8
            | ((((text_color & 0xff) * alpha50 + 127) / 255) << 16)
            | (alpha50 << 24);
        assert_eq!(pixel_at(caret_pos.left, caret_pos.top + 2), expected_caret);

        // 3. System caret position is offset by the margin inset, and CARET_TIMER toggles the drawn caret.
        let mut sys_caret = POINT::default();
        unsafe {
            assert_ne!(GetCaretPos(&mut sys_caret), 0);
            assert_eq!(sys_caret.x, caret_pos.left);
            assert_eq!(sys_caret.y, caret_pos.top);
            SendMessageW(hwnd, WM_TIMER, CARET_TIMER, 0);
        }
        with_note(hwnd, |note| {
            assert!(!note.caret_visible);
            paint_to_dc(hwnd, note, target_dc, full);
        })
        .unwrap();
        let expected_paper_50 = ((((paper >> 16) & 0xff) * alpha50 + 127) / 255)
            | (((((paper >> 8) & 0xff) * alpha50 + 127) / 255) << 8)
            | ((((paper & 0xff) * alpha50 + 127) / 255) << 16)
            | (alpha50 << 24);
        assert_eq!(
            pixel_at(caret_pos.left, caret_pos.top + 2),
            expected_paper_50
        );

        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            SelectObject(target_dc, old);
            DeleteObject(target_bmp);
            DeleteDC(target_dc);
            DestroyWindow(hwnd);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_title_rename_edits_commits_cancels_and_paints_premultiplied() {
        let dir = std::env::temp_dir().join(format!("tackmd-inline-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let original = dir.join("Note.md");
        fs::write(&original, "Hello body").unwrap();

        let _ = registration(NOTE_CLASS, Some(note_proc), CS_DBLCLKS);
        let _ = registration(CONTROL_CLASS, Some(controller_proc), 0);
        let controller = unsafe {
            CreateWindowExW(
                0,
                CONTROL_CLASS,
                w!("tackmd"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        let prev_app = APP.with(|cell| {
            cell.replace(Some(App {
                controller,
                store: Store::temporary(dir.clone()),
                manager: null_mut(),
                notes: BTreeMap::new(),
                watcher: None,
                taskbar_created: 0,
                state_dirty: false,
                benchmark: None,
                exit_pending: false,
                foreground_hook: null_mut(),
                desktop_focused: false,
            }))
        });
        let hwnd = with_app(|app| {
            app.show_note(Path::new("Note.md"), false).unwrap();
            *app.notes.get(Path::new("Note.md")).unwrap()
        })
        .unwrap();

        let (label, edit_box, title_rect) = with_note(hwnd, |note| {
            let tr = note.title_rect(hwnd);
            (note.title_label_rect(tr), note.title_edit_box_rect(tr), tr)
        })
        .unwrap();
        let to_screen_lparam = |x: i32, y: i32| {
            let mut pt = POINT { x, y };
            unsafe {
                ClientToScreen(hwnd, &mut pt);
            }
            packed(pt.x, pt.y)
        };
        let cx = (label.left + label.right) / 2;
        let cy = (label.top + label.bottom) / 2;

        // 1. Gaps and non-caption edges do not start inline rename.
        unsafe {
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDBLCLK,
                HTCAPTION as usize,
                to_screen_lparam(label.left - 1, cy),
            );
            SendMessageW(hwnd, WM_NCLBUTTONDBLCLK, HTTOP as usize, to_screen_lparam(cx, cy));
        }
        assert!(with_note(hwnd, |note| note.title_edit.is_none()).unwrap());

        // 2. Double-clicking title label opens inline edit with all text selected.
        unsafe {
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDBLCLK,
                HTCAPTION as usize,
                to_screen_lparam(cx, cy),
            );
        }
        with_note(hwnd, |note| {
            let edit = note.title_edit.as_ref().unwrap();
            assert_eq!(edit.text, "Note");
            assert_eq!(edit.selection(), 0..4);
        })
        .unwrap();
        let box_screen = to_screen_lparam((edit_box.left + edit_box.right) / 2, cy);
        assert_eq!(
            unsafe { SendMessageW(hwnd, WM_NCHITTEST, 0, box_screen) },
            HTCLIENT as LRESULT
        );

        // 3. Typing replaces selection; Escape cancels without touching disk.
        unsafe {
            SendMessageW(hwnd, WM_CHAR, b'X' as usize, 0);
            SendMessageW(hwnd, WM_KEYDOWN, VK_ESCAPE as usize, 0);
        }
        assert!(with_note(hwnd, |note| note.title_edit.is_none()).unwrap());
        assert_eq!(with_note(hwnd, |note| note.title.clone()).unwrap(), "Note");
        assert!(original.exists());

        // 4. Premultiplied alpha painting at 50% opacity keeps outer margin transparent
        //    and CARET_TIMER blinks the inline title caret inside title_rect.
        set_note_opacity(hwnd, 50, false);
        unsafe {
            SendMessageW(hwnd, WM_SETFOCUS, 0, 0);
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDBLCLK,
                HTCAPTION as usize,
                to_screen_lparam(cx, cy),
            );
        }
        let full = client_rect(hwnd);
        let (w, h) = (full.right, full.bottom);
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
        let mut bits: *mut c_void = null_mut();
        let target_dc = unsafe { CreateCompatibleDC(null_mut()) };
        let target_bmp = unsafe {
            CreateDIBSection(target_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0)
        };
        let old = unsafe { SelectObject(target_dc, target_bmp) };
        let pixel_at = |x: i32, y: i32| -> u32 {
            unsafe {
                GdiFlush();
                *bits.cast::<u32>().add((y * w + x) as usize)
            }
        };
        let caret = with_note(hwnd, |note| {
            paint_to_dc(hwnd, note, target_dc, full);
            note.caret_rect.unwrap()
        })
        .unwrap();
        assert!(caret.top >= title_rect.top && caret.bottom <= title_rect.bottom);
        assert_eq!(pixel_at(0, 0), 0x0000_0000);
        let alpha50 = (50u32 * 255 + 50) / 100;
        let box_px = pixel_at(edit_box.left + 2, edit_box.top + 2);
        assert_eq!(box_px >> 24, alpha50);
        unsafe {
            SendMessageW(hwnd, WM_TIMER, CARET_TIMER, 0);
        }
        assert!(!with_note(hwnd, |note| note.caret_visible).unwrap());
        unsafe {
            SelectObject(target_dc, old);
            DeleteObject(target_bmp);
            DeleteDC(target_dc);
        }

        // 5. Typing a new name and pressing Enter renames the file and updates note state.
        for ch in "Renamed".bytes() {
            unsafe {
                SendMessageW(hwnd, WM_CHAR, ch as usize, 0);
            }
        }
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, VK_RETURN as usize, 0);
        }
        assert!(with_note(hwnd, |note| note.title_edit.is_none()).unwrap());
        assert_eq!(
            with_note(hwnd, |note| note.title.clone()).unwrap(),
            "Renamed"
        );
        assert!(!original.exists());
        assert!(dir.join("Renamed.md").exists());

        unsafe {
            DestroyWindow(hwnd);
            if !controller.is_null() {
                DestroyWindow(controller);
            }
        }
        APP.with(|cell| {
            cell.replace(prev_app);
        });
        let _ = fs::remove_dir_all(&dir);
    }
}
