use crate::win::{last_error, wide};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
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
    pub theme: u8,
    pub opacity: u8,
    pub custom_color: u32,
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
            theme: 0,
            opacity: 100,
            custom_color: DEFAULT_CUSTOM_COLOR,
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
        let mut this = Self {
            root,
            dir,
            states: BTreeMap::new(),
            resistant,
        };
        this.states = load_states(&this.dir.join("state.ini"), &this.root)?;
        Ok(this)
    }

    pub fn save_states(&self) -> io::Result<()> {
        use std::fmt::Write as _;
        let file = self.dir.join("state.ini");
        let previous = read_optional(&file)?;
        let mut data = String::new();
        let mut keep = false;
        for line in previous.lines() {
            if let Some(root) = line.strip_prefix("[root]") {
                keep = Path::new(root) != self.root;
            }
            if keep {
                let _ = writeln!(data, "{line}");
            }
        }
        let _ = writeln!(data, "[root]{}", self.root.display());
        for (path, state) in &self.states {
            let _ = writeln!(
                data,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                path.display(),
                state.x,
                state.y,
                state.w,
                state.h,
                state.mode as u8,
                u8::from(state.visible),
                state.theme,
                state.opacity,
                state.custom_color & 0x00ff_ffff
            );
        }
        atomic_write(&file, data.as_bytes())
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
            .then(|| load_states(&self.dir.join("state.ini"), &root))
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

fn load_states(file: &Path, active: &Path) -> io::Result<BTreeMap<PathBuf, State>> {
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
        let mut numbers = fields.map(|field| field.parse::<i32>());
        if let [
            Some(Ok(x)),
            Some(Ok(y)),
            Some(Ok(w)),
            Some(Ok(h)),
            Some(Ok(mode)),
            Some(Ok(visible)),
            Some(Ok(theme)),
        ] = std::array::from_fn(|_| numbers.next())
        {
            let opacity = match numbers.next() {
                Some(Ok(value)) => value.clamp(i32::from(MIN_OPACITY), 100) as u8,
                _ => 100,
            };
            let custom_color = match numbers.next() {
                Some(Ok(value)) if value >= 0 => (value as u32) & 0x00ff_ffff,
                _ => DEFAULT_CUSTOM_COLOR,
            };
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
                    theme: theme.clamp(0, 7) as u8,
                    opacity,
                    custom_color,
                },
            );
        }
    }
    Ok(states)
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
    let mut reader = BufReader::new(fs::File::open(path)?);
    let start = reader.fill_buf()?;
    let start = start.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(start);
    if !start
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"tags:"))
    {
        return Ok(Vec::new());
    }
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(crate::tags::from_text(&line))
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
    fn state_roundtrip_and_backwards_compat() {
        let dir = std::env::temp_dir().join(format!("tackmd-storage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = dir.join("notes");
        fs::create_dir_all(&root).unwrap();

        let state_file = dir.join("state.ini");
        fs::write(
            &state_file,
            format!(
                "[root]{}\nLegacy.md\t10\t20\t300\t240\t1\t1\t5\nCustom.md\t30\t40\t320\t250\t2\t1\t7\t65\t112233\n",
                root.display()
            ),
        )
        .unwrap();

        let loaded = load_states(&state_file, &root).unwrap();
        let legacy = loaded.get(Path::new("Legacy.md")).unwrap();
        assert_eq!(legacy.theme, 5);
        assert_eq!(legacy.opacity, 100);
        assert_eq!(legacy.custom_color, DEFAULT_CUSTOM_COLOR);

        let custom = loaded.get(Path::new("Custom.md")).unwrap();
        assert_eq!(custom.theme, 7);
        assert_eq!(custom.opacity, 65);
        assert_eq!(custom.custom_color, 112233);

        let store = Store {
            root: root.clone(),
            dir: dir.clone(),
            states: loaded,
            resistant: false,
        };
        store.save_states().unwrap();
        let reloaded = load_states(&state_file, &root).unwrap();
        let custom2 = reloaded.get(Path::new("Custom.md")).unwrap();
        assert_eq!(custom2.theme, 7);
        assert_eq!(custom2.opacity, 65);
        assert_eq!(custom2.custom_color, 112233);

        let _ = fs::remove_dir_all(&dir);
    }
}
