//! Shared product identity and bundled update history. No UI, network or installer.
use crate::models::Language;
use std::cmp::Ordering;
pub const PROJECT_URL: &str = "https://github.com/359956085/FsTTY";
pub const CONTACT_EMAIL: &str = "359956085@163.com";
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub notes: String,
}
fn number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'))
}
fn version(s: &str) -> Option<([&str; 3], Option<&str>)> {
    let (base, beta) = match s.split_once("-beta.") {
        Some((base, beta)) if number(beta) && beta != "0" => (base, Some(beta)),
        Some(_) => return None,
        None => (s, None),
    };
    let parts = base.split('.').collect::<Vec<_>>();
    if parts.len() != 3 || !parts.iter().all(|p| number(p)) {
        return None;
    }
    Some(([parts[0], parts[1], parts[2]], beta))
}
fn numeric(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn compare(a: &str, b: &str) -> Ordering {
    let (a, ab) = version(a).unwrap();
    let (b, bb) = version(b).unwrap();
    for i in 0..3 {
        let order = numeric(a[i], b[i]);
        if order != Ordering::Equal {
            return order;
        }
    }
    match (ab, bb) {
        (None, None) => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(a), Some(b)) => numeric(a, b),
    }
}
fn heading(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_end_matches([' ', '\t', '\r', '\n']);
    let (v, date) = line.strip_prefix("## [")?.split_once("] - ")?;
    version(v)?;
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes
            .iter()
            .enumerate()
            .any(|(i, b)| i != 4 && i != 7 && !b.is_ascii_digit())
    {
        return None;
    }
    Some((v, date))
}
fn block(body: &str, language: &str) -> Option<String> {
    let start = format!("<!-- release-notes:{language}:start -->");
    let end = format!("<!-- release-notes:{language}:end -->");
    let begin = body.find(&start)? + start.len();
    let finish = begin + body[begin..].find(&end)?;
    let text = body[begin..finish].trim();
    let first = text.lines().next().unwrap_or("");
    let title = first.trim_start_matches('#');
    let hashes = first.len() - title.len();
    let content = if (1..=6).contains(&hashes)
        && title.starts_with(char::is_whitespace)
        && matches!(
            title.trim().to_ascii_lowercase().as_str(),
            "简体中文" | "english"
        ) {
        text[first.len()..].trim()
    } else {
        text
    };
    (!content.is_empty()).then(|| content.replace("\r\n", "\n"))
}
pub fn localized(body: &str, language: &Language) -> Option<String> {
    let text = body.trim();
    if text.is_empty() {
        return None;
    }
    if !["zh-CN", "en-US"]
        .iter()
        .any(|l| text.contains(&format!("<!-- release-notes:{l}:start -->")))
    {
        return Some(text.into());
    }
    let (preferred, fallback) = if *language == Language::EnUs {
        ("en-US", "zh-CN")
    } else {
        ("zh-CN", "en-US")
    };
    block(text, preferred).or_else(|| block(text, fallback))
}
pub fn history(changelog: &str, language: &Language) -> Vec<Release> {
    let mut sections = Vec::new();
    let mut offset = 0;
    let mut current: Option<(String, String, usize)> = None;
    for line in changelog.split_inclusive('\n') {
        if line.starts_with("## ") {
            if let Some((version, date, start)) = current.take() {
                if let Some(notes) = localized(&changelog[start..offset], language) {
                    sections.push(Release {
                        version,
                        date,
                        notes,
                    });
                }
            }
            if let Some((version, date)) = heading(line) {
                current = Some((version.into(), date.into(), offset + line.len()));
            }
        }
        offset += line.len();
    }
    if let Some((version, date, start)) = current {
        if let Some(notes) = localized(&changelog[start..], language) {
            sections.push(Release {
                version,
                date,
                notes,
            });
        }
    }
    sections.sort_by(|a, b| compare(&b.version, &a.version));
    sections
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteBlock {
    pub heading: bool,
    pub text: String,
}
/// Headings are individual native text elements; remaining paragraphs use the renderer's Markdown.
/// No navigation or remote image surface is exposed by the history view.
pub fn blocks(notes: &str) -> Vec<NoteBlock> {
    let mut result = Vec::new();
    let mut paragraph = String::new();
    let mut fenced = false;
    let flush = |paragraph: &mut String, result: &mut Vec<NoteBlock>| {
        if !paragraph.trim().is_empty() {
            result.push(NoteBlock {
                heading: false,
                text: std::mem::take(paragraph).trim().into(),
            });
        } else {
            paragraph.clear();
        }
    };
    for line in notes.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let rest = line.trim_start_matches('#');
        let hashes = line.len() - rest.len();
        if !fenced && (1..=6).contains(&hashes) && rest.starts_with(char::is_whitespace) {
            flush(&mut paragraph, &mut result);
            result.push(NoteBlock {
                heading: true,
                text: rest.trim().into(),
            });
        } else {
            paragraph.push_str(line);
            paragraph.push('\n');
        }
    }
    flush(&mut paragraph, &mut result);
    result
}
/// Strip active Markdown/HTML content before handing bundled notes to a renderer. Code stays literal.
pub fn display_markdown(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    let mut code_ticks = 0usize;
    while !rest.is_empty() {
        if rest.starts_with('\\') {
            let mut chars = rest.chars();
            let a = chars.next().unwrap();
            out.push(a);
            rest = &rest[a.len_utf8()..];
            if let Some(c) = rest.chars().next() {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
            continue;
        }
        if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|b| *b == b'`').count();
            if code_ticks == 0 {
                code_ticks = ticks;
            } else if code_ticks == ticks {
                code_ticks = 0;
            }
            out.push_str(&rest[..ticks]);
            rest = &rest[ticks..];
            continue;
        }
        if code_ticks == 0 {
            if let Some(after) = rest.strip_prefix("<!--") {
                rest = after.find("-->").map_or("", |i| &after[i + 3..]);
                continue;
            }
            if rest.starts_with('<') {
                if let Some(end) = rest.find('>') {
                    let tag = &rest[1..end];
                    let lower = tag.trim().to_ascii_lowercase();
                    if lower == "script" || lower == "style" {
                        let closing = format!("</{lower}>");
                        let after = &rest[end + 1..];
                        rest = after
                            .to_ascii_lowercase()
                            .find(&closing)
                            .map_or("", |i| &after[i + closing.len()..]);
                        continue;
                    }
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            let image = rest.starts_with("![");
            let prefix = if image { 2 } else { 1 };
            if image || rest.starts_with('[') {
                if let Some(label_end) = rest[prefix..].find(']') {
                    let end = prefix + label_end;
                    let tail = &rest[end + 1..];
                    if let Some(destination) = tail.strip_prefix('(') {
                        let mut depth = 1usize;
                        let mut finish = None;
                        for (i, ch) in destination.char_indices() {
                            match ch {
                                '(' => depth += 1,
                                ')' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        finish = Some(i);
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let Some(finish) = finish {
                            if !image {
                                out.push_str(&display_markdown(&rest[prefix..end]));
                            }
                            rest = &destination[finish + 1..];
                            continue;
                        }
                    }
                }
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}
#[cfg(test)]
mod tests;
