use crate::win::{last_error, wide};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::MetadataExt,
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
    pin::Pin,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Com::CoTaskMemFree, IO::*, Threading::*},
    UI::Shell::*,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    #[default]
    Normal,
    Top,
}

pub const DEFAULT_CUSTOM_COLOR: u32 = crate::win::rgb(255, 246, 194);
pub const MIN_OPACITY: u8 = 20;
pub const DEFAULT_PREVIEW_LINES: u8 = 2;
pub const MAX_PREVIEW_LINES: u8 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub mode: Mode,
    pub visible: bool,
    pub pinned: bool,
    pub color: u32,
    pub opacity: u8,
}

impl Default for State {
    fn default() -> Self {
        Self {
            x: i32::MIN,
            y: i32::MIN,
            w: 300,
            h: 240,
            mode: Mode::Normal,
            visible: false,
            pinned: false,
            color: DEFAULT_CUSTOM_COLOR,
            opacity: 100,
        }
    }
}

pub struct Store {
    pub root: PathBuf,
    dir: PathBuf,
    pub states: BTreeMap<PathBuf, State>,
    pub saved_tags: Vec<String>,
    pub resistant: bool,
    pub normal_taskbar: bool,
    pub preview_lines: u8,
}

#[derive(Debug, PartialEq, Eq)]
struct Config {
    root: Option<PathBuf>,
    resistant: bool,
    normal_taskbar: bool,
    preview_lines: u8,
    saved_tags: Vec<String>,
}

fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    unsafe {
        let mut raw = null_mut();
        let hr = SHGetKnownFolderPath(id, 0, null_mut(), &mut raw);
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr));
        }
        let len = (0..).find(|&i| *raw.add(i) == 0).unwrap();
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)));
        CoTaskMemFree(raw.cast());
        Ok(path)
    }
}

fn parse_config(config: &str) -> Config {
    let root = config
        .lines()
        .find_map(|line| line.strip_prefix("root="))
        .filter(|root| !root.is_empty())
        .map(PathBuf::from);
    let normal_taskbar = !config.lines().any(|line| line == "normal_taskbar=0");
    let resistant = !normal_taskbar || config.lines().any(|line| line == "normal_resistant=1");
    let preview_lines = config
        .lines()
        .find_map(|line| line.strip_prefix("preview_lines="))
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(DEFAULT_PREVIEW_LINES, |lines| {
            lines.min(u32::from(MAX_PREVIEW_LINES)) as u8
        });
    let saved_tags = config
        .lines()
        .find_map(|line| line.strip_prefix("tags="))
        .and_then(|value| crate::tags::parse(value).ok())
        .unwrap_or_default();
    Config {
        root,
        resistant,
        normal_taskbar,
        preview_lines,
        saved_tags,
    }
}

fn write_config(
    dir: &Path,
    root: &Path,
    resistant: bool,
    normal_taskbar: bool,
    preview_lines: u8,
    saved_tags: &[String],
) -> io::Result<()> {
    let mut content = format!(
        "root={}\nnormal_resistant={}\nnormal_taskbar={}\npreview_lines={}\n",
        root.display(),
        u8::from(resistant),
        u8::from(normal_taskbar),
        preview_lines,
    );
    if !saved_tags.is_empty() {
        content.push_str("tags=");
        content.push_str(&saved_tags.join(","));
        content.push('\n');
    }
    atomic_write(&dir.join("config.ini"), content.as_bytes())
}

impl Store {
    pub fn open() -> io::Result<Self> {
        let dir = known_folder(&FOLDERID_LocalAppData)?.join("tackmd");
        fs::create_dir_all(&dir)?;
        let config = read_optional(&dir.join("config.ini"))?;
        let parsed = parse_config(&config);
        let root = match parsed.root {
            Some(root) => root,
            None => known_folder(&FOLDERID_Documents)?.join("tackmd"),
        };
        fs::create_dir_all(&root)?;
        let mut this = Self {
            root,
            dir,
            states: BTreeMap::new(),
            saved_tags: parsed.saved_tags,
            resistant: parsed.resistant,
            normal_taskbar: parsed.normal_taskbar,
            preview_lines: parsed.preview_lines,
        };
        for path in note_files(&this.root)? {
            if let Ok(text) = fs::read_to_string(this.root.join(&path)) {
                if let Some(state) = state_from_text(&text) {
                    this.states.insert(path, state);
                }
            }
        }
        Ok(this)
    }

    pub fn save_state(&self, path: &Path, state: State) -> io::Result<()> {
        let file = self.root.join(path);
        let text = fs::read_to_string(&file)?;
        write_frontmatter_state(&file, &text, state)?;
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
        let preview_lines = preview_lines.min(MAX_PREVIEW_LINES);
        if !root.is_absolute() || root.to_string_lossy().contains(['\r', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose an absolute folder path.",
            ));
        }
        fs::create_dir_all(&root)?;
        let states = (self.root != root)
            .then(|| load_note_states(&root))
            .transpose()?;
        write_config(
            &self.dir,
            &root,
            resistant,
            normal_taskbar,
            preview_lines,
            &self.saved_tags,
        )?;
        self.resistant = resistant;
        self.normal_taskbar = normal_taskbar;
        self.preview_lines = preview_lines;
        if let Some(states) = states {
            self.root = root;
            self.states = states;
        }
        Ok(())
    }

    pub fn save_tags(&mut self, saved_tags: Vec<String>) -> io::Result<()> {
        write_config(
            &self.dir,
            &self.root,
            self.resistant,
            self.normal_taskbar,
            self.preview_lines,
            &saved_tags,
        )?;
        self.saved_tags = saved_tags;
        Ok(())
    }
}

fn load_note_states(root: &Path) -> io::Result<BTreeMap<PathBuf, State>> {
    let mut states = BTreeMap::new();
    for path in note_files(root)? {
        if let Ok(text) = fs::read_to_string(root.join(&path)) {
            if let Some(state) = state_from_text(&text) {
                states.insert(path, state);
            }
        }
    }
    Ok(states)
}

pub fn state_from_text(text: &str) -> Option<State> {
    let mut state = State::default();
    let block = frontmatter(text)?;
    let mut found = false;
    for line in block.lines().skip(1) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            "x" => state.x = value.parse().ok()?,
            "y" => state.y = value.parse().ok()?,
            "width" => state.w = value.parse().ok()?,
            "height" => state.h = value.parse().ok()?,
            "mode" => {
                state.mode = match value {
                    "desktop" => Mode::Desktop,
                    "top" => Mode::Top,
                    _ => Mode::Normal,
                }
            }
            "visible" => state.visible = matches!(value, "true" | "1"),
            "pinned" => state.pinned = matches!(value, "true" | "1"),
            "opacity" => state.opacity = value.parse::<u8>().ok()?.clamp(MIN_OPACITY, 100),
            "color" => state.color = parse_color(value)?,
            _ => continue,
        }
        found = true;
    }
    found.then_some(state)
}

pub fn write_frontmatter_state(file: &Path, text: &str, state: State) -> io::Result<bool> {
    let updated = update_frontmatter(text, state);
    let changed = updated != text;
    if changed {
        atomic_write_preserving_mtime(file, updated.as_bytes())?;
    }
    Ok(changed)
}

pub fn update_frontmatter(text: &str, state: State) -> String {
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    update_frontmatter_with_ending(text, state, ending)
}

pub fn update_frontmatter_with_ending(text: &str, state: State, ending: &str) -> String {
    let tags = crate::tags::from_text(text);
    let color =
        ((state.color & 0xff) << 16) | (state.color & 0xff00) | ((state.color >> 16) & 0xff);
    let mut block = format!(
        "---{ending}x: {}{ending}y: {}{ending}width: {}{ending}height: {}{ending}mode: {}{ending}visible: {}{ending}opacity: {}{ending}color: #{:06X}",
        state.x,
        state.y,
        state.w,
        state.h,
        match state.mode {
            Mode::Desktop => "desktop",
            Mode::Top => "top",
            Mode::Normal => "normal",
        },
        state.visible,
        state.opacity,
        color,
    );
    if state.pinned {
        block.push_str(ending);
        block.push_str("pinned: true");
    }
    if !tags.is_empty() {
        block.push_str(ending);
        block.push_str("tags: ");
        block.push_str(&crate::tags::label(&tags));
    }
    block.push_str(ending);
    block.push_str("---");
    block.push_str(ending);
    let prefix = if text.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    if let Some((_, end)) = frontmatter_bounds(text) {
        format!("{prefix}{block}{}", &text[end..])
    } else {
        let start = crate::tags::body_start(text).max(prefix.len());
        format!("{prefix}{block}{}", &text[start..])
    }
}

fn parse_color(value: &str) -> Option<u32> {
    let value = value.strip_prefix('#')?;
    (value.len() == 6)
        .then(|| u32::from_str_radix(value, 16).ok())
        .flatten()
        .map(|rgb| crate::win::rgb(rgb >> 16, (rgb >> 8) & 0xff, rgb & 0xff))
}

fn frontmatter(text: &str) -> Option<&str> {
    let (start, end) = frontmatter_bounds(text)?;
    Some(&text[start..end])
}

fn frontmatter_bounds(text: &str) -> Option<(usize, usize)> {
    let start = text.strip_prefix('\u{feff}').map_or(0, |_| 3);
    let first_end = text[start..].find('\n').map(|i| start + i + 1)?;
    if text[start..first_end].trim() != "---" {
        return None;
    }
    let mut offset = first_end;
    while offset < text.len() {
        let line_end = text[offset..]
            .find('\n')
            .map_or(text.len(), |i| offset + i + 1);
        if text[offset..line_end].trim() == "---" {
            return Some((start, line_end));
        }
        offset = line_end;
    }
    None
}

fn read_optional(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

pub fn note_filename(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Normal(name)) if name == path.as_os_str())
        && is_note(path)
}

pub fn read_tags(path: &Path) -> io::Result<Vec<String>> {
    let text = fs::read_to_string(path)?;
    Ok(crate::tags::from_text(&text))
}

pub fn name(input: &str) -> io::Result<String> {
    let clean: String = input
        .trim()
        .chars()
        .map(|character| {
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Enter a name."));
    }
    let stem = clean
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    Ok(if reserved {
        format!("_{clean}")
    } else {
        clean.to_owned()
    })
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with_mtime(path, bytes, false)
}

pub fn atomic_write_preserving_mtime(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with_mtime(path, bytes, true)
}

fn atomic_write_with_mtime(path: &Path, bytes: &[u8], preserve_mtime: bool) -> io::Result<()> {
    static SEQUENCE: AtomicU32 = AtomicU32::new(0);
    let preserved_mtime = preserve_mtime
        .then(|| fs::metadata(path).ok().map(|meta| meta.last_write_time()))
        .flatten()
        .filter(|&mtime| mtime != 0);
    let temp = path.with_file_name(format!(
        ".tackmd-{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        if let Some(mtime) = preserved_mtime {
            let ft = FILETIME {
                dwLowDateTime: mtime as u32,
                dwHighDateTime: (mtime >> 32) as u32,
            };
            unsafe {
                SetFileTime(file.as_raw_handle(), null(), null(), &ft);
            }
        }
        drop(file);
        let from = wide(&temp);
        let to = wide(path);
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(last_error());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn is_note(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

pub fn note_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut notes = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = PathBuf::from(entry.file_name());
        if note_filename(&name)
            && entry.file_type()?.is_file()
            && entry.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        {
            notes.push(name);
        }
    }
    notes.sort_unstable();
    Ok(notes)
}

#[repr(align(4))]
struct ChangeBuffer([u8; 8192]);

struct Request {
    file: fs::File,
    operation: OVERLAPPED,
    buffer: ChangeBuffer,
}

pub struct Watcher {
    request: Pin<Box<Request>>,
    pending: bool,
}

impl Watcher {
    pub fn new(root: &Path) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(root)?;
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(last_error());
        }
        let mut this = Self {
            request: Box::pin(Request {
                file,
                operation: OVERLAPPED {
                    hEvent: event,
                    ..Default::default()
                },
                buffer: ChangeBuffer([0; 8192]),
            }),
            pending: false,
        };
        this.arm()?;
        Ok(this)
    }

    pub fn event(&self) -> HANDLE {
        self.request.operation.hEvent
    }

    fn arm(&mut self) -> io::Result<()> {
        let request = self.request.as_mut().get_mut();
        let event = request.operation.hEvent;
        request.operation = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        unsafe {
            ResetEvent(event);
            if ReadDirectoryChangesW(
                request.file.as_raw_handle(),
                request.buffer.0.as_mut_ptr().cast(),
                request.buffer.0.len() as u32,
                1,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                null_mut(),
                &mut request.operation,
                None,
            ) == 0
            {
                return Err(last_error());
            }
        }
        self.pending = true;
        Ok(())
    }

    pub fn changes(&mut self) -> io::Result<Option<Vec<PathBuf>>> {
        let request = self.request.as_mut().get_mut();
        let mut length = 0;
        let ok = unsafe {
            GetOverlappedResult(
                request.file.as_raw_handle(),
                &request.operation,
                &mut length,
                0,
            )
        };
        self.pending = false;
        if ok == 0 {
            let error = last_error();
            if error.raw_os_error() != Some(ERROR_NOTIFY_ENUM_DIR as i32) {
                return Err(error);
            }
        }
        let mut paths = Vec::new();
        let data = &request.buffer.0[..(length as usize).min(request.buffer.0.len())];
        let mut offset = 0;
        while let Some(header) = data.get(offset..offset + 12) {
            let next = u32::from_ne_bytes(header[..4].try_into().unwrap()) as usize;
            let size = u32::from_ne_bytes(header[8..12].try_into().unwrap()) as usize;
            let Some(name) = data.get(offset + 12..offset + 12 + size) else {
                break;
            };
            let units = name
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_ne_bytes)
                .collect::<Vec<_>>();
            paths.push(PathBuf::from(OsString::from_wide(&units)));
            if next < 12 {
                break;
            }
            offset += next;
        }
        self.arm()?;
        Ok((length != 0).then_some(paths))
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let request = self.request.as_mut().get_mut();
        unsafe {
            if self.pending {
                CancelIoEx(request.file.as_raw_handle(), &request.operation);
                GetOverlappedResult(request.file.as_raw_handle(), &request.operation, &mut 0, 1);
            }
            CloseHandle(request.operation.hEvent);
        }
    }
}

impl Store {
    pub fn temporary(root: PathBuf) -> Self {
        Self {
            dir: root.clone(),
            root,
            states: BTreeMap::new(),
            saved_tags: Vec::new(),
            resistant: false,
            normal_taskbar: true,
            preview_lines: DEFAULT_PREVIEW_LINES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_state_roundtrip() {
        let text = "---\nx: 10\ny: 20\nwidth: 300\nheight: 240\nmode: desktop\nvisible: true\npinned: true\nopacity: 65\ncolor: #123456\ntags: #work\n---\nBody\n";
        let state = state_from_text(text).unwrap();
        assert_eq!(state.x, 10);
        assert!(state.mode == Mode::Desktop);
        assert!(state.pinned);
        assert_eq!(state.color, crate::win::rgb(0x12, 0x34, 0x56));
        assert_eq!(state.opacity, 65);
        let updated = update_frontmatter(
            text,
            State {
                color: crate::win::rgb(0xaa, 0xbb, 0xcc),
                ..state
            },
        );
        assert!(updated.starts_with("---\nx: 10\ny: 20\n"));
        assert!(updated.contains("pinned: true\n"));
        assert!(updated.contains("color: #AABBCC\n"));
        assert!(updated.contains("tags: #work\n"));
        assert!(updated.ends_with("---\nBody\n"));

        let unpinned = update_frontmatter(
            &updated,
            State {
                pinned: false,
                ..state
            },
        );
        assert!(!unpinned.contains("pinned:"));
        assert!(!state_from_text(&unpinned).unwrap().pinned);
    }

    #[test]
    fn config_roundtrip_defaults_normal_taskbar_on() {
        let parsed = parse_config("root=C:\\Notes\nnormal_resistant=1\ntags=work,scratchpad\n");
        assert_eq!(parsed.root, Some(PathBuf::from("C:\\Notes")));
        assert!(parsed.resistant);
        assert!(parsed.normal_taskbar);
        assert_eq!(parsed.preview_lines, DEFAULT_PREVIEW_LINES);
        assert_eq!(parsed.saved_tags, vec!["work", "scratchpad"]);

        let dir = std::env::temp_dir().join(format!("tackmd-cfg-{}", std::process::id()));
        let notes = dir.join("notes");
        fs::create_dir_all(&notes).unwrap();
        let mut store = Store {
            root: notes.clone(),
            dir: dir.clone(),
            states: BTreeMap::new(),
            saved_tags: vec!["scratchpad".to_owned()],
            resistant: false,
            normal_taskbar: true,
            preview_lines: DEFAULT_PREVIEW_LINES,
        };
        store.configure(notes.clone(), false, false, 5).unwrap();
        let saved = fs::read_to_string(dir.join("config.ini")).unwrap();
        assert_eq!(
            parse_config(&saved),
            Config {
                root: Some(notes),
                resistant: true,
                normal_taskbar: false,
                preview_lines: 5,
                saved_tags: vec!["scratchpad".to_owned()],
            },
            "unexpected config.ini contents: {saved}"
        );
        assert_eq!(
            parse_config("root=C:\\Notes\nnormal_taskbar=0\n"),
            Config {
                root: Some(PathBuf::from("C:\\Notes")),
                resistant: true,
                normal_taskbar: false,
                preview_lines: DEFAULT_PREVIEW_LINES,
                saved_tags: Vec::new(),
            }
        );
        assert_eq!(
            parse_config("preview_lines=0\n").preview_lines,
            0
        );
        assert_eq!(
            parse_config("preview_lines=999\n").preview_lines,
            MAX_PREVIEW_LINES
        );
        assert_eq!(
            parse_config("preview_lines=abc\n").preview_lines,
            DEFAULT_PREVIEW_LINES
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_state_preserves_mtime_and_skips_unchanged_writes() {
        let dir = std::env::temp_dir().join(format!("tackmd-mtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let alpha = dir.join("alpha.md");
        let zeta = dir.join("zeta.md");
        let initial_state = State {
            x: 10,
            y: 20,
            w: 300,
            h: 240,
            mode: Mode::Normal,
            visible: false,
            pinned: false,
            color: DEFAULT_CUSTOM_COLOR,
            opacity: 100,
        };
        fs::write(&alpha, update_frontmatter("Alpha body", initial_state)).unwrap();
        fs::write(&zeta, update_frontmatter("Zeta body", initial_state)).unwrap();

        let set_mtime = |path: &Path, ticks: u64| {
            let file = OpenOptions::new().write(true).open(path).unwrap();
            let ft = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            unsafe {
                assert_ne!(SetFileTime(file.as_raw_handle(), null(), null(), &ft), 0);
            }
        };
        let alpha_ticks = 133_800_000_000_000_000u64;
        let zeta_ticks = 133_700_000_000_000_000u64;
        set_mtime(&alpha, alpha_ticks);
        set_mtime(&zeta, zeta_ticks);

        let store = Store::temporary(dir.clone());
        let mut updated_state = initial_state;
        updated_state.visible = true;
        updated_state.color = crate::win::rgb(0xfd, 0xe6, 0xed);

        store
            .save_state(Path::new("alpha.md"), updated_state)
            .unwrap();
        store
            .save_state(Path::new("zeta.md"), initial_state)
            .unwrap();

        assert_eq!(fs::metadata(&alpha).unwrap().last_write_time(), alpha_ticks);
        assert_eq!(fs::metadata(&zeta).unwrap().last_write_time(), zeta_ticks);
        assert_eq!(
            state_from_text(&fs::read_to_string(&alpha).unwrap()).unwrap(),
            updated_state
        );

        atomic_write(&zeta, b"Edited zeta body").unwrap();
        assert!(fs::metadata(&zeta).unwrap().last_write_time() > alpha_ticks);

        let _ = fs::remove_dir_all(&dir);
    }
}
