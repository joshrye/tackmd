use crate::win::{last_error, wide};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    #[default]
    Normal,
    Top,
}

pub const DEFAULT_CUSTOM_COLOR: u32 = crate::win::rgb(62, 66, 72);
pub const MIN_OPACITY: u8 = 20;

#[derive(Clone, Copy)]
pub struct State {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub mode: Mode,
    pub visible: bool,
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
            color: DEFAULT_CUSTOM_COLOR,
            opacity: 100,
        }
    }
}

pub struct Store {
    pub root: PathBuf,
    dir: PathBuf,
    pub states: BTreeMap<PathBuf, State>,
    pub resistant: bool,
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

impl Store {
    pub fn open() -> io::Result<Self> {
        let dir = known_folder(&FOLDERID_LocalAppData)?.join("tackmd");
        fs::create_dir_all(&dir)?;
        let config = read_optional(&dir.join("config.ini"))?;
        let root = match config.lines().find_map(|line| line.strip_prefix("root=")) {
            Some(root) if !root.is_empty() => PathBuf::from(root),
            _ => known_folder(&FOLDERID_Documents)?.join("tackmd"),
        };
        fs::create_dir_all(&root)?;
        let resistant = config.lines().any(|line| line == "normal_resistant=1");
        let legacy = load_legacy_states(&dir.join("state.ini"), &root)?;
        let mut this = Self {
            root,
            dir,
            states: legacy,
            resistant,
        };
        for path in note_files(&this.root)? {
            if let Ok(text) = fs::read_to_string(this.root.join(&path)) {
                if let Some(state) = state_from_text(&text) {
                    this.states.insert(path, state);
                }
            }
        }
        if this.dir.join("state.ini").is_file() {
            this.save_states()?;
            let _ = fs::remove_file(this.dir.join("state.ini"));
        }
        Ok(this)
    }

    pub fn save_states(&self) -> io::Result<()> {
        for (path, state) in &self.states {
            let file = self.root.join(path);
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            atomic_write(&file, update_frontmatter(&text, *state).as_bytes())?;
        }
        Ok(())
    }

    pub fn configure(&mut self, root: PathBuf, resistant: bool) -> io::Result<()> {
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
        atomic_write(
            &self.dir.join("config.ini"),
            format!(
                "root={}\nnormal_resistant={}\n",
                root.display(),
                u8::from(resistant)
            )
            .as_bytes(),
        )?;
        self.resistant = resistant;
        if let Some(states) = states {
            self.root = root;
            self.states = states;
        }
        Ok(())
    }
}

fn load_legacy_states(file: &Path, active: &Path) -> io::Result<BTreeMap<PathBuf, State>> {
    let mut states = BTreeMap::new();
    let data = read_optional(file)?;
    let mut active_root = false;
    for line in data.lines() {
        if let Some(root) = line.strip_prefix("[root]") {
            active_root = Path::new(root) == active;
            continue;
        }
        if !active_root {
            continue;
        }
        let mut fields = line.split('\t');
        let Some(path) = fields
            .next()
            .map(PathBuf::from)
            .filter(|p| note_filename(p))
        else {
            continue;
        };
        let values = fields.collect::<Vec<_>>();
        if values.len() < 7 {
            continue;
        }
        let Ok(x) = values[0].parse::<i32>() else {
            continue;
        };
        let Ok(y) = values[1].parse::<i32>() else {
            continue;
        };
        let Ok(w) = values[2].parse::<i32>() else {
            continue;
        };
        let Ok(h) = values[3].parse::<i32>() else {
            continue;
        };
        let Ok(mode) = values[4].parse::<i32>() else {
            continue;
        };
        let Ok(visible) = values[5].parse::<i32>() else {
            continue;
        };
        let Ok(theme) = values[6].parse::<i32>() else {
            continue;
        };
        let opacity = values.get(7).and_then(|v| v.parse().ok()).unwrap_or(100);
        let legacy_color = values
            .get(8)
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|v| *v >= 0)
            .map(|v| v as u32)
            .unwrap_or(DEFAULT_CUSTOM_COLOR);
        states.insert(
            path,
            State {
                x,
                y,
                w: w.clamp(120, 8192),
                h: h.clamp(90, 8192),
                mode: match mode {
                    0 => Mode::Desktop,
                    2 => Mode::Top,
                    _ => Mode::Normal,
                },
                visible: visible != 0,
                color: if theme == 7 {
                    legacy_color
                } else {
                    legacy_theme_color(theme)
                },
                opacity: opacity.clamp(MIN_OPACITY, 100),
            },
        );
    }
    Ok(states)
}

fn legacy_theme_color(theme: i32) -> u32 {
    match theme {
        1 => crate::win::rgb(247, 247, 246),
        2 => crate::win::rgb(37, 39, 44),
        3 => crate::win::rgb(253, 230, 237),
        4 => crate::win::rgb(229, 245, 224),
        5 => crate::win::rgb(229, 239, 253),
        6 => crate::win::rgb(238, 229, 252),
        _ => crate::win::rgb(255, 246, 194),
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
            "opacity" => state.opacity = value.parse::<u8>().ok()?.clamp(MIN_OPACITY, 100),
            "color" => state.color = parse_color(value)?,
            _ => continue,
        }
        found = true;
    }
    found.then_some(state)
}

pub fn update_frontmatter(text: &str, state: State) -> String {
    let tags = crate::tags::from_text(text);
    let color =
        ((state.color & 0xff) << 16) | (state.color & 0xff00) | ((state.color >> 16) & 0xff);
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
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
        let body = if text
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("Tags:"))
        {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else {
            text
        };
        format!("{prefix}{block}{body}")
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
    static SEQUENCE: AtomicU32 = AtomicU32::new(0);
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
    use std::os::windows::fs::MetadataExt;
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
            resistant: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_state_roundtrip_and_legacy_color_conversion() {
        let text = "---\nx: 10\ny: 20\nwidth: 300\nheight: 240\nmode: desktop\nvisible: true\nopacity: 65\ncolor: #123456\ntags: #work\n---\nBody\n";
        let state = state_from_text(text).unwrap();
        assert_eq!(state.x, 10);
        assert!(state.mode == Mode::Desktop);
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
        assert!(updated.contains("color: #AABBCC\n"));
        assert!(updated.contains("tags: #work\n"));
        assert!(updated.ends_with("---\nBody\n"));
    }
}
