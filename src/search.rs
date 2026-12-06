use crate::tags;
use std::ops::Range;

/// Parsed user search query containing normalized positive terms/phrases and exclusions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub raw_trimmed: String,
    pub positives: Vec<String>,
    pub exclusions: Vec<String>,
}

impl SearchQuery {
    pub fn is_active(&self) -> bool {
        !self.raw_trimmed.is_empty()
    }

    pub fn has_positives(&self) -> bool {
        !self.positives.is_empty()
    }
}

/// Extracted snippet window around the earliest body match, ready for line wrapping and painting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodySnippet {
    pub text: String,
    pub highlights: Vec<Range<usize>>,
    pub total_matches: usize,
}

pub fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn push_folded_char(ch: char, out: &mut String, mut on_char: impl FnMut()) {
    if ch == '\u{FEFF}' || is_combining_mark(ch) {
        return;
    }
    if ch.is_ascii() {
        let folded = ch.to_ascii_lowercase();
        out.push(folded);
        on_char();
        return;
    }
    if let Some(mapped) = fold_special_str(ch) {
        for fc in mapped.chars() {
            out.push(fc);
            on_char();
        }
        return;
    }
    if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
        if let Some(ascii) = char::from_u32(ch as u32 - 0xFF01 + 0x21) {
            out.push(ascii.to_ascii_lowercase());
            on_char();
            return;
        }
    }
    for lc in ch.to_lowercase() {
        if !is_combining_mark(lc) {
            out.push(lc);
            on_char();
        }
    }
}

fn fold_special_str(ch: char) -> Option<&'static str> {
    let s = match ch {
        // Latin-1 Supplement
        'À'..='Å' | 'à'..='å' => "a",
        'Æ' | 'æ' => "ae",
        'Ç' | 'ç' => "c",
        'È'..='Ë' | 'è'..='ë' => "e",
        'Ì'..='Ï' | 'ì'..='ï' => "i",
        'Ð' | 'ð' => "d",
        'Ñ' | 'ñ' => "n",
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' => "o",
        'Ù'..='Ü' | 'ù'..='ü' => "u",
        'Ý' | 'ý' | 'ÿ' => "y",
        'Þ' | 'þ' => "th",
        'ß' | 'ẞ' => "ss",

        // Latin Extended-A
        'Ā'..='ą' => "a",
        'Ć'..='č' => "c",
        'Ď'..='đ' => "d",
        'Ē'..='ě' => "e",
        'Ĝ'..='ģ' => "g",
        'Ĥ'..='ħ' => "h",
        'Ĩ'..='ı' => "i",
        'Ĳ' | 'ĳ' => "ij",
        'Ĵ' | 'ĵ' => "j",
        'Ķ'..='ĸ' => "k",
        'Ĺ'..='ł' => "l",
        'Ń'..='ŉ' => "n",
        'Ō'..='ő' => "o",
        'Œ' | 'œ' => "oe",
        'Ŕ'..='ř' => "r",
        'Ś'..='š' | 'ſ' => "s",
        'Ţ'..='ŧ' => "t",
        'Ũ'..='ų' => "u",
        'Ŵ' | 'ŵ' => "w",
        'Ŷ'..='Ÿ' => "y",
        'Ź'..='ž' => "z",

        // Latin Extended-B common accented & ligature forms
        'Ơ' | 'ơ' => "o",
        'Ư' | 'ư' => "u",
        'Ǆ'..='ǆ' | 'Ǳ'..='ǳ' => "dz",
        'Ǉ'..='ǉ' => "lj",
        'Ǌ'..='ǌ' => "nj",
        'Ǎ' | 'ǎ' | 'Ǟ'..='ǡ' | 'Ǻ' | 'ǻ' | 'Ȁ'..='ȃ' | 'Ȧ' | 'ȧ' => "a",
        'Ǐ' | 'ǐ' | 'Ȉ'..='ȋ' => "i",
        'Ǒ' | 'ǒ' | 'Ǫ'..='ǭ' | 'Ǿ' | 'ǿ' | 'Ȍ'..='ȏ' | 'Ȫ'..='ȱ' => "o",
        'Ǔ' | 'ǔ' | 'Ǖ'..='ǜ' | 'Ȕ'..='ȗ' => "u",
        'Ǣ' | 'ǣ' | 'Ǽ' | 'ǽ' => "ae",
        'Ǥ' | 'ǥ' | 'Ǧ' | 'ǧ' => "g",
        'Ǩ' | 'ǩ' => "k",
        'Ǯ' | 'ǯ' => "z",
        'ǰ' => "j",
        'Ȅ'..='ȇ' | 'Ȩ' | 'ȩ' => "e",
        'Ȑ'..='ȓ' => "r",
        'Ș' | 'ș' => "s",
        'Ț' | 'ț' => "t",
        'Ȟ' | 'ȟ' => "h",
        'Ȳ' | 'ȳ' => "y",

        // Latin Extended Additional
        '\u{1E00}'..='\u{1E01}' | '\u{1E9A}' | '\u{1EA0}'..='\u{1EB7}' => "a",
        '\u{1E02}'..='\u{1E07}' => "b",
        '\u{1E08}'..='\u{1E09}' => "c",
        '\u{1E0A}'..='\u{1E13}' | '\u{1E9F}' => "d",
        '\u{1E14}'..='\u{1E1D}' | '\u{1EB8}'..='\u{1EC7}' => "e",
        '\u{1E1E}'..='\u{1E1F}' => "f",
        '\u{1E20}'..='\u{1E21}' => "g",
        '\u{1E22}'..='\u{1E2B}' | '\u{1E96}' => "h",
        '\u{1E2C}'..='\u{1E2F}' | '\u{1EC8}'..='\u{1ECB}' => "i",
        '\u{1E30}'..='\u{1E35}' => "k",
        '\u{1E36}'..='\u{1E3D}' => "l",
        '\u{1E3E}'..='\u{1E43}' => "m",
        '\u{1E44}'..='\u{1E4B}' => "n",
        '\u{1E4C}'..='\u{1E53}' | '\u{1ECC}'..='\u{1EE3}' => "o",
        '\u{1E54}'..='\u{1E57}' => "p",
        '\u{1E58}'..='\u{1E5F}' => "r",
        '\u{1E60}'..='\u{1E69}' | '\u{1E9B}'..='\u{1E9D}' => "s",
        '\u{1E6A}'..='\u{1E71}' | '\u{1E97}' => "t",
        '\u{1E72}'..='\u{1E7B}' | '\u{1EE4}'..='\u{1EF1}' => "u",
        '\u{1E7C}'..='\u{1E7F}' | '\u{1EFC}'..='\u{1EFD}' => "v",
        '\u{1E80}'..='\u{1E89}' | '\u{1E98}' => "w",
        '\u{1E8A}'..='\u{1E8D}' => "x",
        '\u{1E8E}'..='\u{1E8F}' | '\u{1E99}' | '\u{1EF2}'..='\u{1EF9}' | '\u{1EFE}'..='\u{1EFF}' => {
            "y"
        }
        '\u{1E90}'..='\u{1E95}' => "z",
        '\u{1EFA}'..='\u{1EFB}' => "ll",

        // Typographic ligatures
        'ﬀ' => "ff",
        'ﬁ' => "fi",
        'ﬂ' => "fl",
        'ﬃ' => "ffi",
        'ﬄ' => "ffl",
        'ﬅ' | 'ﬆ' => "st",

        // Greek accented & final sigma
        'Ά' | 'ά' => "α",
        'Έ' | 'έ' => "ε",
        'Ή' | 'ή' => "η",
        'Ί' | 'Ϊ' | 'ί' | 'ϊ' | 'ΐ' => "ι",
        'Ό' | 'ό' => "ο",
        'Ύ' | 'Ϋ' | 'ύ' | 'ϋ' | 'ΰ' => "υ",
        'Ώ' | 'ώ' => "ω",
        'ς' => "σ",

        // Cyrillic common diacritics
        'Ѐ' | 'ѐ' | 'Ё' | 'ё' => "е",
        'Й' | 'й' => "и",
        'Ї' | 'ї' | 'І' | 'і' => "и",
        'Ў' | 'ў' => "у",
        _ => return None,
    };
    Some(s)
}

/// Normalize text by folding case, accents, and ligatures and collapsing whitespace.
/// When `trim` is true, leading and trailing whitespace are omitted.
pub fn fold_text(input: &str, trim: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    let mut pending_space_at_start = true;
    for ch in input.chars() {
        if ch == '\0' || ch == '\u{FEFF}' || is_combining_mark(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space {
            if !trim || !pending_space_at_start {
                out.push(' ');
            }
            pending_space = false;
        }
        pending_space_at_start = false;
        push_folded_char(ch, &mut out, || {});
    }
    if !trim && pending_space {
        out.push(' ');
    }
    out
}

/// Normalize `input` while recording a mapping from each folded char index to its original UTF-8 byte offset.
pub fn fold_with_map(input: &str, trim: bool) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    let mut pending_space = false;
    let mut pending_space_byte = 0usize;
    let mut at_start = true;

    for (byte_idx, ch) in input.char_indices() {
        if ch == '\0' || ch == '\u{FEFF}' || is_combining_mark(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !pending_space {
                pending_space = true;
                pending_space_byte = byte_idx;
            }
            continue;
        }
        if pending_space {
            if !trim || !at_start {
                out.push(' ');
                map.push(pending_space_byte);
            }
            pending_space = false;
        }
        at_start = false;
        push_folded_char(ch, &mut out, || map.push(byte_idx));
    }
    if !trim && pending_space {
        out.push(' ');
        map.push(pending_space_byte);
    }
    (out, map)
}

fn image_destination(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let label = start + text[start..end].find("](")?;
    let from = label + 2;
    let tail = &text[from..end];
    if let Some(tail) = tail.strip_prefix('<') {
        let close = from + 1 + tail.find(">)")?;
        return (close > from + 1).then_some((label, close + 2));
    }
    let mut depth = 0usize;
    for (offset, c) in tail.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                return (offset != 0).then_some((label, from + offset + 1));
            }
            ')' => depth -= 1,
            _ => (),
        }
    }
    None
}

fn is_escaped_at(bytes: &[u8], pos: usize) -> bool {
    let mut slashes = 0usize;
    let mut idx = pos;
    while idx > 0 && bytes[idx - 1] == b'\\' {
        slashes += 1;
        idx -= 1;
    }
    slashes % 2 == 1
}

/// Extract searchable body text from raw markdown note text:
/// skips frontmatter / leading `Tags:` line, replaces `![alt](url)` with `alt`,
/// and collapses whitespace/newlines to single spaces while preserving original case/accents/ligatures.
pub fn extract_searchable_body(raw_text: &str) -> String {
    let start = tags::body_start(raw_text);
    let body = raw_text.get(start..).unwrap_or("");
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut pending_space = false;

    let mut pos = 0usize;
    while pos < body.len() {
        let line_end = body[pos..].find('\n').map_or(body.len(), |i| pos + i);
        let mut cur = pos;
        while cur < line_end {
            let rest = &body[cur..line_end];
            if rest.starts_with("![") && !is_escaped_at(bytes, cur) {
                if let Some((alt_end, img_end)) = image_destination(body, cur + 2, line_end) {
                    push_collapsed(&body[cur + 2..alt_end], &mut out, &mut pending_space);
                    cur = img_end;
                    continue;
                }
            }
            let ch = rest.chars().next().unwrap();
            if ch == '\u{FEFF}' {
                cur += ch.len_utf8();
                continue;
            }
            if ch.is_whitespace() {
                pending_space = !out.is_empty();
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(ch);
            }
            cur += ch.len_utf8();
        }
        if line_end < body.len() {
            pending_space = !out.is_empty();
            pos = line_end + 1;
        } else {
            break;
        }
    }
    out
}

fn push_collapsed(slice: &str, out: &mut String, pending_space: &mut bool) {
    for ch in slice.chars() {
        if ch == '\u{FEFF}' {
            continue;
        }
        if ch.is_whitespace() {
            *pending_space = !out.is_empty();
        } else {
            if *pending_space {
                out.push(' ');
                *pending_space = false;
            }
            out.push(ch);
        }
    }
}

/// Build the single normalized search string (`folded_title + '\0' + folded_body`) stored on `NoteEntry`.
pub fn build_folded_entry(title: &str, raw_text: &str) -> String {
    let folded_title = fold_text(title, true);
    let display_body = extract_searchable_body(raw_text);
    let folded_body = fold_text(&display_body, true);
    let mut combined = String::with_capacity(folded_title.len() + 1 + folded_body.len());
    combined.push_str(&folded_title);
    combined.push('\0');
    combined.push_str(&folded_body);
    combined
}

/// Build normalized search string directly from already-extracted display body text (helpful for tests).
pub fn build_folded_from_parts(title: &str, body: &str) -> String {
    let folded_title = fold_text(title, true);
    let folded_body = fold_text(body, true);
    let mut combined = String::with_capacity(folded_title.len() + 1 + folded_body.len());
    combined.push_str(&folded_title);
    combined.push('\0');
    combined.push_str(&folded_body);
    combined
}

pub fn split_folded(folded: &str) -> (&str, &str) {
    folded.split_once('\0').unwrap_or((folded, ""))
}

pub fn parse_query(raw: &str) -> SearchQuery {
    let raw_trimmed = raw.trim().to_owned();
    let mut positives = Vec::new();
    let mut exclusions = Vec::new();
    let mut pos = 0usize;

    let push_unique = |vec: &mut Vec<String>, term: String| {
        if !term.is_empty() && !vec.contains(&term) {
            vec.push(term);
        }
    };

    while pos < raw.len() {
        while let Some(ch) = raw[pos..].chars().next() {
            if ch.is_whitespace() {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if pos >= raw.len() {
            break;
        }
        let rest = &raw[pos..];
        if let Some(after_quote) = rest.strip_prefix('"') {
            let end_rel = after_quote.find('"');
            let inner = match end_rel {
                Some(i) => {
                    pos += 1 + i + 1;
                    &after_quote[..i]
                }
                None => {
                    pos = raw.len();
                    after_quote
                }
            };
            let folded = fold_text(inner, false);
            if !folded.trim().is_empty() {
                push_unique(&mut positives, folded);
            }
            continue;
        }
        if let Some(after_excl_quote) = rest.strip_prefix("-\"") {
            let end_rel = after_excl_quote.find('"');
            let inner = match end_rel {
                Some(i) => {
                    pos += 2 + i + 1;
                    &after_excl_quote[..i]
                }
                None => {
                    pos = raw.len();
                    after_excl_quote
                }
            };
            let folded = fold_text(inner, false);
            if !folded.trim().is_empty() && folded.chars().count() >= 2 {
                push_unique(&mut exclusions, folded);
            }
            continue;
        }

        let token_len = rest
            .find(char::is_whitespace)
            .unwrap_or(rest.len());
        let token = &rest[..token_len];
        pos += token_len;

        if token == "-" {
            push_unique(&mut positives, "-".to_owned());
        } else if let Some(after_minus) = token.strip_prefix('-') {
            let folded = fold_text(after_minus, true);
            if folded.chars().count() >= 2 {
                push_unique(&mut exclusions, folded);
            }
        } else {
            let folded = fold_text(token, true);
            push_unique(&mut positives, folded);
        }
    }

    SearchQuery {
        raw_trimmed,
        positives,
        exclusions,
    }
}

pub fn matches_note(folded: &str, query: &SearchQuery) -> bool {
    if query.exclusions.iter().any(|term| folded.contains(term)) {
        return false;
    }
    query.positives.iter().all(|term| folded.contains(term))
}

pub fn has_body_match(folded: &str, query: &SearchQuery) -> bool {
    if query.positives.is_empty() {
        return false;
    }
    let (_, body) = split_folded(folded);
    query.positives.iter().any(|term| body.contains(term))
}

/// Convert folded byte ranges `[b_start, b_end)` into coalesced original byte ranges using `map`.
fn map_folded_byte_ranges(
    orig: &str,
    folded: &str,
    map: &[usize],
    mut folded_byte_ranges: Vec<Range<usize>>,
) -> (Vec<Range<usize>>, usize) {
    if folded_byte_ranges.is_empty() || map.is_empty() {
        return (Vec::new(), 0);
    }
    folded_byte_ranges.sort_unstable_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut coalesced: Vec<Range<usize>> = Vec::with_capacity(folded_byte_ranges.len());
    for range in folded_byte_ranges {
        if let Some(last) = coalesced.last_mut() {
            if range.start < last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        coalesced.push(range);
    }
    let total_matches = coalesced.len();

    // Collect every folded byte offset we need to resolve to a char index in one O(N) pass.
    let mut points: Vec<usize> = Vec::with_capacity(coalesced.len() * 2);
    for r in &coalesced {
        points.push(r.start);
        points.push(r.end);
    }
    points.sort_unstable();
    points.dedup();

    let mut char_indices_at_points = Vec::with_capacity(points.len());
    let mut pt_idx = 0usize;
    let mut char_idx = 0usize;
    for (b_idx, _) in folded.char_indices() {
        while pt_idx < points.len() && points[pt_idx] == b_idx {
            char_indices_at_points.push((points[pt_idx], char_idx));
            pt_idx += 1;
        }
        char_idx += 1;
    }
    while pt_idx < points.len() {
        char_indices_at_points.push((points[pt_idx], char_idx));
        pt_idx += 1;
    }

    let lookup_char = |byte_pos: usize| -> usize {
        let i = char_indices_at_points
            .binary_search_by_key(&byte_pos, |&(b, _)| b)
            .unwrap_or_else(|i| i.min(char_indices_at_points.len().saturating_sub(1)));
        char_indices_at_points[i].1
    };

    let mut orig_ranges: Vec<Range<usize>> = Vec::with_capacity(coalesced.len());
    for r in coalesced {
        let c_start = lookup_char(r.start);
        let c_end = lookup_char(r.end);
        if c_start >= c_end || c_end > map.len() {
            continue;
        }
        let orig_start = map[c_start];
        let last_orig_start = map[c_end - 1];
        let char_len = orig[last_orig_start..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        let mut orig_end = (last_orig_start + char_len).min(orig.len());
        while let Some(next_ch) = orig[orig_end..].chars().next() {
            if is_combining_mark(next_ch) {
                orig_end += next_ch.len_utf8();
            } else {
                break;
            }
        }
        if let Some(last) = orig_ranges.last_mut() {
            if orig_start <= last.end {
                last.end = last.end.max(orig_end);
                continue;
            }
        }
        orig_ranges.push(orig_start..orig_end);
    }

    (orig_ranges, total_matches)
}

/// Find coalesced original byte highlight ranges in `orig` for all positive terms in `query`.
pub fn find_orig_highlights(orig: &str, query: &SearchQuery) -> (Vec<Range<usize>>, usize) {
    if orig.is_empty() || query.positives.is_empty() {
        return (Vec::new(), 0);
    }
    let (folded, map) = fold_with_map(orig, true);
    let mut folded_ranges = Vec::new();
    for term in &query.positives {
        for (start, _) in folded.match_indices(term) {
            folded_ranges.push(start..start + term.len());
        }
    }
    map_folded_byte_ranges(orig, &folded, &map, folded_ranges)
}

/// Return a short window from `folded_body` around the earliest body match for fast layout height estimation.
pub fn folded_body_snippet_window(folded: &str, query: &SearchQuery) -> Option<String> {
    if query.positives.is_empty() {
        return None;
    }
    let (_, body) = split_folded(folded);
    let earliest = query
        .positives
        .iter()
        .filter_map(|term| body.find(term).map(|start| start..start + term.len()))
        .min_by_key(|r| (r.start, r.end))?;

    let max_window = 280usize;
    if body.len() <= max_window {
        return Some(body.to_owned());
    }
    let mut start = earliest.start.saturating_sub(65);
    while start > 0 && !body.is_char_boundary(start) {
        start -= 1;
    }
    if start > 0 {
        if let Some(ws) = body[start..earliest.start].find(' ') {
            start += ws + 1;
        }
    }
    let mut end = (start + max_window).min(body.len());
    while end < body.len() && !body.is_char_boundary(end) {
        end += 1;
    }
    let mut out = String::new();
    if start > 0 {
        out.push_str("\u{2026} ");
    }
    out.push_str(&body[start..end]);
    if end < body.len() {
        out.push('\u{2026}');
    }
    Some(out)
}

/// Compute a 2-3 line snippet window around the earliest body hit in `display_body`,
/// using `measure` to balance context before/after the hit within `avail_w * max_lines`.
pub fn build_body_snippet(
    display_body: &str,
    query: &SearchQuery,
    avail_w: i32,
    max_lines: usize,
    mut measure: impl FnMut(&str) -> i32,
) -> Option<BodySnippet> {
    if display_body.is_empty() || query.positives.is_empty() || max_lines == 0 {
        return None;
    }
    let (highlights, total_matches) = find_orig_highlights(display_body, query);
    let earliest = highlights.first()?.clone();

    if avail_w <= 0 {
        return Some(BodySnippet {
            text: display_body.to_owned(),
            highlights,
            total_matches,
        });
    }

    // Check if the entire body fits cleanly within max_lines without any truncation.
    if fits_within_lines(display_body, avail_w, max_lines, &mut measure) {
        return Some(BodySnippet {
            text: display_body.to_owned(),
            highlights,
            total_matches,
        });
    }

    // Check if starting from 0 keeps `earliest.end` inside the first `max_lines - 1` lines
    // (or safely before truncation on single-line mode).
    let start_from_zero_ok = if max_lines >= 2 {
        let prefix_budget = max_lines - 1;
        if let Some(prefix_end) = line_budget_end(display_body, avail_w, prefix_budget, &mut measure) {
            earliest.end <= prefix_end
        } else {
            true
        }
    } else {
        let ell_w = measure("\u{2026}");
        measure(&display_body[..earliest.end]) <= (avail_w - ell_w).max(1)
    };

    let (start, prefix_str) = if start_from_zero_ok {
        (0usize, "")
    } else {
        let hit_w = measure(&display_body[earliest.start..earliest.end]);
        let tail_sample = slice_chars_cap(&display_body[earliest.end..], 240);
        let tail_w = measure(tail_sample);
        let desired_total = avail_w * max_lines as i32;
        let ell_prefix_w = measure("\u{2026} ");

        // Aim for ~1 line of context before the hit, expanding backwards if the note ends soon after the hit.
        let base_prefix = (avail_w * 9 / 10).max(avail_w / 2);
        let prefix_budget = if hit_w >= avail_w * 2 {
            (avail_w / 4).max(0)
        } else {
            let expanded = desired_total - hit_w - tail_w - ell_prefix_w - avail_w / 6;
            expanded.max(base_prefix).min(avail_w * 2)
        };

        let chosen = choose_snippet_start(display_body, earliest.start, prefix_budget, &mut measure);
        if chosen == 0 {
            (0usize, "")
        } else {
            let at_word_start = display_body[..chosen]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
            (chosen, if at_word_start { "\u{2026} " } else { "\u{2026}" })
        }
    };

    // Cap the tail slice so we don't wrap megabytes at paint time; 3 lines at most ~600 chars + hit.
    let tail_limit = slice_chars_cap(&display_body[start..], 600)
        .len()
        .max(earliest.end.saturating_sub(start));
    let window_end = start + tail_limit;
    let body_slice = &display_body[start..window_end];
    let has_more_after = window_end < display_body.len();

    // Plan exact wrapped lines with trailing `…` if the text overflows `max_lines` or `has_more_after`.
    let (final_text, kept_body_len) = fit_snippet_lines(
        prefix_str,
        body_slice,
        has_more_after,
        avail_w,
        max_lines,
        &mut measure,
    );

    let visible_body_end = start + kept_body_len;
    let prefix_len = prefix_str.len();
    let mut mapped_highlights = Vec::new();
    for h in highlights {
        if h.end <= start || h.start >= visible_body_end {
            continue;
        }
        let s = h.start.max(start) - start + prefix_len;
        let e = h.end.min(visible_body_end) - start + prefix_len;
        if s < e && e <= final_text.len() {
            mapped_highlights.push(s..e);
        }
    }

    Some(BodySnippet {
        text: final_text,
        highlights: mapped_highlights,
        total_matches,
    })
}

fn slice_chars_cap(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn choose_snippet_start(
    text: &str,
    hit_start: usize,
    prefix_budget: i32,
    measure: &mut impl FnMut(&str) -> i32,
) -> usize {
    if hit_start == 0 || prefix_budget <= 0 {
        return hit_start;
    }
    let before = &text[..hit_start];
    if measure(before) <= prefix_budget {
        return 0;
    }
    // Collect candidate word starts (index 0 plus every index immediately after whitespace).
    let mut candidates = Vec::new();
    candidates.push(0usize);
    let mut prev_ws = false;
    for (idx, ch) in before.char_indices() {
        if prev_ws && !ch.is_whitespace() {
            candidates.push(idx);
        }
        prev_ws = ch.is_whitespace();
    }
    let mut best = None;
    for &cand in candidates.iter().rev() {
        let w = measure(&before[cand..]);
        if w <= prefix_budget {
            best = Some(cand);
        } else {
            break;
        }
    }
    if let Some(cand) = best {
        if cand < hit_start {
            return cand;
        }
    }
    // Fallback for giant unbroken token: step back char-by-char within budget.
    let mut chosen = hit_start;
    for (idx, _) in before.char_indices().rev() {
        if measure(&before[idx..]) <= prefix_budget {
            chosen = idx;
        } else {
            break;
        }
    }
    chosen
}

fn fits_within_lines(
    text: &str,
    avail_w: i32,
    max_lines: usize,
    measure: &mut impl FnMut(&str) -> i32,
) -> bool {
    let mut rest = text.trim();
    for _ in 0..max_lines {
        if rest.is_empty() {
            return true;
        }
        let (_, next_rest) = consume_line(rest, avail_w, measure);
        rest = next_rest;
    }
    rest.is_empty()
}

fn line_budget_end(
    text: &str,
    avail_w: i32,
    lines: usize,
    measure: &mut impl FnMut(&str) -> i32,
) -> Option<usize> {
    let base = text.as_ptr() as usize;
    let mut rest = text.trim_start();
    for _ in 0..lines {
        if rest.is_empty() {
            return None;
        }
        let (_, next_rest) = consume_line(rest, avail_w, measure);
        rest = next_rest;
    }
    if rest.is_empty() {
        None
    } else {
        Some(rest.as_ptr() as usize - base)
    }
}

fn fit_word_prefix_bytes(
    word: &str,
    avail_w: i32,
    measure: &mut impl FnMut(&str) -> i32,
) -> usize {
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

fn consume_line<'a>(
    rest: &'a str,
    avail_w: i32,
    measure: &mut impl FnMut(&str) -> i32,
) -> (&'a str, &'a str) {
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
        let limit = fit_word_prefix_bytes(&rest[..first_word_end], avail_w, measure);
        if limit == 0 {
            return (rest, "");
        }
        line_end = limit;
        split_idx = limit;
    }
    (&rest[..line_end], rest[split_idx..].trim_start())
}

fn fit_snippet_lines(
    prefix_str: &str,
    body_slice: &str,
    has_more_after: bool,
    avail_w: i32,
    max_lines: usize,
    measure: &mut impl FnMut(&str) -> i32,
) -> (String, usize) {
    let mut full = String::with_capacity(prefix_str.len() + body_slice.len());
    full.push_str(prefix_str);
    full.push_str(body_slice);
    let base = full.as_ptr() as usize;

    let mut rest = full.as_str();
    let mut lines_used = 0usize;
    while !rest.is_empty() && lines_used + 1 < max_lines {
        let (_line, next_rest) = consume_line(rest, avail_w, measure);
        rest = next_rest;
        lines_used += 1;
    }
    if rest.is_empty() && !has_more_after {
        return (full, body_slice.len());
    }
    if rest.is_empty() {
        // Fits on < max_lines, yet `has_more_after` was true (only if > 600 chars, impossible here).
        full.push('\u{2026}');
        return (full, body_slice.len());
    }
    let rest_offset = rest.as_ptr() as usize - base;
    if !has_more_after && measure(rest) <= avail_w {
        return (full, body_slice.len());
    }

    // Last line overflows or body continues past window: fit up to `avail_w - measure("…")` and append `…`.
    let ell_w = measure("\u{2026}");
    let last_avail = (avail_w - ell_w - 2).max(1);
    let (fitted, _) = consume_line(rest, last_avail, measure);
    let end_byte = rest_offset + fitted.len();
    let kept_body_len = end_byte.saturating_sub(prefix_str.len()).min(body_slice.len());
    let mut out = full[..end_byte].to_owned();
    out.push('\u{2026}');
    (out, kept_body_len)
}

pub fn plan_snippet_line_ranges(
    text: &str,
    avail_w: i32,
    max_lines: usize,
    mut measure: impl FnMut(&str) -> i32,
) -> Vec<Range<usize>> {
    if text.is_empty() || max_lines == 0 || avail_w <= 0 {
        return Vec::new();
    }
    let base = text.as_ptr() as usize;
    let mut rest = text;
    let mut lines = Vec::new();
    for line_idx in 0..max_lines {
        if rest.is_empty() {
            break;
        }
        let line_start = rest.as_ptr() as usize - base;
        if line_idx + 1 == max_lines {
            lines.push(line_start..text.len());
            break;
        }
        let (line, next_rest) = consume_line(rest, avail_w, &mut measure);
        lines.push(line_start..line_start + line.len());
        rest = next_rest;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_normalizes_case_accents_ligatures_and_whitespace() {
        assert_eq!(fold_text("Café  RÉSUMÉ\n\tNaïve", true), "cafe resume naive");
        assert_eq!(fold_text("Straße ẞ", true), "strasse ss");
        assert_eq!(fold_text("ﬁle ﬂow ﬀ ﬃ ﬄ ﬅ ﬆ æ œ", true), "file flow ff ffi ffl st st ae oe");
        assert_eq!(fold_text("Phở   Đà  Nẵng", true), "pho da nang");
        assert_eq!(fold_text("  graph\r\n\r\ngreat  ", true), "graph great");
        assert_eq!(fold_text("e\u{0301}clair", true), "eclair");
    }

    #[test]
    fn fold_with_map_preserves_whole_ligature_and_combining_marks() {
        let orig = "Straße";
        let (folded, map) = fold_with_map(orig, true);
        assert_eq!(folded, "strasse");
        assert_eq!(map, vec![0, 1, 2, 3, 4, 4, 6]);
        let (ranges, count) = find_orig_highlights(orig, &parse_query("stras"));
        assert_eq!(count, 1);
        assert_eq!(ranges, vec![0..6]);
        assert_eq!(&orig[ranges[0].clone()], "Straß");

        let decomposed = "Cafe\u{0301} au lait";
        let (ranges, _) = find_orig_highlights(decomposed, &parse_query("cafe"));
        assert_eq!(ranges, vec![0..6]);
        assert_eq!(&decomposed[ranges[0].clone()], "Cafe\u{0301}");

        let lig = "ﬁle";
        let (ranges, _) = find_orig_highlights(lig, &parse_query("il"));
        assert_eq!(ranges, vec![0..4]);
        assert_eq!(&lig[ranges[0].clone()], "ﬁl");
    }

    #[test]
    fn searchable_body_excludes_frontmatter_tags_and_image_urls() {
        let note = "\u{feff}---\nx: 10\nopacity: 80\ntags: #secret\n---\n\n# Graph Plan\n\nSee ![fluffy cat](.assets/image-99.png) and ![](.assets/blank.png)\nnext line.";
        let body = extract_searchable_body(note);
        assert_eq!(body, "# Graph Plan See fluffy cat and next line.");
        let folded = build_folded_from_parts("My Note", &body);
        assert!(folded.contains("fluffy cat"));
        assert!(!folded.contains("image-99"));
        assert!(!folded.contains(".assets"));
        assert!(!folded.contains("opacity"));
        assert!(!folded.contains("secret"));

        let tags_line_note = "Tags: #work #urgent\nActual body";
        assert_eq!(extract_searchable_body(tags_line_note), "Actual body");
    }

    #[test]
    fn query_parser_handles_plain_phrases_unclosed_quotes_and_exclusions() {
        assert_eq!(
            parse_query("graph great"),
            SearchQuery {
                raw_trimmed: "graph great".to_owned(),
                positives: vec!["graph".to_owned(), "great".to_owned()],
                exclusions: Vec::new(),
            }
        );
        assert_eq!(
            parse_query("\"quoted phrase\" \"unclosed tail"),
            SearchQuery {
                raw_trimmed: "\"quoted phrase\" \"unclosed tail".to_owned(),
                positives: vec!["quoted phrase".to_owned(), "unclosed tail".to_owned()],
                exclusions: Vec::new(),
            }
        );
        assert_eq!(
            parse_query("- -a -ab well-known"),
            SearchQuery {
                raw_trimmed: "- -a -ab well-known".to_owned(),
                positives: vec!["-".to_owned(), "well-known".to_owned()],
                exclusions: vec!["ab".to_owned()],
            }
        );

        let excl_only = parse_query("-draft");
        assert!(excl_only.is_active());
        assert!(!excl_only.has_positives());
        assert!(matches_note(&build_folded_from_parts("Title", "Final post"), &excl_only));
        assert!(!matches_note(&build_folded_from_parts("Draft", "Final post"), &excl_only));
    }

    #[test]
    fn phrase_does_not_match_across_title_body_boundary() {
        let folded = build_folded_from_parts("Graph", "great ideas");
        assert!(matches_note(&folded, &parse_query("graph great")));
        assert!(!matches_note(&folded, &parse_query("\"graph great\"")));
    }

    #[test]
    fn body_snippet_truncates_and_adds_ellipses_around_earliest_hit() {
        let fixed_w = |s: &str| s.chars().count() as i32 * 8;
        let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon";
        let q = parse_query("kappa");
        let snippet = build_body_snippet(long, &q, 160, 3, fixed_w).unwrap();
        assert_eq!(snippet.total_matches, 1);
        assert!(snippet.text.starts_with('\u{2026}'));
        assert!(snippet.text.ends_with('\u{2026}'));
        assert_eq!(&snippet.text[snippet.highlights[0].clone()], "kappa");

        let short = "alpha kappa gamma";
        let short_snip = build_body_snippet(short, &q, 200, 3, fixed_w).unwrap();
        assert_eq!(short_snip.text, "alpha kappa gamma");
        assert_eq!(&short_snip.text[short_snip.highlights[0].clone()], "kappa");
    }
}
