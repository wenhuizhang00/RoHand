//! What the person types: image files named in a message (dragged into the terminal, quoted, or typed) become images
//! the model sees with the message.

use std::path::{Path, PathBuf};

use crate::providers::{Part, data_url_of};

const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

fn is_image_name(raw: &str) -> bool {
    raw.rsplit_once('.').is_some_and(|(_, ext)| EXTENSIONS.contains(&ext.to_lowercase().as_str()))
}

/// The file *raw* names, relative to *cwd* unless absolute. A screenshot name typed with a plain space before AM/PM
/// also finds the file macOS wrote with a narrow no-break space there, and the other way round.
pub fn existing(raw: &str, cwd: &Path) -> Option<PathBuf> {
    let expanded = match raw.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(raw)),
        None => PathBuf::from(raw),
    };
    let path = if expanded.is_absolute() { expanded } else { cwd.join(expanded) };
    if path.is_file() {
        return Some(path);
    }
    let text = path.to_string_lossy().to_string();
    for (a, b) in [(" ", "\u{202f}"), ("\u{202f}", " ")] {
        for marker in ["AM.", "PM."] {
            if let Some(i) = text.rfind(&format!("{a}{marker}")) {
                let other = format!("{}{b}{}", &text[..i], &text[i + a.len()..]);
                let p = PathBuf::from(other);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// The image paths a message names: in quotes, or unquoted up to the first unescaped space.
fn candidates(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c == '\'' || c == '"')
            && let Some(end) = chars[i + 1..].iter().position(|&x| x == c)
        {
            let inner: String = chars[i + 1..i + 1 + end].iter().collect();
            if is_image_name(&inner) {
                out.push((inner, false));
            }
            i += end + 2;
            continue;
        }
        if c.is_whitespace() && c != '\u{a0}' && c != '\u{202f}' {
            i += 1;
            continue;
        }
        let mut word = String::new();
        while i < chars.len() {
            let ch = chars[i];
            if ch == '\\' && i + 1 < chars.len() {
                word.push(ch);
                word.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if (ch.is_whitespace() && ch != '\u{a0}' && ch != '\u{202f}') || ch == '\'' || ch == '"' {
                break;
            }
            word.push(ch);
            i += 1;
        }
        let trimmed = word.trim_end_matches([',', ';', ':', ')', '!', '?']).trim_end_matches('.');
        let trimmed =
            if is_image_name(trimmed) { trimmed } else { word.trim_end_matches([',', ';', ':', ')', '!', '?', '.']) };
        if is_image_name(trimmed) {
            out.push((trimmed.to_string(), true));
        }
    }
    out
}

/// Images named in *text* that exist, as message parts, and a note for each named image that could not be attached.
pub fn find_images(text: &str, cwd: &Path, max_bytes: usize) -> (Vec<(PathBuf, Part)>, Vec<String>) {
    let mut images: Vec<(PathBuf, Part)> = Vec::new();
    let mut problems = Vec::new();
    for (raw, escaped) in candidates(text) {
        let path = existing(&raw, cwd).or_else(|| {
            if escaped && raw.contains('\\') {
                let unescaped: String = {
                    let mut s = String::new();
                    let mut it = raw.chars();
                    while let Some(c) = it.next() {
                        if c == '\\' {
                            if let Some(n) = it.next() {
                                s.push(n);
                            }
                        } else {
                            s.push(c);
                        }
                    }
                    s
                };
                existing(&unescaped, cwd)
            } else {
                None
            }
        });
        let Some(path) = path else { continue };
        if images.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let Ok(data) = std::fs::read(&path) else { continue };
        if data.len() > max_bytes {
            problems.push(format!("{} was not attached (too large)", path.display()));
            continue;
        }
        match data_url_of(&data) {
            Some(url) => images.push((path, Part::Image(url))),
            None => problems.push(format!("{} was not attached (not a valid image)", path.display())),
        }
    }
    (images, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

    #[test]
    fn images_named_in_a_message_are_found_however_they_are_written() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shot.png"), PNG).unwrap();
        std::fs::write(dir.path().join("my map.png"), PNG).unwrap();
        std::fs::write(dir.path().join("Screenshot 2026-11-03 at 11.27.37\u{202f}AM.png"), PNG).unwrap();
        std::fs::write(dir.path().join("fake.png"), b"<html>").unwrap();
        let text = "look at shot.png, and 'my map.png' plus my\\ map.png and Screenshot\\ 2026-11-03\\ at\\ 11.27.37\\ AM.png; fake.png and missing.png";
        let (images, problems) = find_images(text, dir.path(), 1_000_000);
        let names: Vec<String> =
            images.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["shot.png", "my map.png", "Screenshot 2026-11-03 at 11.27.37\u{202f}AM.png"]);
        assert!(matches!(&images[0].1, Part::Image(url) if url.starts_with("data:image/png;base64,")));
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("fake.png") && problems[0].contains("not a valid image"));
        let (none, too_big) = find_images("shot.png", dir.path(), 10);
        assert!(none.is_empty() && too_big[0].contains("too large"));
    }
}
