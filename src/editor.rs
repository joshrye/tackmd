use crate::{images::Images, win::*};
use std::{ops::Range, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
};

const BOLD: u16 = 1;
const ITALIC: u16 = 2;
const STRIKE: u16 = 4;
const CODE: u16 = 8;
const LINK: u16 = 16;
const IMAGE: u16 = 32;
const MARK: u16 = 64;
const CHECK: u16 = 128;
const BULLET: u16 = 256;
const HISTORY: usize = 24 * 1024;

#[derive(Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
    dest: u32,
    dest_end: u32,
    flags: u16,
}
impl Span {
    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
    fn target(self) -> Range<usize> {
        self.dest as usize..self.dest_end as usize
    }
}

#[derive(Clone, Copy)]
struct Line {
    start: u32,
    end: u32,
    span: u32,
    prefix: u32,
    heading: u8,
}

#[derive(Default)]
pub struct Editor {
    pub text: String,
    lines: Vec<Line>,
    spans: Vec<Span>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    pub cursor: usize,
    pub anchor: usize,
    pub scroll: i32,
    pub dragging: bool,
    pub high_surrogate: u16,
    prefix: String,
    crlf: bool,
    bom: bool,
}

struct Edit {
    start: usize,
    removed: String,
    inserted: String,
}
impl Edit {
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>() + self.removed.len() + self.inserted.len()
    }
}

impl Editor {
    pub fn new(text: String) -> Self {
        let mut this = Self::default();
        this.load(text);
        this
    }

    pub fn load(&mut self, mut text: String) {
        let body_start = crate::tags::body_start(&text);
        self.prefix = text[..body_start].to_owned();
        text.drain(..body_start);
        self.bom = false;
        self.crlf = text.contains("\r\n");
        if self.crlf {
            text = text.replace("\r\n", "\n");
        }
        self.text = text;
        self.select(self.cursor, false);
        self.undo.clear();
        self.redo.clear();
        self.lines.clear();
        self.spans.clear();
        self.parse(0, self.text.len(), true);
    }

    pub fn disk_text(&self) -> std::borrow::Cow<'_, str> {
        self.disk_text_with_prefix(&self.prefix)
    }

    pub fn prefix_for(&self, state: crate::storage::State) -> String {
        let ending = if self.prefix.contains("\r\n") || (self.prefix.is_empty() && self.crlf) {
            "\r\n"
        } else {
            "\n"
        };
        crate::storage::update_frontmatter_with_ending(&self.prefix, state, ending)
    }

    pub fn update_prefix(&mut self, state: crate::storage::State) {
        self.prefix = self.prefix_for(state);
    }

    pub fn disk_text_with_prefix(&self, prefix: &str) -> std::borrow::Cow<'_, str> {
        let body = if self.crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        if prefix.is_empty() {
            return body.into();
        }
        let mut text = prefix.to_owned();
        text.push_str(&body);
        text.into()
    }

    fn line_index(&self, position: usize) -> usize {
        self.lines
            .partition_point(|line| line.start as usize <= position)
            .saturating_sub(1)
    }

    fn parse(&mut self, start: usize, end: usize, last: bool) {
        let mut offset = start;
        let text = &self.text[start..end];
        for line in text.split_inclusive('\n') {
            self.lines.push(parse_line(
                line.strip_suffix('\n').unwrap_or(line),
                offset,
                &mut self.spans,
            ));
            offset += line.len();
        }
        if last && (text.is_empty() || text.ends_with('\n')) {
            self.lines.push(parse_line("", end, &mut self.spans));
        }
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn select(&mut self, position: usize, extend: bool) {
        self.cursor = position.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        if !extend {
            self.anchor = self.cursor;
        }
    }

    fn apply(&mut self, range: Range<usize>, replacement: &str) {
        let first = self.line_index(range.start);
        let tail = self.line_index(range.end) + 1;
        let delta = replacement.len() as i64 - range.len() as i64;
        let shift = |offset: u32| (i64::from(offset) + delta) as u32;
        let cursor = range.start + replacement.len();
        let line = self.lines[first];
        let suffix = self.lines.get(tail).copied();
        self.text.replace_range(range, replacement);
        if let Some(suffix) = suffix {
            let mut lines = self.lines.split_off(tail);
            let mut spans = self.spans.split_off(suffix.span as usize);
            self.lines.truncate(first);
            self.spans.truncate(line.span as usize);
            self.parse(line.start as usize, shift(suffix.start) as usize, false);
            let span_delta = self.spans.len() as i64 - i64::from(suffix.span);
            for row in &mut lines {
                row.start = shift(row.start);
                row.end = shift(row.end);
                row.span = (i64::from(row.span) + span_delta) as u32;
            }
            for span in &mut spans {
                span.start = shift(span.start);
                span.end = shift(span.end);
                if span.dest_end != 0 {
                    span.dest = shift(span.dest);
                    span.dest_end = shift(span.dest_end);
                }
            }
            self.lines.append(&mut lines);
            self.spans.append(&mut spans);
        } else {
            self.lines.truncate(first);
            self.spans.truncate(line.span as usize);
            self.parse(line.start as usize, self.text.len(), true);
        }
        self.select(cursor, false);
    }

    pub fn replace(&mut self, range: Range<usize>, replacement: &str) -> bool {
        if self.text[range.clone()] == *replacement
            || self.text.len() - range.len() + replacement.len() > u32::MAX as usize
        {
            return false;
        }
        let weight = range.len() + replacement.len() + std::mem::size_of::<Edit>();
        self.redo.clear();
        if weight > HISTORY {
            self.undo.clear();
        } else {
            let mut used = weight;
            let keep = self
                .undo
                .iter()
                .rev()
                .take_while(|entry| {
                    used += entry.weight();
                    used <= HISTORY
                })
                .count();
            self.undo.drain(..self.undo.len() - keep);
            self.undo.push(Edit {
                start: range.start,
                removed: self.text[range.clone()].to_owned(),
                inserted: replacement.to_owned(),
            });
        }
        self.apply(range, replacement);
        true
    }

    pub fn insert(&mut self, text: &str) -> bool {
        self.replace(self.selection(), text)
    }

    pub fn undo(&mut self, redo: bool) -> bool {
        let entry = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        let Some(entry) = entry else {
            return false;
        };
        if redo {
            self.apply(
                entry.start..entry.start + entry.removed.len(),
                &entry.inserted,
            );
            self.undo.push(entry);
        } else {
            self.apply(
                entry.start..entry.start + entry.inserted.len(),
                &entry.removed,
            );
            self.redo.push(entry);
        }
        true
    }

    pub fn character(&self, from: usize, forward: bool) -> usize {
        if forward {
            from + self.text[from..].chars().next().map_or(0, char::len_utf8)
        } else {
            from - self.text[..from]
                .chars()
                .next_back()
                .map_or(0, char::len_utf8)
        }
    }

    pub fn word(&self, from: usize, forward: bool) -> usize {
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

    pub fn line_end(&self, right: bool) -> usize {
        let line = self.lines[self.line_index(self.cursor)];
        (if right { line.end } else { line.start }) as usize
    }

    pub fn enter(&mut self) -> bool {
        let range = self.selection();
        let line = self.lines[self.line_index(range.start)];
        let start = line.start as usize;
        let prefix = line.prefix as usize;
        if prefix == 0 || range.start < start + prefix {
            return self.insert("\n");
        }
        if self.text[start + prefix..line.end as usize]
            .trim()
            .is_empty()
            && range.is_empty()
        {
            return self.replace(start..line.end as usize, "");
        }
        let previous = &self.text[start..start + prefix];
        let indent = previous.len() - previous.trim_start().len();
        let list = &previous[indent..];
        let marker = if list.starts_with("- [") {
            "- [ ] ".to_owned()
        } else if let Some(n) = list
            .trim_end()
            .strip_suffix('.')
            .and_then(|value| value.parse::<u64>().ok())
        {
            format!("{}. ", n.saturating_add(1))
        } else {
            list.to_owned()
        };
        self.insert(&format!("\n{}{marker}", &previous[..indent]))
    }

    pub fn copy(&self, hwnd: HWND) {
        let range = self.selection();
        if range.is_empty() {
            return;
        }
        set_clipboard_text(hwnd, &self.text[range].replace('\n', "\r\n"));
    }
}

pub fn set_clipboard_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        if !memory.is_null() {
            let dest = GlobalLock(memory).cast::<u16>();
            if !dest.is_null() {
                std::ptr::copy_nonoverlapping(text.as_ptr(), dest, text.len());
                GlobalUnlock(memory);
                EmptyClipboard();
                if SetClipboardData(13, memory).is_null() {
                    GlobalFree(memory);
                }
            } else {
                GlobalFree(memory);
            }
        }
        CloseClipboard();
    }
}

pub fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let memory = GetClipboardData(13);
        let text = if memory.is_null() {
            None
        } else {
            let size = GlobalSize(memory) / 2;
            let data = GlobalLock(memory).cast::<u16>();
            if data.is_null() {
                None
            } else {
                let slice = std::slice::from_raw_parts(data, size);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(size);
                let text = String::from_utf16_lossy(&slice[..len])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                GlobalUnlock(memory);
                Some(text)
            }
        };
        CloseClipboard();
        text
    }
}

fn push(spans: &mut Vec<Span>, base: usize, range: Range<usize>, flags: u16, target: Range<usize>) {
    if range.is_empty() && flags & IMAGE == 0 {
        return;
    }
    spans.push(Span {
        start: (base + range.start) as u32,
        end: (base + range.end) as u32,
        flags,
        dest: if target.is_empty() {
            0
        } else {
            (base + target.start) as u32
        },
        dest_end: if target.is_empty() {
            0
        } else {
            (base + target.end) as u32
        },
    });
}

fn parse_line(text: &str, base: usize, spans: &mut Vec<Span>) -> Line {
    let mut line = Line {
        start: base as u32,
        end: (base + text.len()) as u32,
        span: spans.len() as u32,
        prefix: 0,
        heading: 0,
    };
    let body = text.trim_start_matches([' ', '\t']);
    let indent = text.len() - body.len();
    let bytes = body.as_bytes();
    let hashes = bytes.iter().take_while(|&&c| c == b'#').count();
    let digits = bytes.iter().take_while(|&&c| c.is_ascii_digit()).count();
    let (prefix, flags) = if (1..=3).contains(&hashes) && bytes.get(hashes) == Some(&b' ') {
        line.heading = hashes as u8;
        (hashes + 1, MARK)
    } else if let Some(task) = ["- [ ]", "- [x]", "- [X]"].iter().find(|prefix| {
        body.strip_prefix(**prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    }) {
        (
            task.len() + usize::from(bytes.get(task.len()) == Some(&b' ')),
            CHECK,
        )
    } else if body.starts_with("- ") || body.starts_with("* ") {
        (2, BULLET)
    } else if digits > 0 && body[digits..].starts_with(". ") {
        (digits + 2, 0)
    } else {
        (0, 0)
    };
    if prefix != 0 {
        push(spans, base, 0..indent, 0, 0..0);
        let target = if flags == CHECK {
            indent + 3..indent + 4
        } else {
            0..0
        };
        push(spans, base, indent..indent + prefix, flags, target);
        if line.heading == 0 {
            line.prefix = (indent + prefix) as u32;
        }
    }
    let start = if prefix == 0 { 0 } else { indent + prefix };
    parse_inline(text, base, start..text.len(), 0, 0..0, 0, spans);
    line
}

fn parse_inline(
    text: &str,
    base: usize,
    range: Range<usize>,
    style: u16,
    target: Range<usize>,
    depth: u8,
    spans: &mut Vec<Span>,
) {
    let mut pos = range.start;
    let mut ordinary = pos;
    while pos < range.end && depth < 6 {
        let rest = &text[pos..range.end];
        if rest.starts_with('\\') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_punctuation) {
            push(spans, base, ordinary..pos, style, target.clone());
            push(spans, base, pos..pos + 1, MARK, 0..0);
            pos += 2;
            ordinary = pos - 1;
            continue;
        }
        if (rest.starts_with('[') || rest.starts_with("![")) && style & LINK == 0 {
            let image = rest.starts_with('!');
            let open = pos + if image { 2 } else { 1 };
            if let Some((label_end, end, destination)) = destination(text, open, range.end) {
                push(spans, base, ordinary..pos, style, target.clone());
                push(spans, base, pos..open, MARK, 0..0);
                if image {
                    push(spans, base, open..label_end, IMAGE, destination);
                } else {
                    parse_inline(
                        text,
                        base,
                        open..label_end,
                        style | LINK,
                        destination,
                        depth + 1,
                        spans,
                    );
                }
                push(spans, base, label_end..end, MARK, 0..0);
                pos = end;
                ordinary = pos;
                continue;
            }
        }
        if style & LINK == 0 && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let length = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
                .unwrap_or(rest.len());
            let url = rest[..length].trim_end_matches(['.', ',', ';', '!', '?', ')', ']']);
            if url.len() > rest.find("//").unwrap() + 2 {
                push(spans, base, ordinary..pos, style, target.clone());
                let url = pos..pos + url.len();
                push(spans, base, url.clone(), style | LINK, url.clone());
                pos = url.end;
                ordinary = pos;
                continue;
            }
        }
        let delimiter = [
            ("***", BOLD | ITALIC),
            ("**", BOLD),
            ("*", ITALIC),
            ("~~", STRIKE),
            ("`", CODE),
        ]
        .into_iter()
        .find(|(mark, flags)| style & flags == 0 && rest.starts_with(mark));
        if let Some((mark, flags)) = delimiter {
            let inner = pos + mark.len();
            let closing = text[inner..range.end]
                .match_indices(mark)
                .map(|(offset, _)| inner + offset)
                .find(|&end| {
                    end > inner
                        && !text[..end].ends_with('\\')
                        && (flags == CODE
                            || !text[inner..end].starts_with(char::is_whitespace)
                                && !text[inner..end].ends_with(char::is_whitespace))
                });
            if let Some(end) = closing {
                push(spans, base, ordinary..pos, style, target.clone());
                push(spans, base, pos..inner, MARK, 0..0);
                if flags == CODE {
                    push(spans, base, inner..end, style | CODE, target.clone());
                } else {
                    parse_inline(
                        text,
                        base,
                        inner..end,
                        style | flags,
                        target.clone(),
                        depth + 1,
                        spans,
                    );
                }
                push(spans, base, end..end + mark.len(), MARK, 0..0);
                pos = end + mark.len();
                ordinary = pos;
                continue;
            }
        }
        pos += rest.chars().next().unwrap().len_utf8();
    }
    push(spans, base, ordinary..range.end, style, target);
}

fn destination(text: &str, start: usize, end: usize) -> Option<(usize, usize, Range<usize>)> {
    let label = start + text[start..end].find("](")?;
    let from = label + 2;
    let tail = &text[from..end];
    if let Some(tail) = tail.strip_prefix('<') {
        let close = from + 1 + tail.find(">)")?;
        return (close > from + 1).then_some((label, close + 2, from + 1..close));
    }
    let mut depth = 0;
    for (offset, c) in tail.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                return (offset != 0).then_some((label, from + offset + 1, from..from + offset));
            }
            ')' => depth -= 1,
            _ => (),
        }
    }
    None
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub paper: u32,
    pub title: u32,
    pub text: u32,
    pub muted: u32,
    pub ink: u32,
    pub code: u32,
    pub selection: u32,
}

impl Palette {
    pub fn custom(color: u32) -> Self {
        let color = color & 0x00ff_ffff;
        for id in 0..=6 {
            let preset = Self::theme(id);
            if preset.paper == color {
                return preset;
            }
        }
        let r = color & 0xff;
        let g = (color >> 8) & 0xff;
        let b = (color >> 16) & 0xff;
        let luma = (299 * r + 587 * g + 114 * b) / 1000;
        if luma < 128 {
            let default_selection = rgb(48, 72, 108);
            let close = (r as i32 - 48).abs() + (g as i32 - 72).abs() + (b as i32 - 108).abs() < 60;
            Self {
                paper: color,
                title: mix_color(color, rgb(255, 255, 255), 24),
                code: mix_color(color, rgb(255, 255, 255), 36),
                text: rgb(239, 240, 243),
                muted: rgb(182, 186, 195),
                ink: rgb(146, 205, 255),
                selection: if close {
                    mix_color(color, rgb(255, 255, 255), 64)
                } else {
                    default_selection
                },
            }
        } else {
            let default_selection = rgb(180, 213, 248);
            let close =
                (r as i32 - 180).abs() + (g as i32 - 213).abs() + (b as i32 - 248).abs() < 60;
            Self {
                paper: color,
                title: mix_color(color, rgb(0, 0, 0), 22),
                code: mix_color(color, rgb(0, 0, 0), 14),
                text: rgb(41, 41, 40),
                muted: rgb(83, 84, 81),
                ink: if r < 80 && g < 110 && b > 140 {
                    rgb(15, 42, 92)
                } else {
                    rgb(23, 76, 147)
                },
                selection: if close {
                    mix_color(color, rgb(0, 0, 0), 42)
                } else {
                    default_selection
                },
            }
        }
    }

    pub fn theme(id: u8) -> Self {
        let (paper, title, code) = match id {
            1 => (rgb(247, 247, 246), rgb(228, 230, 232), rgb(232, 233, 235)),
            2 => (rgb(37, 39, 44), rgb(49, 52, 59), rgb(61, 64, 72)),
            3 => (rgb(253, 230, 237), rgb(244, 201, 217), rgb(248, 211, 224)),
            4 => (rgb(229, 245, 224), rgb(207, 231, 200), rgb(214, 235, 208)),
            5 => (rgb(229, 239, 253), rgb(203, 221, 247), rgb(212, 227, 249)),
            6 => (rgb(238, 229, 252), rgb(218, 203, 245), rgb(225, 212, 248)),
            _ => (rgb(255, 246, 194), rgb(250, 232, 147), rgb(244, 230, 164)),
        };
        if id == 2 {
            Self {
                paper,
                title,
                code,
                text: rgb(239, 240, 243),
                muted: rgb(182, 186, 195),
                ink: rgb(146, 205, 255),
                selection: rgb(48, 72, 108),
            }
        } else {
            Self {
                paper,
                title,
                code,
                text: rgb(41, 41, 40),
                muted: rgb(83, 84, 81),
                ink: rgb(23, 76, 147),
                selection: rgb(180, 213, 248),
            }
        }
    }
}

pub fn mix_color(a: u32, b: u32, weight_b: u32) -> u32 {
    let weight_b = weight_b.min(255);
    let weight_a = 255 - weight_b;
    let r = ((a & 0xff) * weight_a + (b & 0xff) * weight_b + 127) / 255;
    let g = (((a >> 8) & 0xff) * weight_a + ((b >> 8) & 0xff) * weight_b + 127) / 255;
    let b_ch = (((a >> 16) & 0xff) * weight_a + ((b >> 16) & 0xff) * weight_b + 127) / 255;
    rgb(r, g, b_ch)
}

#[derive(Default)]
pub struct Fonts(Vec<(u32, u16, HFONT, i32)>);
impl Fonts {
    pub fn get(&mut self, dpi: u32, heading: u8, flags: u16) -> HFONT {
        self.entry_index(dpi, heading, flags)
            .map_or(null_mut(), |idx| self.0[idx].2)
    }

    fn get_with_height(&mut self, dc: HDC, dpi: u32, heading: u8, flags: u16) -> (HFONT, i32) {
        let Some(idx) = self.entry_index(dpi, heading, flags) else {
            return (null_mut(), 0);
        };
        let font = self.0[idx].2;
        let cached_h = self.0[idx].3;
        if cached_h > 0 {
            return (font, cached_h);
        }
        let mut tm = TEXTMETRICW::default();
        unsafe {
            SelectObject(dc, font);
            GetTextMetricsW(dc, &mut tm);
        }
        let height = tm.tmHeight.max(1);
        self.0[idx].3 = height;
        (font, height)
    }

    fn entry_index(&mut self, dpi: u32, heading: u8, flags: u16) -> Option<usize> {
        let style = flags & (BOLD | ITALIC | STRIKE | CODE | LINK);
        let key = u16::from(heading) << 8 | style;
        if let Some(idx) = self
            .0
            .iter()
            .position(|&(scale, id, _, _)| scale == dpi && id == key)
        {
            return Some(idx);
        }
        let size = [15, 23, 20, 17][heading as usize];
        let face = if flags & CODE != 0 {
            windows_sys::w!("Consolas")
        } else {
            windows_sys::w!("Segoe UI")
        };
        let font = unsafe {
            CreateFontW(
                -scale(size, dpi),
                0,
                0,
                0,
                if heading != 0 || style & BOLD != 0 {
                    700
                } else {
                    400
                },
                u32::from(style & ITALIC != 0),
                u32::from(style & LINK != 0),
                u32::from(style & STRIKE != 0),
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_NATURAL_QUALITY,
                DEFAULT_PITCH as u32,
                face,
            )
        };
        if !font.is_null() {
            self.0.push((dpi, key, font, 0));
            return Some(self.0.len() - 1);
        }
        None
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for &(_, _, font, _) in &self.0 {
            unsafe {
                DeleteObject(font);
            }
        }
    }
}

#[derive(Default)]
pub struct Brushes {
    brushes: Vec<(u32, HBRUSH)>,
    pens: Vec<(u32, HPEN)>,
}
impl Brushes {
    pub fn brush(&mut self, color: u32) -> HBRUSH {
        if let Some(pos) = self.brushes.iter().position(|&(value, _)| value == color) {
            let last = self.brushes.len() - 1;
            if pos < last {
                self.brushes[pos..].rotate_left(1);
            }
            return self.brushes[last].1;
        }
        let brush = unsafe { CreateSolidBrush(color) };
        if !brush.is_null() {
            if self.brushes.len() >= 64 {
                let (_, oldest) = self.brushes.remove(0);
                unsafe {
                    DeleteObject(oldest);
                }
            }
            self.brushes.push((color, brush));
        }
        brush
    }
    pub fn pen(&mut self, color: u32) -> HPEN {
        if let Some(pos) = self.pens.iter().position(|&(value, _)| value == color) {
            let last = self.pens.len() - 1;
            if pos < last {
                self.pens[pos..].rotate_left(1);
            }
            return self.pens[last].1;
        }
        let pen = unsafe { CreatePen(PS_SOLID, 1, color) };
        if !pen.is_null() {
            if self.pens.len() >= 32 {
                let (_, oldest) = self.pens.remove(0);
                unsafe {
                    DeleteObject(oldest);
                }
            }
            self.pens.push((color, pen));
        }
        pen
    }
    pub fn fill(&mut self, dc: HDC, rect: RECT, color: u32) {
        unsafe {
            FillRect(dc, &rect, self.brush(color));
        }
    }
}
impl Drop for Brushes {
    fn drop(&mut self) {
        for &(_, brush) in &self.brushes {
            unsafe {
                DeleteObject(brush);
            }
        }
        for &(_, pen) in &self.pens {
            unsafe {
                DeleteObject(pen);
            }
        }
    }
}

struct Run {
    span: Span,
    rect: RECT,
    heading: u8,
}
struct Row {
    from: u32,
    to: u32,
    start: u32,
    end: u32,
    y: i32,
    height: i32,
}

#[derive(Default)]
pub struct Layout {
    rows: Vec<Row>,
    runs: Vec<Run>,
    units: Vec<u16>,
    pub height: i32,
    has_images: bool,
}

pub struct LayoutParams<'a> {
    pub dpi: u32,
    pub width: i32,
    pub focused: bool,
    pub file: &'a Path,
}

fn fill_units(units: &mut Vec<u16>, text: &str) {
    units.clear();
    units.extend(text.encode_utf16().map(|c| if c == 9 { 32 } else { c }));
}

fn measure(dc: HDC, units: &mut Vec<u16>, text: &str) -> i32 {
    fill_units(units, text);
    let mut result = SIZE::default();
    if !units.is_empty() {
        unsafe {
            GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut result);
        }
    }
    result.cx
}

impl Layout {
    pub fn build(
        &mut self,
        dc: HDC,
        ed: &Editor,
        fonts: &mut Fonts,
        images: &mut Images,
        params: LayoutParams<'_>,
    ) {
        self.rows.clear();
        self.runs.clear();
        self.has_images = false;
        let dpi = params.dpi;
        let margin = scale(12, dpi);
        let right = (params.width - margin).max(margin + scale(20, dpi));
        let mut y = scale(7, dpi);
        let active = params.focused.then(|| ed.line_index(ed.cursor));
        for (index, line) in ed.lines.iter().enumerate() {
            let raw = active == Some(index);
            let heading = if raw { 0 } else { line.heading };
            let line_height = scale([21, 31, 27, 24][heading as usize], dpi);
            let mut height = line_height;
            let mut hanging = margin;
            let mut x = margin;
            let mut row_x = x;
            let mut row_start = line.start;
            let mut first = self.runs.len();
            let from = line.span as usize;
            let to = ed
                .lines
                .get(index + 1)
                .map_or(ed.spans.len(), |next| next.span as usize);
            for &parsed in &ed.spans[from..to] {
                let span = if raw {
                    Span {
                        flags: 0,
                        dest_end: if parsed.flags & LINK != 0 {
                            parsed.dest_end
                        } else {
                            0
                        },
                        ..parsed
                    }
                } else {
                    parsed
                };
                if span.flags == MARK {
                    continue;
                }
                if span.flags & IMAGE != 0 {
                    self.has_images = true;
                    let max_width = (right - hanging).max(1).min(scale(300, dpi));
                    let (w, h) = images
                        .size(params.file, &ed.text[span.target()], max_width)
                        .unwrap_or((max_width.min(scale(170, dpi)), scale(30, dpi)));
                    if x > row_x && x + w > right {
                        self.row(first, row_start, span.start, y, height);
                        y += height;
                        x = hanging;
                        row_x = x;
                        row_start = span.start;
                        height = line_height;
                        first = self.runs.len();
                    }
                    self.runs.push(Run {
                        span,
                        rect: RECT {
                            left: x,
                            top: y + 2,
                            right: x + w,
                            bottom: y + h + 2,
                        },
                        heading,
                    });
                    x += w + scale(4, dpi);
                    height = height.max(h + 4);
                    continue;
                }
                unsafe {
                    SelectObject(dc, fonts.get(dpi, heading, span.flags));
                }
                let mut at = span.start;
                while at < span.end {
                    let remaining = &ed.text[at as usize..span.end as usize];
                    let special = span.flags & (CHECK | BULLET) != 0;
                    let space = remaining.starts_with([' ', '\t']);
                    let mut length = if special || span.flags & CODE != 0 {
                        remaining.len()
                    } else {
                        remaining
                            .char_indices()
                            .find(|&(offset, c)| offset != 0 && matches!(c, ' ' | '\t') != space)
                            .map_or(remaining.len(), |(offset, _)| offset)
                    };
                    let pad = if span.flags & CODE != 0 {
                        scale(3, dpi)
                    } else {
                        0
                    };
                    let mut w = if special {
                        scale(21, dpi)
                    } else {
                        measure(dc, &mut self.units, &remaining[..length]) + pad * 2
                    };
                    if x > row_x && x + w > right && !space {
                        self.row(first, row_start, at, y, height);
                        y += height;
                        x = hanging;
                        row_x = x;
                        row_start = at;
                        height = line_height;
                        first = self.runs.len();
                    }
                    if w > right - x && !special {
                        let mut chars = remaining[..length].char_indices();
                        let mut limit = chars.next().map_or(0, |(_, c)| c.len_utf8());
                        for (offset, c) in chars {
                            let end = offset + c.len_utf8();
                            if measure(dc, &mut self.units, &remaining[..end]) + pad * 2 > right - x
                            {
                                break;
                            }
                            limit = end;
                        }
                        length = limit;
                        w = measure(dc, &mut self.units, &remaining[..length]) + pad * 2;
                    }
                    let piece = Span {
                        start: at,
                        end: at + length as u32,
                        ..span
                    };
                    if self.runs.len() > first
                        && span.flags & CODE == 0
                        && !special
                        && let Some(last) = self.runs.last_mut().filter(|last| {
                            last.span.flags == piece.flags
                                && last.span.end == piece.start
                                && last.span.dest == piece.dest
                                && last.span.dest_end == piece.dest_end
                        })
                    {
                        last.span.end = piece.end;
                        last.rect.right += w;
                    } else {
                        self.runs.push(Run {
                            span: piece,
                            rect: RECT {
                                left: x,
                                top: y,
                                right: x + w,
                                bottom: y + line_height,
                            },
                            heading,
                        });
                    }
                    x += w;
                    at += length as u32;
                    if !raw && line.prefix != 0 && at == line.start + line.prefix {
                        hanging = x.min(right - scale(20, dpi)).max(margin);
                    }
                    if at < span.end && x >= right {
                        self.row(first, row_start, at, y, height);
                        y += height;
                        x = hanging;
                        row_x = x;
                        row_start = at;
                        height = line_height;
                        first = self.runs.len();
                    }
                }
            }
            self.row(first, row_start, line.end, y, height);
            y += height;
        }
        self.height = y + margin;
    }

    fn row(&mut self, from: usize, start: u32, end: u32, y: i32, height: i32) {
        self.rows.push(Row {
            from: from as u32,
            to: self.runs.len() as u32,
            start,
            end,
            y,
            height,
        });
    }

    pub fn caret(&mut self, dc: HDC, ed: &Editor, fonts: &mut Fonts, dpi: u32) -> (i32, i32, i32) {
        let index = self
            .rows
            .partition_point(|row| row.start as usize <= ed.cursor)
            .saturating_sub(1);
        let row = &self.rows[index];
        let mut x = scale(12, dpi);
        for run in &self.runs[row.from as usize..row.to as usize] {
            if ed.cursor < run.span.start as usize {
                break;
            }
            x = run.rect.right;
            if ed.cursor <= run.span.end as usize && run.span.flags & (CHECK | BULLET | IMAGE) == 0
            {
                unsafe {
                    SelectObject(dc, fonts.get(dpi, run.heading, run.span.flags));
                }
                x = run.rect.left
                    + measure(
                        dc,
                        &mut self.units,
                        &ed.text[run.span.start as usize..ed.cursor],
                    );
                break;
            }
        }
        (x, row.y, row.height)
    }

    pub fn vertical(
        &mut self,
        dc: HDC,
        ed: &Editor,
        fonts: &mut Fonts,
        dpi: u32,
        amount: i32,
    ) -> usize {
        let (x, y, height) = self.caret(dc, ed, fonts, dpi);
        self.hit(
            dc,
            ed,
            fonts,
            dpi,
            x,
            if amount > 0 {
                y + height + amount - 1
            } else {
                y + amount
            },
        )
        .0
    }

    pub fn hit(
        &mut self,
        dc: HDC,
        ed: &Editor,
        fonts: &mut Fonts,
        dpi: u32,
        x: i32,
        y: i32,
    ) -> (usize, Action) {
        let index = self
            .rows
            .partition_point(|row| row.y + row.height <= y)
            .min(self.rows.len() - 1);
        let row = &self.rows[index];
        for run in &self.runs[row.from as usize..row.to as usize] {
            if x < run.rect.left {
                return (run.span.start as usize, Action::None);
            }
            if x >= run.rect.right {
                continue;
            }
            let flags = run.span.flags;
            let action = if y < run.rect.top || y >= run.rect.bottom {
                Action::None
            } else if flags & IMAGE != 0 {
                Action::Image(run.span.target())
            } else if flags & CHECK != 0 && x < run.rect.left + scale(15, dpi) {
                Action::Check(run.span.dest as usize)
            } else if flags & LINK != 0 {
                Action::Link(run.span.target())
            } else {
                Action::None
            };
            let action = if matches!(action, Action::None)
                && y >= run.rect.top
                && y < run.rect.bottom
                && run.span.dest_end != 0
            {
                Action::Link(run.span.target())
            } else {
                action
            };
            let range = run.span.range();
            if flags & IMAGE != 0 {
                return (range.end, action);
            }
            if flags & (CHECK | BULLET) != 0 {
                return (range.start, action);
            }
            unsafe {
                SelectObject(dc, fonts.get(dpi, run.heading, flags));
            }
            let mut last = 0;
            for (offset, c) in ed.text[range.clone()].char_indices() {
                let width = measure(
                    dc,
                    &mut self.units,
                    &ed.text[range.start..range.start + offset + c.len_utf8()],
                );
                if x - run.rect.left < (last + width) / 2 {
                    return (range.start + offset, action);
                }
                last = width;
            }
            return (range.end, action);
        }
        (row.end as usize, Action::None)
    }

    pub fn draw(
        &mut self,
        dc: HDC,
        ed: &Editor,
        resources: &mut Paint<'_>,
        params: DrawParams<'_>,
    ) {
        let dpi = params.dpi;
        let offset_x = params.left;
        let offset = params.top - ed.scroll;
        let selection = ed.selection();
        if self.has_images {
            let visible: Vec<_> = self
                .runs
                .iter()
                .filter(|run| {
                    run.span.flags & IMAGE != 0
                        && run.rect.bottom + offset > params.viewport.top
                        && run.rect.top + offset < params.viewport.bottom
                })
                .filter_map(|run| {
                    Some((
                        crate::images::image_path(params.file, &ed.text[run.span.target()])?,
                        run.rect.right - run.rect.left,
                        run.rect.bottom - run.rect.top,
                    ))
                })
                .collect();
            resources.images.finish_view(params.hwnd, &visible);
        } else {
            resources.images.finish_view(params.hwnd, &[]);
        }
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
        }
        for run in &self.runs {
            let mut rect = run.rect;
            rect.left += offset_x;
            rect.right += offset_x;
            rect.top += offset;
            rect.bottom += offset;
            if rect.bottom <= params.clip.top
                || rect.top >= params.clip.bottom
                || rect.right <= params.clip.left
                || rect.left >= params.clip.right
            {
                continue;
            }
            let range = run.span.range();
            let flags = run.span.flags;
            if flags & IMAGE != 0 {
                if !resources.images.draw(
                    dc,
                    params.file,
                    &ed.text[run.span.target()],
                    rect,
                    params.hwnd,
                ) {
                    resources.brushes.fill(dc, rect, params.palette.code);
                    unsafe {
                        FrameRect(dc, &rect, resources.brushes.brush(params.palette.muted));
                    }
                    let label = if range.is_empty() {
                        "Open image"
                    } else {
                        &ed.text[range]
                    };
                    draw_text(
                        dc,
                        resources.fonts.get(dpi, 0, 0),
                        label,
                        rect,
                        params.palette.muted,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                }
                continue;
            }
            let (font, tm_height) = resources.fonts.get_with_height(dc, dpi, run.heading, flags);
            unsafe {
                SelectObject(dc, font);
            }
            if flags & CODE != 0 {
                let previous_brush =
                    unsafe { SelectObject(dc, resources.brushes.brush(params.palette.code)) };
                let previous_pen = unsafe { SelectObject(dc, GetStockObject(NULL_PEN)) };
                let corners = scale(6, dpi);
                unsafe {
                    RoundRect(
                        dc,
                        rect.left,
                        rect.top + 1,
                        rect.right,
                        rect.bottom - 1,
                        corners,
                        corners,
                    );
                    SelectObject(dc, previous_pen);
                    SelectObject(dc, previous_brush);
                }
            }
            if params.focused
                && !selection.is_empty()
                && range.start < selection.end
                && selection.start < range.end
            {
                let left = selection.start.max(range.start);
                let right = selection.end.min(range.end);
                let x1 = rect.left + measure(dc, &mut self.units, &ed.text[range.start..left]);
                let x2 = rect.left + measure(dc, &mut self.units, &ed.text[range.start..right]);
                resources.brushes.fill(
                    dc,
                    RECT {
                        left: x1,
                        right: x2,
                        ..rect
                    },
                    params.palette.selection,
                );
            }
            let center = (rect.top + rect.bottom) / 2;
            if flags & CHECK != 0 {
                let size = scale(12, dpi);
                let square = RECT {
                    left: rect.left + 1,
                    top: center - size / 2,
                    right: rect.left + size + 1,
                    bottom: center - size / 2 + size,
                };
                unsafe {
                    FrameRect(dc, &square, resources.brushes.brush(params.palette.muted));
                }
                if ed.text.as_bytes().get(run.span.dest as usize) != Some(&b' ') {
                    unsafe {
                        let pen = resources.brushes.pen(params.palette.ink);
                        let old = SelectObject(dc, pen);
                        MoveToEx(dc, square.left + size / 5, center, null_mut());
                        LineTo(dc, square.left + size * 2 / 5, center + size / 4);
                        LineTo(dc, square.right - size / 6, square.top + size / 5);
                        SelectObject(dc, old);
                    }
                }
                continue;
            }
            if flags & BULLET != 0 {
                draw_text(
                    dc,
                    resources.fonts.get(dpi, run.heading, 0),
                    "•",
                    rect,
                    params.palette.text,
                    DT_SINGLELINE | DT_VCENTER,
                );
                continue;
            }
            let pad = if flags & CODE != 0 { scale(3, dpi) } else { 0 };
            fill_units(&mut self.units, &ed.text[range]);
            unsafe {
                SetTextColor(
                    dc,
                    if flags & LINK != 0 {
                        params.palette.ink
                    } else {
                        params.palette.text
                    },
                );
                TextOutW(
                    dc,
                    rect.left + pad,
                    center - tm_height / 2,
                    self.units.as_ptr(),
                    self.units.len() as i32,
                );
            }
        }
    }
}

pub enum Action {
    None,
    Check(usize),
    Link(Range<usize>),
    Image(Range<usize>),
}
pub struct Paint<'a> {
    pub fonts: &'a mut Fonts,
    pub brushes: &'a mut Brushes,
    pub images: &'a mut Images,
}
pub struct DrawParams<'a> {
    pub dpi: u32,
    pub left: i32,
    pub top: i32,
    pub clip: RECT,
    pub focused: bool,
    pub palette: Palette,
    pub hwnd: HWND,
    pub viewport: RECT,
    pub file: &'a Path,
}

pub fn draw_text(dc: HDC, font: HFONT, text: &str, mut rect: RECT, color: u32, flags: u32) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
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
    unsafe {
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            units.as_ptr(),
            units.len() as i32,
            &mut rect,
            flags | DT_NOPREFIX,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_is_hidden_from_editor_text() {
        let editor = Editor::new("---\nx: 10\ncolor: #FFF6C2\n---\nBody".to_owned());
        assert_eq!(editor.text, "Body");
        assert_eq!(editor.disk_text(), "---\nx: 10\ncolor: #FFF6C2\n---\nBody");
    }

    #[test]
    fn custom_palette_adapts_contrast() {
        let dark = Palette::custom(rgb(30, 32, 38));
        assert_eq!(dark.paper, rgb(30, 32, 38));
        assert_eq!(dark.text, rgb(239, 240, 243));
        assert_ne!(dark.title, dark.paper);

        let light = Palette::custom(rgb(245, 230, 210));
        assert_eq!(light.paper, rgb(245, 230, 210));
        assert_eq!(light.text, rgb(41, 41, 40));
        assert_ne!(light.title, light.paper);

        let purple = Palette::theme(6);
        assert_eq!(purple.paper, rgb(238, 229, 252));
        assert_eq!(purple.text, rgb(41, 41, 40));

        // Built-in theme colors resolve to exact preset palettes instead of mix_color approximations.
        for id in 0..=6 {
            let preset = Palette::theme(id);
            let resolved = Palette::custom(preset.paper);
            assert_eq!(resolved.title, preset.title);
            assert_eq!(resolved.code, preset.code);
            assert_eq!(resolved.selection, preset.selection);
            assert_eq!(resolved.text, preset.text);
            assert_eq!(resolved.muted, preset.muted);
            assert_eq!(resolved.ink, preset.ink);
        }
    }

    #[test]
    fn update_prefix_preserves_body_and_horizontal_rule() {
        let mut editor = Editor::new(String::new());
        assert!(editor.insert("---\nfoo\n---\nBody"));
        let state = crate::storage::State {
            x: 42,
            y: 84,
            visible: true,
            ..Default::default()
        };
        editor.update_prefix(state);
        assert_eq!(editor.text, "---\nfoo\n---\nBody");
        let saved = editor.disk_text();
        assert_eq!(crate::storage::state_from_text(&saved).unwrap(), state);
        assert!(saved.ends_with("---\n---\nfoo\n---\nBody"));
    }

    #[test]
    fn hitting_rendered_image_targets_alt_text_box_and_raw_mode_clears_image_action() {
        let mut ed = Editor::new("![](.assets/pic.png)\n![cat](.assets/cat.png)\ntail".to_owned());
        ed.select(ed.text.len(), false);
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        assert!(!dc.is_null());
        let mut fonts = Fonts::default();
        let mut images = Images::default();
        let mut layout = Layout::default();

        layout.build(
            dc,
            &ed,
            &mut fonts,
            &mut images,
            LayoutParams {
                dpi: 96,
                width: 300,
                focused: true,
                file: Path::new("note.md"),
            },
        );
        let first_rect = layout.runs[0].rect;
        let second_rect = layout.runs[1].rect;
        let hit = layout.hit(
            dc,
            &ed,
            &mut fonts,
            96,
            (first_rect.left + first_rect.right) / 2,
            (first_rect.top + first_rect.bottom) / 2,
        );
        assert_eq!(hit.0, 2);
        assert!(matches!(hit.1, Action::Image(ref r) if &ed.text[r.clone()] == ".assets/pic.png"));

        let second_hit = layout.hit(
            dc,
            &ed,
            &mut fonts,
            96,
            (second_rect.left + second_rect.right) / 2,
            (second_rect.top + second_rect.bottom) / 2,
        );
        assert_eq!(second_hit.0, 26);
        assert!(
            matches!(second_hit.1, Action::Image(ref r) if &ed.text[r.clone()] == ".assets/cat.png")
        );

        ed.select(second_hit.0, false);
        assert!(ed.insert("s"));
        assert!(ed.text.contains("\n![cats](.assets/cat.png)\n"));

        ed.select(hit.0, false);
        assert!(ed.insert("dog"));
        assert!(ed.text.starts_with("![dog](.assets/pic.png)\n"));

        layout.build(
            dc,
            &ed,
            &mut fonts,
            &mut images,
            LayoutParams {
                dpi: 96,
                width: 300,
                focused: true,
                file: Path::new("note.md"),
            },
        );
        let raw_hit = layout.hit(
            dc,
            &ed,
            &mut fonts,
            96,
            (first_rect.left + first_rect.right) / 2,
            layout.rows[0].y + 4,
        );
        assert!(matches!(raw_hit.1, Action::None));

        unsafe {
            DeleteDC(dc);
        }
    }
}
