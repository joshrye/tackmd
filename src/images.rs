use crate::win::{last_error, wide};
use std::{
    ffi::{OsString, c_void},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::*, DataExchange::*, Memory::*},
        UI::Shell::*,
    },
    core::{GUID, HRESULT},
};

type Raw = *mut c_void;
// Leave headroom for the WIC codec and the editor's paint allocations.
const LIMIT: usize = 384 * 1024;
const FACTORY: GUID = GUID::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
const FACTORY_IID: GUID = GUID::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
const SOURCE_TRANSFORM: GUID = GUID::from_u128(0x3b16811b_6a43_4ec9_b713_3d5a0c13b940);
const BGRA: GUID = GUID::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc90f);
const BGR: GUID = GUID::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc90c);

fn stride(width: i32) -> usize {
    (width as usize * 3 + 3) & !3
}
const PNG: GUID = GUID::from_u128(0x1b7cfaf4_713f_473c_bbcd_6137425faeaf);

// windows-sys exposes COM activation but omits the WIC interfaces. The slots
// here are the IUnknown-based vtable positions from the Windows SDK wincodec.h.
macro_rules! wic {
    ($object:expr, $slot:literal, $signature:ty $(, $arg:expr)* $(,)?) => {{
        let object: Raw = $object;
        let vtable = *object.cast::<*const Raw>();
        let function: $signature = std::mem::transmute(*vtable.add($slot));
        function(object $(, $arg)*)
    }};
}

fn same_format(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn result(hr: HRESULT) -> io::Result<()> {
    if hr < 0 {
        Err(io::Error::other(format!(
            "Windows Imaging Component returned 0x{:08X}.",
            hr as u32
        )))
    } else {
        Ok(())
    }
}

struct Com(Raw);
impl Com {
    fn make(make: impl FnOnce(*mut Raw) -> HRESULT) -> io::Result<Self> {
        let mut value = null_mut();
        result(make(&mut value))?;
        if value.is_null() {
            return Err(io::Error::other(
                "Windows Imaging Component returned an empty interface.",
            ));
        }
        Ok(Self(value))
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            wic!(self.0, 2, unsafe extern "system" fn(Raw) -> u32);
        }
    }
}

struct Codec {
    factory: Com,
}
impl Codec {
    fn open() -> io::Result<Self> {
        let factory = Com::make(|out| unsafe {
            CoCreateInstance(
                &FACTORY,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &FACTORY_IID,
                out,
            )
        })?;
        Ok(Self { factory })
    }

    fn frame(&self, path: &Path) -> io::Result<Com> {
        let file = wide(path);
        let decoder = Com::make(|out| unsafe {
            wic!(
                self.factory.0,
                3,
                unsafe extern "system" fn(
                    Raw,
                    *const u16,
                    *const GUID,
                    u32,
                    u32,
                    *mut Raw,
                ) -> HRESULT,
                file.as_ptr(),
                null(),
                GENERIC_READ,
                0,
                out
            )
        })?;
        Com::make(|out| unsafe {
            wic!(
                decoder.0,
                13,
                unsafe extern "system" fn(Raw, u32, *mut Raw) -> HRESULT,
                0,
                out
            )
        })
    }

    fn dimensions(frame: &Com) -> io::Result<(u32, u32)> {
        let (mut w, mut h) = (0, 0);
        result(unsafe {
            wic!(
                frame.0,
                3,
                unsafe extern "system" fn(Raw, *mut u32, *mut u32) -> HRESULT,
                &mut w,
                &mut h
            )
        })?;
        if w == 0 || h == 0 {
            return Err(io::Error::other("The image has no pixels."));
        }
        Ok((w, h))
    }

    fn thumbnail(&self, path: &Path, w: i32, h: i32) -> io::Result<Bitmap> {
        let frame = self.frame(path)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 24,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = unsafe {
            CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0)
        };
        if bitmap.is_null() {
            return Err(last_error());
        }
        let bitmap = Bitmap(bitmap);
        if Self::direct_scale(&frame, w as u32, h as u32, bits) {
            return Ok(bitmap);
        }
        let scaler = Com::make(|out| unsafe {
            wic!(
                self.factory.0,
                11,
                unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT,
                out
            )
        })?;
        result(unsafe {
            wic!(
                scaler.0,
                8,
                unsafe extern "system" fn(Raw, Raw, u32, u32, u32) -> HRESULT,
                frame.0,
                w as u32,
                h as u32,
                3
            )
        })?;
        let converter = Com::make(|out| unsafe {
            wic!(
                self.factory.0,
                10,
                unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT,
                out
            )
        })?;
        result(unsafe {
            wic!(
                converter.0,
                8,
                unsafe extern "system" fn(Raw, Raw, *const GUID, u32, Raw, f64, u32) -> HRESULT,
                scaler.0,
                &BGR,
                0,
                null_mut(),
                0.0,
                0
            )
        })?;
        result(unsafe {
            wic!(
                converter.0,
                7,
                unsafe extern "system" fn(Raw, Raw, u32, u32, Raw) -> HRESULT,
                null_mut(),
                stride(w) as u32,
                (stride(w) * h as usize) as u32,
                bits
            )
        })?;
        Ok(bitmap)
    }

    fn direct_scale(frame: &Com, width: u32, height: u32, bits: Raw) -> bool {
        let transform = Com::make(|out| unsafe {
            wic!(
                frame.0,
                0,
                unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT,
                &SOURCE_TRANSFORM,
                out
            )
        });
        let Ok(transform) = transform else {
            return false;
        };
        let (mut w, mut h) = (width, height);
        let mut format = BGR;
        let stride = stride(width as i32) as u32;
        unsafe {
            wic!(
                transform.0,
                4,
                unsafe extern "system" fn(Raw, *mut u32, *mut u32) -> HRESULT,
                &mut w,
                &mut h
            ) >= 0
                && (w, h) == (width, height)
                && wic!(
                    transform.0,
                    5,
                    unsafe extern "system" fn(Raw, *mut GUID) -> HRESULT,
                    &mut format
                ) >= 0
                && same_format(&format, &BGR)
                && wic!(
                    transform.0,
                    3,
                    unsafe extern "system" fn(
                        Raw,
                        Raw,
                        u32,
                        u32,
                        *mut GUID,
                        u32,
                        u32,
                        u32,
                        Raw,
                    ) -> HRESULT,
                    null_mut(),
                    w,
                    h,
                    &mut format,
                    0,
                    stride,
                    stride * h,
                    bits
                ) >= 0
        }
    }

    fn write_png(&self, path: &Path, dib: Dib<'_>) -> io::Result<()> {
        let stream = Com::make(|out| unsafe {
            wic!(
                self.factory.0,
                14,
                unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT,
                out
            )
        })?;
        let filename = wide(path);
        result(unsafe {
            wic!(
                stream.0,
                15,
                unsafe extern "system" fn(Raw, *const u16, u32) -> HRESULT,
                filename.as_ptr(),
                GENERIC_WRITE
            )
        })?;
        let encoder = Com::make(|out| unsafe {
            wic!(
                self.factory.0,
                8,
                unsafe extern "system" fn(Raw, *const GUID, *const GUID, *mut Raw) -> HRESULT,
                &PNG,
                null(),
                out
            )
        })?;
        result(unsafe {
            wic!(
                encoder.0,
                3,
                unsafe extern "system" fn(Raw, Raw, u32) -> HRESULT,
                stream.0,
                2
            )
        })?;
        let mut options = null_mut();
        let frame = Com::make(|out| unsafe {
            wic!(
                encoder.0,
                10,
                unsafe extern "system" fn(Raw, *mut Raw, *mut Raw) -> HRESULT,
                out,
                &mut options
            )
        })?;
        let options = (!options.is_null()).then_some(Com(options));
        result(unsafe {
            wic!(
                frame.0,
                3,
                unsafe extern "system" fn(Raw, Raw) -> HRESULT,
                options.as_ref().map_or(null_mut(), |item| item.0)
            )
        })?;
        result(unsafe {
            wic!(
                frame.0,
                4,
                unsafe extern "system" fn(Raw, u32, u32) -> HRESULT,
                dib.width,
                dib.height
            )
        })?;
        let expected = if dib.alpha { BGRA } else { BGR };
        let mut format = expected;
        result(unsafe {
            wic!(
                frame.0,
                6,
                unsafe extern "system" fn(Raw, *mut GUID) -> HRESULT,
                &mut format
            )
        })?;
        if !same_format(&format, &expected) {
            return Err(io::Error::other(
                "The PNG encoder could not use the clipboard pixel format.",
            ));
        }
        let pixel_width = if dib.alpha { 4 } else { 3 };
        let stride = dib.width * pixel_width;
        let mut row = vec![0; stride as usize];
        for index in 0..dib.height as usize {
            let line = if dib.bottom_up {
                dib.height as usize - 1 - index
            } else {
                index
            };
            let source = &dib.bits[line * dib.stride..(line + 1) * dib.stride];
            let pixel = dib.bytes_per_pixel;
            if pixel == pixel_width as usize {
                row.copy_from_slice(&source[..stride as usize]);
            } else {
                for (target, source) in row
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .zip(source.as_chunks::<4>().0)
                {
                    target.copy_from_slice(&source[..3]);
                }
            }
            result(unsafe {
                wic!(
                    frame.0,
                    10,
                    unsafe extern "system" fn(Raw, u32, u32, u32, *mut u8) -> HRESULT,
                    1,
                    stride,
                    stride,
                    row.as_mut_ptr()
                )
            })?;
        }
        result(unsafe { wic!(frame.0, 12, unsafe extern "system" fn(Raw) -> HRESULT) })?;
        result(unsafe { wic!(encoder.0, 11, unsafe extern "system" fn(Raw) -> HRESULT) })
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}

struct Thumbnail {
    path: PathBuf,
    width: i32,
    height: i32,
    last: Instant,
    owner: HWND,
    bitmap: Bitmap,
}
impl Thumbnail {
    fn bytes(&self) -> usize {
        stride(self.width) * self.height as usize
    }
}

#[derive(Default)]
pub struct Images {
    dimensions: Vec<(PathBuf, Option<(u32, u32)>)>,
    thumbnails: Vec<Thumbnail>,
    dc: HDC,
}

impl Images {
    pub fn size(&mut self, note: &Path, target: &str, width: i32) -> Option<(i32, i32)> {
        let path = image_path(note, target)?;
        let size = if let Some((_, size)) = self.dimensions.iter().find(|(file, _)| *file == path) {
            *size
        } else {
            let size = Codec::open()
                .and_then(|codec| Codec::dimensions(&codec.frame(&path)?))
                .ok();
            if self.dimensions.len() == 128 {
                self.dimensions.remove(0);
            }
            self.dimensions.push((path, size));
            size
        }?;
        let area = f64::from(size.0) * f64::from(size.1);
        let pixel_ratio = (f64::from((LIMIT / 2 / 4) as u32) / area).sqrt();
        let ratio = (f64::from(width) / f64::from(size.0))
            .min(340.0 / f64::from(size.1))
            .min(pixel_ratio)
            .min(1.0);
        Some((
            ((f64::from(size.0) * ratio) as i32).max(1),
            ((f64::from(size.1) * ratio) as i32).max(1),
        ))
    }

    pub fn draw(&mut self, dc: HDC, note: &Path, target: &str, rect: RECT, owner: HWND) -> bool {
        let Some(path) = image_path(note, target) else {
            return false;
        };
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let bytes = stride(w) * h as usize;
        if bytes > LIMIT {
            return false;
        }
        let index = if let Some(index) = self
            .thumbnails
            .iter()
            .position(|entry| entry.path == path && entry.width == w && entry.height == h)
        {
            index
        } else {
            while self.thumbnails.iter().map(Thumbnail::bytes).sum::<usize>() + bytes > LIMIT {
                let index = self
                    .thumbnails
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, entry)| entry.last)
                    .unwrap()
                    .0;
                self.thumbnails.swap_remove(index);
            }
            let Ok(bitmap) = Codec::open().and_then(|codec| codec.thumbnail(&path, w, h)) else {
                return false;
            };
            self.thumbnails.push(Thumbnail {
                path,
                width: w,
                height: h,
                last: Instant::now(),
                owner,
                bitmap,
            });
            self.thumbnails.len() - 1
        };
        let entry = &mut self.thumbnails[index];
        entry.last = Instant::now();
        entry.owner = owner;
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(dc);
            }
            if self.dc.is_null() {
                return false;
            }
            let old = SelectObject(self.dc, entry.bitmap.0);
            let ok = BitBlt(dc, rect.left, rect.top, w, h, self.dc, 0, 0, SRCCOPY);
            SelectObject(self.dc, old);
            ok != 0
        }
    }

    pub fn usage(&self) -> (usize, usize) {
        (
            self.thumbnails.len(),
            self.thumbnails.iter().map(Thumbnail::bytes).sum(),
        )
    }

    pub fn idle(&mut self) {
        self.thumbnails.retain(|item| {
            item.last.elapsed() < Duration::from_secs(8) && visible_region(item.owner)
        });
        if self.thumbnails.is_empty() && !self.dc.is_null() {
            unsafe {
                DeleteDC(self.dc);
            }
            self.dc = null_mut();
        }
    }

    pub fn finish_view(&mut self, hwnd: HWND, visible: &[(PathBuf, i32, i32)]) {
        self.thumbnails.retain(|item| {
            item.owner != hwnd
                || visible.iter().any(|(path, width, height)| {
                    item.path == *path && item.width == *width && item.height == *height
                })
        });
    }

    pub fn hide(&mut self, hwnd: HWND) {
        self.thumbnails.retain(|item| item.owner != hwnd);
    }
    pub fn invalidate(&mut self) {
        self.thumbnails.clear();
        self.dimensions.clear();
    }
}
fn visible_region(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return false;
        }
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return false;
        }
        let mut clip = RECT::default();
        let visible = GetClipBox(dc, &mut clip) > NULLREGION;
        ReleaseDC(hwnd, dc);
        visible
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        if !self.dc.is_null() {
            unsafe {
                DeleteDC(self.dc);
            }
        }
    }
}

pub fn image_path(note: &Path, target: &str) -> Option<PathBuf> {
    if target.contains("://") {
        return None;
    }
    let path = Path::new(target);
    Some(if path.is_absolute() {
        path.to_owned()
    } else {
        note.parent()?.join(path)
    })
}

pub fn image_files(drop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
        (0..count)
            .filter_map(|index| {
                let len = DragQueryFileW(drop, index, null_mut(), 0);
                let mut path = vec![0; len as usize + 1];
                (DragQueryFileW(drop, index, path.as_mut_ptr(), len + 1) != 0)
                    .then(|| PathBuf::from(OsString::from_wide(&path[..len as usize])))
            })
            .collect()
    }
}

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "avif", "heic",
];

pub fn import(note: &Path, files: &[PathBuf]) -> io::Result<String> {
    let mut text = String::new();
    let mut created = Vec::new();
    let result = (|| {
        for source in files {
            let extension = source
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !IMAGE_EXTENSIONS.contains(&extension.as_str()) || !source.is_file() {
                continue;
            }
            let display = source.file_stem().unwrap_or_default().to_string_lossy();
            let label = display.replace(['[', ']'], "");
            let target = asset(note, &extension)?;
            created.push(target.clone());
            fs::copy(source, &target)?;
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&markup(&target, &label));
        }
        Ok(text)
    })();
    if result.is_err() {
        for file in created {
            let _ = fs::remove_file(file);
        }
    }
    result
}

pub fn paste(hwnd: HWND, note: &Path) -> io::Result<Option<String>> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return Ok(None);
        }
        struct Clipboard;
        impl Drop for Clipboard {
            fn drop(&mut self) {
                unsafe {
                    CloseClipboard();
                }
            }
        }
        let _clipboard = Clipboard;
        let drop = GetClipboardData(15);
        if !drop.is_null() {
            let files = image_files(drop);
            let imported = import(note, &files)?;
            if !imported.is_empty() {
                return Ok(Some(imported));
            }
        }
        let memory = GetClipboardData(8);
        let memory = if memory.is_null() {
            GetClipboardData(17)
        } else {
            memory
        };
        if memory.is_null() {
            return Ok(None);
        }
        let size = GlobalSize(memory);
        let bits = GlobalLock(memory).cast::<u8>();
        if bits.is_null() {
            return Err(last_error());
        }
        let result = Dib::parse(std::slice::from_raw_parts(bits, size)).and_then(|dib| {
            let target = asset(note, "png")?;
            if let Err(error) = Codec::open().and_then(|codec| codec.write_png(&target, dib)) {
                let _ = fs::remove_file(&target);
                return Err(error);
            }
            Ok(Some(markup(&target, "Pasted image")))
        });
        GlobalUnlock(memory);
        result
    }
}

fn asset(note: &Path, extension: &str) -> io::Result<PathBuf> {
    let dir = note.parent().unwrap_or(Path::new(".")).join(".assets");
    fs::create_dir_all(&dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for suffix in 0.. {
        let path = dir.join(format!("image-{stamp}-{suffix}.{extension}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

fn markup(path: &Path, label: &str) -> String {
    format!(
        "![{}](.assets/{})",
        label,
        path.file_name().unwrap().to_string_lossy()
    )
}

struct Dib<'a> {
    width: u32,
    height: u32,
    bottom_up: bool,
    stride: usize,
    bytes_per_pixel: usize,
    alpha: bool,
    bits: &'a [u8],
}
impl<'a> Dib<'a> {
    fn parse(data: &'a [u8]) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "The clipboard image is not a supported Windows bitmap.",
            )
        };
        let read = |offset| {
            data.get(offset..offset + 4)
                .map(|value| u32::from_le_bytes(value.try_into().unwrap()))
                .ok_or_else(invalid)
        };
        if data.len() < 40 {
            return Err(invalid());
        }
        let header = read(0)? as usize;
        let width = read(4)? as i32;
        let height = read(8)? as i32;
        let bpp = u16::from_le_bytes(data[14..16].try_into().unwrap());
        let compression = read(16)?;
        let size = height.unsigned_abs();
        if header < 40
            || width <= 0
            || size == 0
            || !matches!(bpp, 24 | 32)
            || !matches!(compression, BI_RGB | BI_BITFIELDS)
        {
            return Err(invalid());
        }
        let alpha = bpp == 32 && header >= 56 && read(52)? == 0xff000000;
        let mask = if compression == BI_BITFIELDS {
            if read(40)? != 0xff0000 || read(44)? != 0xff00 || read(48)? != 0xff {
                return Err(invalid());
            }
            if header == 40 { 12 } else { 0 }
        } else {
            0
        };
        let bytes_per_pixel = bpp as usize / 8;
        let stride = (width as usize * bytes_per_pixel + 3) & !3;
        let start = header + mask + read(32)? as usize * 4;
        let end = stride
            .checked_mul(size as usize)
            .and_then(|length| start.checked_add(length))
            .ok_or_else(invalid)?;
        let bits = data.get(start..end).ok_or_else(invalid)?;
        if width as u32 > u32::MAX / 4 {
            return Err(invalid());
        }
        Ok(Self {
            width: width as u32,
            height: size,
            bottom_up: height > 0,
            stride,
            bytes_per_pixel,
            alpha,
            bits,
        })
    }
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

pub fn copy_assets(source: &Path, target: &Path) -> io::Result<Vec<PathBuf>> {
    let text = fs::read_to_string(source)?;
    let old = source.parent().unwrap().join(".assets");
    let new = target.parent().unwrap().join(".assets");
    let entries = match fs::read_dir(old) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut copied = Vec::new();
    let result = (|| {
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let url = format!(".assets/{}", name.to_string_lossy());
            if !entry.file_type()?.is_file() || !text.contains(&url) {
                continue;
            }
            fs::create_dir_all(&new)?;
            let path = new.join(name);
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            copied.push(path);
            io::copy(&mut fs::File::open(entry.path())?, &mut output)?;
        }
        Ok(())
    })();
    if result.is_err() {
        for path in &copied {
            let _ = fs::remove_file(path);
        }
    }
    result.map(|_| copied)
}
