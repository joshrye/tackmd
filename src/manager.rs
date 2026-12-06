use crate::{
    app::{App, with_app},
    storage, tags,
    win::*,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::CoTaskMemFree, LibraryLoader::GetModuleHandleW},
        UI::{
            Controls::*,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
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
const FILTER: u16 = 101;
const TAGS: u16 = 102;
const NOTES: u16 = 103;
const SHOW: u16 = 104;
const NEW_NOTE: u16 = 105;
const EDIT_TAGS: u16 = 106;
const RENAME: u16 = 107;
const DELETE: u16 = 109;
const SETTINGS: u16 = 110;
const VALUE: u16 = 120;
const BROWSE: u16 = 121;
const CHECK: u16 = 122;
const LABEL: u16 = 123;
const TASKBAR_CHECK: u16 = 124;

pub fn register() -> io::Result<()> {
    for (class, proc) in [
        (MANAGER, manager_proc as WNDPROCFunction),
        (FORM, form_proc as WNDPROCFunction),
    ] {
        let spec = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: unsafe { GetModuleHandleW(null()) },
            hIcon: unsafe { LoadIconW(GetModuleHandleW(null()), crate::win::APP_ICON) },
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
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
        670,
        430,
        WS_OVERLAPPEDWINDOW,
        null(),
    );
    if window.is_null() {
        error(owner, last_error());
        return;
    }
    with_app(|app| app.manager = window);
    refresh(window, None);
    unsafe {
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
        SetFocus(GetDlgItem(window, i32::from(FILTER)));
    }
}

pub fn refresh_soon(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, REFRESH, 0, 0);
        }
    }
}

fn create_window(
    class: *const u16,
    title: &str,
    owner: HWND,
    width: i32,
    height: i32,
    style: u32,
    params: *const std::ffi::c_void,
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
        let mut text = vec![0; size as usize + 1];
        let len = GetWindowTextW(hwnd, text.as_mut_ptr(), size + 1);
        String::from_utf16_lossy(&text[..len as usize])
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

fn manager_layout(hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = |value| scale(value, dpi);
    let rect = client_rect(hwnd);
    let left = (rect.right / 3).clamp(s(130), s(218));
    let content = rect.bottom - s(98);
    move_control(hwnd, FILTER, s(12), s(12), rect.right - s(24), s(24));
    move_control(hwnd, TAGS, s(12), s(48), left - s(18), content);
    move_control(
        hwnd,
        NOTES,
        left + s(6),
        s(48),
        rect.right - left - s(18),
        content,
    );
    let width = (rect.right - s(54)) / 6;
    for (index, id) in [SHOW, NEW_NOTE, EDIT_TAGS, RENAME, DELETE, SETTINGS]
        .into_iter()
        .enumerate()
    {
        move_control(
            hwnd,
            id,
            s(12) + index as i32 * (width + s(6)),
            rect.bottom - s(39),
            width,
            s(27),
        );
    }
}

struct NoteEntry {
    path: PathBuf,
    tags: Vec<String>,
}

#[derive(Default)]
struct Manager {
    tags: Vec<String>,
    notes: Vec<NoteEntry>,
    visible: Vec<usize>,
}

fn with_manager<T>(hwnd: HWND, use_state: impl FnOnce(&mut Manager) -> T) -> Option<T> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Manager>;
    if ptr.is_null() {
        return None;
    }
    let mut state = unsafe { &*ptr }.try_borrow_mut().ok()?;
    Some(use_state(&mut state))
}

unsafe extern "system" fn manager_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    Box::into_raw(Box::new(RefCell::new(Manager::default()))) as isize,
                );
            }
            let filter = child(
                hwnd,
                w!("EDIT"),
                "",
                ES_AUTOHSCROLL as u32 | WS_TABSTOP,
                WS_EX_CLIENTEDGE,
                FILTER,
            );
            unsafe {
                SendMessageW(
                    filter,
                    EM_SETCUEBANNER,
                    1,
                    w!("Filter by title or #tag") as LPARAM,
                );
            }
            child(
                hwnd,
                w!("LISTBOX"),
                "",
                LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32 | WS_VSCROLL | WS_TABSTOP,
                WS_EX_CLIENTEDGE,
                TAGS,
            );
            child(
                hwnd,
                w!("LISTBOX"),
                "",
                LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32 | WS_VSCROLL | WS_TABSTOP,
                WS_EX_CLIENTEDGE,
                NOTES,
            );
            for (id, name) in [
                (SHOW, "Show"),
                (NEW_NOTE, "New note"),
                (EDIT_TAGS, "Edit tags"),
                (RENAME, "Rename"),
                (DELETE, "Delete"),
                (SETTINGS, "Settings"),
            ] {
                button(hwnd, name, id, 0);
            }
            apply_font(hwnd);
            manager_layout(hwnd);
            return 0;
        }
        WM_COMMAND => {
            let id = wp as u16;
            let notice = (wp >> 16) as u16 as u32;
            match (id, notice) {
                (FILTER, EN_CHANGE) | (TAGS, LBN_SELCHANGE) => populate(hwnd),
                (NOTES, value) if value == LBN_SELCHANGE => update_buttons(hwnd),
                (NOTES, value) if value == LBN_DBLCLK => execute(hwnd, SHOW),
                (SHOW..=SETTINGS, BN_CLICKED) => execute(hwnd, id),
                _ => (),
            }
            return 0;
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
            refresh(hwnd, selection(hwnd));
            return 0;
        }
        WM_SIZE => {
            manager_layout(hwnd);
            return 0;
        }
        WM_GETMINMAXINFO => {
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
            let bounds = unsafe { &mut *(lp as *mut MINMAXINFO) };
            bounds.ptMinTrackSize.x = scale(600, dpi);
            bounds.ptMinTrackSize.y = scale(255, dpi);
        }
        WM_DPICHANGED => {
            dpi_change(hwnd, lp);
            manager_layout(hwnd);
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

thread_local! { static UI_FONTS: RefCell<crate::editor::Fonts> = RefCell::new(crate::editor::Fonts::default()); }

fn apply_font(hwnd: HWND) {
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
    apply_font(hwnd);
}

const ALL_NOTES: usize = 0;
const UNTAGGED: usize = 1;
const FIRST_TAG: usize = 2;

fn list_index(hwnd: HWND, control: u16) -> usize {
    unsafe { SendMessageW(item(hwnd, control), LB_GETCURSEL, 0, 0) as usize }
}

fn list_add(list: HWND, label: &str) -> bool {
    let label = wide(label);
    unsafe { SendMessageW(list, LB_ADDSTRING, 0, label.as_ptr() as LPARAM) >= 0 }
}

fn refresh(hwnd: HWND, selected: Option<PathBuf>) {
    let Some(root) = with_app(|app| app.store.root.clone()) else {
        return;
    };
    let paths = match storage::note_files(&root) {
        Ok(paths) => paths,
        Err(err) => {
            error(hwnd, err);
            return;
        }
    };
    let notes: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let tags = storage::read_tags(&root.join(&path)).unwrap_or_default();
            NoteEntry { path, tags }
        })
        .collect();
    let tags = notes
        .iter()
        .flat_map(|note| note.tags.iter().cloned())
        .collect::<BTreeSet<_>>();
    let list = item(hwnd, TAGS);
    let index = list_index(hwnd, TAGS);
    with_manager(hwnd, |state| {
        let old = index
            .checked_sub(FIRST_TAG)
            .and_then(|i| state.tags.get(i))
            .cloned();
        state.notes = notes;
        state.visible.clear();
        state.tags.clear();
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
        }
        list_add(list, "All notes");
        list_add(list, "Untagged");
        let mut next = if index == UNTAGGED {
            UNTAGGED
        } else {
            ALL_NOTES
        };
        for tag in tags {
            if list_add(list, &format!("#{tag}")) {
                if old.as_ref() == Some(&tag) {
                    next = FIRST_TAG + state.tags.len();
                }
                state.tags.push(tag);
            }
        }
        unsafe {
            SendMessageW(list, LB_SETCURSEL, next, 0);
            SendMessageW(list, WM_SETREDRAW, 1, 0);
            InvalidateRect(list, null(), 1);
        }
    });
    populate_with_selection(hwnd, selected);
}

fn populate(hwnd: HWND) {
    populate_with_selection(hwnd, selection(hwnd));
}

fn populate_with_selection(hwnd: HWND, selected: Option<PathBuf>) {
    let query = text(item(hwnd, FILTER)).to_lowercase();
    let list = item(hwnd, NOTES);
    let index = list_index(hwnd, TAGS);
    with_app(|app| {
        with_manager(hwnd, |state| {
            let selected_tag = index.checked_sub(FIRST_TAG).and_then(|i| state.tags.get(i));
            state.visible.clear();
            let mut next = None;
            unsafe {
                SendMessageW(list, WM_SETREDRAW, 0, 0);
                SendMessageW(list, LB_RESETCONTENT, 0, 0);
            }
            for (i, note) in state.notes.iter().enumerate() {
                if index == UNTAGGED && !note.tags.is_empty()
                    || selected_tag.is_some_and(|tag| !note.tags.contains(tag))
                {
                    continue;
                }
                let name = note.path.file_stem().unwrap_or_default().to_string_lossy();
                if !query.is_empty() {
                    let title = name.to_lowercase();
                    if !query.split_whitespace().all(|term| {
                        if let Some(tag) = term.strip_prefix('#') {
                            !tag.is_empty() && note.tags.iter().any(|name| name.starts_with(tag))
                        } else {
                            title.contains(term)
                        }
                    }) {
                        continue;
                    }
                }
                let mark = if app.is_open(&note.path) {
                    "●"
                } else {
                    "○"
                };
                let label = if note.tags.is_empty() {
                    format!("{mark}  {name}")
                } else {
                    format!("{mark}  {name}   ·   {}", tags::label(&note.tags))
                };
                if list_add(list, &label) {
                    if selected.as_ref() == Some(&note.path) {
                        next = Some(state.visible.len());
                    }
                    state.visible.push(i);
                }
            }
            unsafe {
                if let Some(index) = next {
                    SendMessageW(list, LB_SETCURSEL, index, 0);
                }
                SendMessageW(list, WM_SETREDRAW, 1, 0);
                InvalidateRect(list, null(), 1);
            }
        });
    });
    update_buttons(hwnd);
}

fn selection(hwnd: HWND) -> Option<PathBuf> {
    let selected = list_index(hwnd, NOTES);
    with_manager(hwnd, |state| {
        state
            .visible
            .get(selected)
            .map(|&index| state.notes[index].path.clone())
    })
    .flatten()
}

fn update_buttons(hwnd: HWND) {
    let note = selection(hwnd);
    let open = with_app(|app| note.as_ref().is_some_and(|path| app.is_open(path))).unwrap_or(false);
    set_text(item(hwnd, SHOW), if open { "Hide" } else { "Show" });
    for id in [SHOW, EDIT_TAGS, RENAME, DELETE] {
        unsafe {
            EnableWindow(item(hwnd, id), i32::from(note.is_some()));
        }
    }
}

fn execute(hwnd: HWND, command: u16) {
    if command == SETTINGS {
        settings(hwnd);
        return;
    }
    let mut selected = selection(hwnd);
    let result = if command == NEW_NOTE {
        let Some((title, _)) = form(hwnd, "New note", "Name", "", None) else {
            return;
        };
        let index = list_index(hwnd, TAGS);
        let inherited = with_manager(hwnd, |state| {
            index
                .checked_sub(FIRST_TAG)
                .and_then(|i| state.tags.get(i))
                .cloned()
        })
        .flatten();
        with_app(|app| app.new_note(Some(&title), inherited.as_slice()))
            .unwrap_or_else(|| Err(last_error()))
            .map(|path| selected = Some(path))
    } else {
        let Some(path) = selected.clone() else {
            return;
        };
        let apply = |operation: &mut dyn FnMut(&mut App) -> io::Result<()>| {
            with_app(operation).unwrap_or_else(|| Err(last_error()))
        };
        match command {
            SHOW => apply(&mut |app| {
                if app.is_open(&path) {
                    app.hide_note(&path, false)
                } else {
                    app.show_note(&path, true)
                }
            }),
            EDIT_TAGS => {
                let initial = with_manager(hwnd, |state| {
                    state
                        .notes
                        .iter()
                        .find(|note| note.path == path)
                        .map(|note| tags::label(&note.tags))
                })
                .flatten()
                .unwrap_or_default();
                let Some((value, _)) = form(
                    hwnd,
                    "Edit tags",
                    "Tags separated by spaces or commas",
                    &initial,
                    None,
                ) else {
                    return;
                };
                tags::parse(&value).and_then(|tags| apply(&mut |app| app.edit_tags(&path, &tags)))
            }
            RENAME => {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let Some((name, _)) = form(hwnd, "Rename", "Name", &name, None) else {
                    return;
                };
                let name = name.strip_suffix(".md").unwrap_or(&name);
                storage::name(name).and_then(|name| {
                    let new = PathBuf::from(format!("{name}.md"));
                    if new != path {
                        apply(&mut |app| app.rename(&path, &new))?;
                        selected = Some(new);
                    }
                    Ok(())
                })
            }
            DELETE => {
                let question = wide(format!("Delete ‘{}’ from disk?", path.display()));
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
                apply(&mut |app| app.delete(&path))
            }
            _ => return,
        }
    };
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd, selected);
    }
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
                    button(hwnd, "Browse…", BROWSE, 0);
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
            apply_font(hwnd);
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
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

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
