use std::{io, ops::Range};

fn name(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.chars().any(char::is_alphanumeric)
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
    .then_some(value)
}

fn split(input: &str) -> impl Iterator<Item = &str> {
    input
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|tag| !tag.is_empty())
}

pub fn parse(input: &str) -> io::Result<Vec<String>> {
    let mut tags = Vec::new();
    for tag in split(input) {
        let tag = name(tag.strip_prefix('#').unwrap_or(tag))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Use letters, numbers, hyphens, or underscores in tags.",
                )
            })?
            .to_lowercase();
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(tags)
}

pub fn label(tags: &[String]) -> String {
    let mut label = String::new();
    for tag in tags {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push('#');
        label.push_str(tag);
    }
    label
}

fn header(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!("Tags: {}", label(tags))
    }
}

fn metadata(line: &str) -> Option<Vec<String>> {
    let prefix = line.get(..5)?;
    if !prefix.eq_ignore_ascii_case("tags:") {
        return None;
    }
    let input = &line[5..];
    if !split(input).all(|tag| tag.starts_with('#')) {
        return None;
    }
    parse(input).ok()
}

pub fn from_text(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().is_some_and(|line| line.trim() == "---") {
        for line in lines {
            if line.trim() == "---" {
                break;
            }
            if line
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("tags:"))
            {
                return parse(&line[5..]).unwrap_or_default();
            }
        }
        return Vec::new();
    }
    text.lines().next().and_then(metadata).unwrap_or_default()
}

pub fn body_start(text: &str) -> usize {
    let bom = usize::from(text.starts_with('\u{feff}')) * 3;
    let content = &text[bom..];
    if content
        .lines()
        .next()
        .is_some_and(|line| line.trim() == "---")
    {
        let mut offset = content.find('\n').map_or(content.len(), |i| i + 1);
        while offset < content.len() {
            let end = content[offset..]
                .find('\n')
                .map_or(content.len(), |i| offset + i + 1);
            if content[offset..end].trim() == "---" {
                return bom + end;
            }
            offset = end;
        }
    }
    let first = content.split_inclusive('\n').next().unwrap_or_default();
    if metadata(first.trim_end_matches(['\r', '\n'])).is_some() {
        bom + first.len()
    } else {
        0
    }
}

pub fn edit(text: &str, tags: &[String]) -> Option<(Range<usize>, String)> {
    let bom = usize::from(text.starts_with('\u{feff}')) * 3;
    let content = &text[bom..];
    if content
        .lines()
        .next()
        .is_some_and(|line| line.trim() == "---")
    {
        let mut offset = content.find('\n').map_or(content.len(), |i| i + 1);
        while offset < content.len() {
            let end = content[offset..]
                .find('\n')
                .map_or(content.len(), |i| offset + i + 1);
            let line = &content[offset..end];
            if line.trim() == "---" {
                break;
            }
            if line.to_ascii_lowercase().starts_with("tags:") {
                let ending = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                let replacement = if tags.is_empty() {
                    String::new()
                } else {
                    format!("tags: {}{}", label(tags), ending)
                };
                return (line != replacement).then_some((bom + offset..bom + end, replacement));
            }
            offset = end;
        }
        if tags.is_empty() {
            return None;
        }
        let ending = if content.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        return Some((
            bom + offset..bom + offset,
            format!("tags: {}{}", label(tags), ending),
        ));
    }
    let content_start = bom;
    let first = content.split_inclusive('\n').next().unwrap_or_default();
    let start = content_start;
    let end = content_start + first.len();
    let line = first.trim_end_matches(['\r', '\n']);
    let ending = if first.ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut replacement = header(tags);
    if metadata(line).is_some() {
        if !tags.is_empty() && first.ends_with('\n') {
            replacement.push_str(ending);
        }
        return (first != replacement).then_some((start..end, replacement));
    }
    if tags.is_empty() {
        return None;
    }
    replacement.push_str(ending);
    Some((start..start, replacement))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_explicit_and_case_insensitive() {
        assert_eq!(
            from_text("\u{feff}Tags: #WORK #work, #urgent-2\r\n# Heading"),
            ["work", "urgent-2"]
        );
        assert!(from_text("Tags: part of the note\n# Heading").is_empty());
        assert!(from_text("# Heading\nTags: #work").is_empty());
        assert!(parse("work, #two words, café").is_ok());
        assert!(parse("work/future").is_err());
        assert_eq!(body_start("Tags: #work\nBody"), 12);
        assert_eq!(body_start("Tags: part of the note\nBody"), 0);
    }

    #[test]
    fn frontmatter_tags_are_read_and_edited() {
        let mut text = "---\r\ntags: #old\r\ncolor: #123456\r\n---\r\n# Heading".to_owned();
        assert_eq!(from_text(&text), ["old"]);
        assert_eq!(body_start(&text), 38);
        let tags = parse("work, #Later").unwrap();
        let (range, value) = edit(&text, &tags).unwrap();
        text.replace_range(range, &value);
        assert_eq!(from_text(&text), ["work", "later"]);
        assert!(text.contains("tags: #work #later\r\n"));
        let (range, value) = edit(&text, &[]).unwrap();
        text.replace_range(range, &value);
        assert!(!text.contains("tags:"));
    }

    #[test]
    fn editing_preserves_the_body_bom_and_line_endings() {
        let tags = parse("work, #Later, WORK").unwrap();
        let mut text = "\u{feff}Tags: #old\r\n\r\n# Heading\r\nText".to_owned();
        let (range, value) = edit(&text, &tags).unwrap();
        text.replace_range(range, &value);
        assert_eq!(text, "\u{feff}Tags: #work #later\r\n\r\n# Heading\r\nText");
        assert!(edit(&text, &tags).is_none());
        let (range, value) = edit(&text, &[]).unwrap();
        text.replace_range(range, &value);
        assert_eq!(text, "\u{feff}\r\n# Heading\r\nText");
        let (range, value) = edit("Tags: regular text", &tags).unwrap();
        assert_eq!((range, value.as_str()), (0..0, "Tags: #work #later\n"));
    }
}
