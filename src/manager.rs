use crate::{
    app::{App, with_app},
    storage,
    win::*,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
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
const TREE: u16 = 102;
const NOTES: u16 = 103;
const SHOW: u16 = 104;
const NEW_NOTE: u16 = 105;
const NEW_FOLDER: u16 = 106;
const RENAME: u16 = 107;
const MOVE: u16 = 108;
const DELETE: u16 = 109;
const SETTINGS: u16 = 110;
const VALUE: u16 = 120;
const BROWSE: u16 = 121;
const CHECK: u16 = 122;
const LABEL: u16 = 123;

pub fn register() -> io::Result<()> {
    for (class, proc) in [
        (MANAGER, manager_proc as WNDPROCFunction),
        (FORM, form_proc as WNDPROCFunction),
    ] {
        let spec = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: unsafe { GetModuleHandleW(null()) },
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
    unsafe {
        let common = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TREEVIEW_CLASSES,
        };
        InitCommonControlsEx(&common);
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
    refresh(window);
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
    move_control(hwnd, TREE, s(12), s(48), left - s(18), content);
    move_control(
        hwnd,
        NOTES,
        left + s(6),
        s(48),
        rect.right - left - s(18),
        content,
    );
    let width = (rect.right - s(60)) / 7;
    for (index, id) in [SHOW, NEW_NOTE, NEW_FOLDER, RENAME, MOVE, DELETE, SETTINGS]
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

#[derive(Default)]
struct Manager {
    folder: PathBuf,
    folders: Vec<(HTREEITEM, PathBuf)>,
    paths: Vec<PathBuf>,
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
                    w!("Filter note titles across all folders") as LPARAM,
                );
            }
            child(
                hwnd,
                WC_TREEVIEWW,
                "",
                WS_TABSTOP | TVS_HASLINES | TVS_HASBUTTONS | TVS_LINESATROOT | TVS_SHOWSELALWAYS,
                WS_EX_CLIENTEDGE,
                TREE,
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
                (NEW_FOLDER, "New folder"),
                (RENAME, "Rename"),
                (MOVE, "Move"),
                (DELETE, "Delete"),
                (SETTINGS, "Settings"),
            ] {
                button(hwnd, name, id, 0);
            }
            apply_font(hwnd);
            manager_layout(hwnd);
            return 0;
        }
        WM_NOTIFY if wp == usize::from(TREE) => {
            let data = unsafe { &*(lp as *const NMTREEVIEWW) };
            if data.hdr.code == TVN_SELCHANGEDW {
                let changed = with_manager(hwnd, |state| {
                    if let Some((_, path)) = state
                        .folders
                        .iter()
                        .find(|(handle, _)| *handle == data.itemNew.hItem)
                    {
                        state.folder = path.clone();
                    }
                })
                .is_some();
                if changed {
                    let filter = item(hwnd, FILTER);
                    if !text(filter).is_empty() {
                        set_text(filter, "");
                    }
                    populate(hwnd);
                }
            }
            return 0;
        }
        WM_COMMAND => {
            let id = wp as u16;
            let notice = (wp >> 16) as u16 as u32;
            match (id, notice) {
                (FILTER, EN_CHANGE) => populate(hwnd),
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
            refresh(hwnd);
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

fn refresh(hwnd: HWND) {
    let Some(root) = with_app(|app| app.store.root.clone()) else {
        return;
    };
    let mut folders = Vec::new();
    let mut notes = Vec::new();
    if let Err(err) = storage::scan(&root, Path::new(""), &mut folders, &mut notes) {
        error(hwnd, err);
        return;
    }
    folders.sort_unstable();
    notes.sort_unstable();
    let selected = selection(hwnd).0;
    let tree = item(hwnd, TREE);
    with_manager(hwnd, |state| {
        unsafe {
            SendMessageW(tree, WM_SETREDRAW, 0, 0);
            SendMessageW(tree, TVM_DELETEITEM, 0, TVI_ROOT as LPARAM);
        }
        state.folders.clear();
        state.paths = notes;
        state.visible.clear();
        let mut handles = BTreeMap::new();
        let root_handle = tree_node(tree, TVI_ROOT, "All folders");
        handles.insert(PathBuf::new(), root_handle);
        state.folders.push((root_handle, PathBuf::new()));
        for path in folders {
            let Some(&parent) = path.parent().and_then(|parent| handles.get(parent)) else {
                continue;
            };
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let handle = tree_node(tree, parent, &name);
            handles.insert(path.clone(), handle);
            state.folders.push((handle, path));
        }
        let selection = handles.get(&state.folder).copied().unwrap_or_else(|| {
            state.folder.clear();
            root_handle
        });
        unsafe {
            SendMessageW(
                tree,
                TVM_EXPAND,
                TVE_EXPAND as WPARAM,
                root_handle as LPARAM,
            );
            SendMessageW(
                tree,
                TVM_SELECTITEM,
                TVGN_CARET as WPARAM,
                selection as LPARAM,
            );
            SendMessageW(tree, WM_SETREDRAW, 1, 0);
            InvalidateRect(tree, null(), 1);
        }
    });
    populate_with_selection(hwnd, selected);
}

fn tree_node(tree: HWND, parent: HTREEITEM, name: &str) -> HTREEITEM {
    let mut name = wide(name);
    let mut insert = TVINSERTSTRUCTW {
        hParent: parent,
        hInsertAfter: TVI_LAST,
        ..Default::default()
    };
    insert.Anonymous.item = TVITEMW {
        mask: TVIF_TEXT,
        pszText: name.as_mut_ptr(),
        ..Default::default()
    };
    unsafe {
        SendMessageW(
            tree,
            TVM_INSERTITEMW,
            0,
            (&insert as *const TVINSERTSTRUCTW) as LPARAM,
        ) as HTREEITEM
    }
}

fn populate(hwnd: HWND) {
    populate_with_selection(hwnd, selection(hwnd).0);
}

fn populate_with_selection(hwnd: HWND, selected: Option<PathBuf>) {
    let query = text(item(hwnd, FILTER)).trim().to_lowercase();
    let list = item(hwnd, NOTES);
    with_app(|app| {
        with_manager(hwnd, |state| {
            state.visible.clear();
            let mut next = None;
            unsafe {
                SendMessageW(list, WM_SETREDRAW, 0, 0);
                SendMessageW(list, LB_RESETCONTENT, 0, 0);
            }
            for (index, path) in state.paths.iter().enumerate() {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                if !query.is_empty() {
                    if !name.to_lowercase().contains(&query) {
                        continue;
                    }
                } else if !state.folder.as_os_str().is_empty()
                    && path.parent() != Some(state.folder.as_path())
                {
                    continue;
                }
                let mark = if app.is_open(path) { "●" } else { "○" };
                let label = if path
                    .parent()
                    .is_some_and(|parent| !parent.as_os_str().is_empty())
                    && (!query.is_empty() || state.folder.as_os_str().is_empty())
                {
                    format!("{mark}  {name}   ·   {}", path.parent().unwrap().display())
                } else {
                    format!("{mark}  {name}")
                };
                let label = wide(label);
                unsafe {
                    SendMessageW(list, LB_ADDSTRING, 0, label.as_ptr() as LPARAM);
                }
                if selected.as_ref() == Some(path) {
                    next = Some(state.visible.len());
                }
                state.visible.push(index);
            }
            unsafe {
                if let Some(index) = next {
                    SendMessageW(list, LB_SETCURSEL, index, 0);
                }
                SendMessageW(list, WM_SETREDRAW, 1, 0);
                InvalidateRect(list, null(), 1);
            }
        })
    });
    update_buttons(hwnd);
}

fn selection(hwnd: HWND) -> (Option<PathBuf>, PathBuf) {
    let selected = unsafe { SendMessageW(item(hwnd, NOTES), LB_GETCURSEL, 0, 0) };
    with_manager(hwnd, |state| {
        (
            state
                .visible
                .get(selected as usize)
                .map(|&index| state.paths[index].clone()),
            state.folder.clone(),
        )
    })
    .unwrap_or_default()
}

fn update_buttons(hwnd: HWND) {
    let (note, folder) = selection(hwnd);
    let show = item(hwnd, SHOW);
    let open = with_app(|app| note.as_ref().is_some_and(|path| app.is_open(path))).unwrap_or(false);
    set_text(show, if open { "Hide" } else { "Show" });
    unsafe {
        EnableWindow(show, i32::from(note.is_some()));
        EnableWindow(item(hwnd, MOVE), i32::from(note.is_some()));
        let removable = i32::from(note.is_some() || !folder.as_os_str().is_empty());
        EnableWindow(item(hwnd, RENAME), removable);
        EnableWindow(item(hwnd, DELETE), removable);
    }
}

fn execute(hwnd: HWND, command: u16) {
    if command == SETTINGS {
        settings(hwnd);
        return;
    }
    let (note, folder) = selection(hwnd);
    let Some(root) = with_app(|app| app.store.root.clone()) else {
        return;
    };
    let subject = note
        .as_ref()
        .or_else(|| (!folder.as_os_str().is_empty()).then_some(&folder));
    let apply = |operation: &mut dyn FnMut(&mut App) -> io::Result<()>| {
        with_app(operation).unwrap_or(Ok(()))
    };
    let result = match command {
        SHOW => {
            let Some(path) = note.as_ref() else {
                return;
            };
            apply(&mut |app| {
                if app.is_open(path) {
                    app.hide_note(path, false)
                } else {
                    app.show_note(path, true)
                }
            })
        }
        NEW_NOTE | NEW_FOLDER => {
            let title = if command == NEW_NOTE {
                "New note"
            } else {
                "New folder"
            };
            let Some((value, _)) = form(hwnd, title, "Name", "", None) else {
                return;
            };
            if command == NEW_NOTE {
                apply(&mut |app| app.new_note(&folder, Some(&value)).map(|_| ()))
            } else {
                storage::name(&value).and_then(|name| fs::create_dir(root.join(&folder).join(name)))
            }
        }
        RENAME => {
            let Some(path) = subject else {
                return;
            };
            let is_note = note.is_some();
            let name = if is_note {
                path.file_stem()
            } else {
                path.file_name()
            }
            .unwrap_or_default()
            .to_string_lossy();
            let Some((value, _)) = form(hwnd, "Rename", "Name", &name, None) else {
                return;
            };
            let value = if is_note {
                value.strip_suffix(".md").unwrap_or(&value)
            } else {
                &value
            };
            storage::name(value).and_then(|name| {
                let name = if is_note { format!("{name}.md") } else { name };
                let new = path.with_file_name(name);
                if new == *path {
                    return Ok(());
                }
                apply(&mut |app| app.rename(path, &new))?;
                if !is_note {
                    with_manager(hwnd, |state| state.folder = new);
                }
                Ok(())
            })
        }
        MOVE => {
            let Some(path) = note.as_ref() else {
                return;
            };
            let Some(destination) = browse(
                hwnd,
                &root.join(&folder),
                "Choose a folder inside the notes root",
            ) else {
                return;
            };
            (|| {
                let canonical_root = root.canonicalize()?;
                let canonical_destination = destination.canonicalize()?;
                let relative = canonical_destination
                    .strip_prefix(&canonical_root)
                    .map_err(|_| io::Error::other("Choose a folder inside the notes root."))?;
                if relative
                    .components()
                    .any(|part| part.as_os_str().eq_ignore_ascii_case(".assets"))
                {
                    return Err(io::Error::other("Choose a notes folder."));
                }
                let new = relative.join(path.file_name().unwrap());
                if new == *path {
                    return Ok(());
                }
                apply(&mut |app| app.rename(path, &new))
            })()
        }
        DELETE => {
            let Some(path) = subject else {
                return;
            };
            let question = wide(format!(
                "Delete ‘{}’ from disk?",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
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
            apply(&mut |app| app.delete(path))
        }
        _ => return,
    };
    if let Err(err) = result {
        error(hwnd, err);
    } else {
        refresh(hwnd);
    }
}

struct Form {
    initial: String,
    label: String,
    resistant: Option<bool>,
    result: Option<(String, bool)>,
    done: bool,
}

fn form(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    resistant: Option<bool>,
) -> Option<(String, bool)> {
    let mut state = Box::new(RefCell::new(Form {
        initial: initial.to_owned(),
        label: label.to_owned(),
        resistant,
        result: None,
        done: false,
    }));
    let hwnd = create_window(
        FORM,
        title,
        owner,
        if resistant.is_some() { 520 } else { 360 },
        if resistant.is_some() { 185 } else { 150 },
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
    let Some((root, resistant)) = with_app(|app| (app.store.root.clone(), app.store.resistant))
    else {
        return;
    };
    let Some((value, resistant)) = form(
        owner,
        "tackmd settings",
        "Notes folder",
        &root.to_string_lossy(),
        Some(resistant),
    ) else {
        return;
    };
    if let Some(Err(err)) = with_app(|app| app.configure(PathBuf::from(value.trim()), resistant)) {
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
                if let Some(value) = state.resistant {
                    button(
                        hwnd,
                        "Keep normal windows visible on Show Desktop",
                        CHECK,
                        BS_AUTOCHECKBOX as u32,
                    );
                    button(hwnd, "Browse…", BROWSE, 0);
                    unsafe {
                        SendMessageW(item(hwnd, CHECK), BM_SETCHECK, usize::from(value), 0);
                    }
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
                        let check =
                            unsafe { SendMessageW(item(hwnd, CHECK), BM_GETCHECK, 0, 0) } == 1;
                        let mut state = state.borrow_mut();
                        state.result = Some((value, check));
                        state.done = true;
                    }
                    value if value == IDCANCEL as u16 => state.borrow_mut().done = true,
                    BROWSE => {
                        if let Some(path) = browse(
                            hwnd,
                            Path::new(&text(item(hwnd, VALUE))),
                            "Choose the notes root folder",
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
