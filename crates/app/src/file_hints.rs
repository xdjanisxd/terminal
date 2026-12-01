//! File path hints over the terminal's visible viewport.
use crate::url_hints::{self, Span};
use std::path::{Path, PathBuf};
use terminal_core::TerminalState;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub spans: Vec<Span>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Target {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

fn detect(terminal: &TerminalState, cwd: Option<&Path>) -> Vec<Occurrence> {
    let mut found = Vec::new();
    url_hints::for_each_visible_line(terminal, |text, cells, clipped_start, clipped_end| {
        if !clipped_start && !clipped_end {
            parse_line(text, cells, cwd, &mut found);
        }
    });
    found
}

fn parse_line(text: &str, cells: &[Span], cwd: Option<&Path>, out: &mut Vec<Occurrence>) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let git_path = [
        "modified:",
        "deleted:",
        "added:",
        "new file:",
        "typechange:",
    ]
    .into_iter()
    .find_map(|prefix| trimmed.strip_prefix(prefix))
    .or_else(|| git_short_path(text));
    let compiler_path = trimmed.strip_prefix("-->").map(str::trim_start);
    let candidate = git_path
        .map(str::trim_start)
        .or_else(|| compiler_path.map(strip_diagnostic_message))
        .unwrap_or(trimmed);
    let start = candidate.as_ptr() as usize - text.as_ptr() as usize;
    if let Some(target) = resolve(candidate, cwd) {
        add_occurrence(target, &cells[start..start + candidate.len()], out);
        return;
    }
    if git_path.is_some() || compiler_path.is_some() || trimmed.starts_with('"') {
        return;
    }
    // Other output can surround a path with text, such as compiler messages.
    let mut rest = candidate;
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = rest[..end].trim_matches([',', ';', '(', ')', '`']);
        if let Some(target) =
            resolve(token, cwd).or_else(|| resolve(token.trim_end_matches(':'), cwd))
        {
            let start = token.as_ptr() as usize - text.as_ptr() as usize;
            add_occurrence(target, &cells[start..start + token.len()], out);
        }
        rest = rest[end..].trim_start();
    }
}

fn git_short_path(text: &str) -> Option<&str> {
    match text.as_bytes() {
        [
            b'?' | b' ' | b'M' | b'A' | b'D' | b'T' | b'U',
            b'?' | b' ' | b'M' | b'A' | b'D' | b'T' | b'U',
            b' ',
            ..,
        ] if text.as_bytes()[..2] != *b"  " => Some(text[3..].trim_end()),
        _ => None,
    }
}

fn strip_diagnostic_message(path: &str) -> &str {
    path.split_once(": error")
        .or_else(|| path.split_once(": warning"))
        .map_or(path, |(location, _)| location)
}

fn resolve(candidate: &str, cwd: Option<&Path>) -> Option<Target> {
    let existing = |name: &str| {
        if name.is_empty() || name.contains("://") {
            return None;
        }
        let path = PathBuf::from(decode_quoted(name));
        let path = if path.is_absolute() {
            path
        } else {
            cwd?.join(path)
        };
        path.is_file().then_some(path)
    };
    if let Some(path) = existing(candidate) {
        return Some(Target {
            path,
            line: None,
            column: None,
        });
    }
    let (name, line, column) = split_location(candidate);
    line?;
    Some(Target {
        path: existing(name)?,
        line,
        column,
    })
}

fn add_occurrence(target: Target, cells: &[Span], out: &mut Vec<Occurrence>) {
    let mut spans: Vec<Span> = Vec::new();
    for &cell in cells {
        if let Some(last) = spans.last_mut().filter(|span| span.row == cell.row) {
            last.end = cell.end;
        } else {
            spans.push(cell);
        }
    }
    if !spans.is_empty() {
        out.push(Occurrence {
            path: target.path,
            line: target.line,
            column: target.column,
            spans,
        });
    }
}

fn decode_quoted(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return name.to_owned();
    };
    let mut bytes = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        let Some(next) = chars.next() else {
            bytes.push(b'\\');
            break;
        };
        match next {
            't' => bytes.push(b'\t'),
            'n' => bytes.push(b'\n'),
            'r' => bytes.push(b'\r'),
            '\\' => bytes.push(b'\\'),
            '"' => bytes.push(b'"'),
            '0'..='7' => {
                let mut value = next.to_digit(8).unwrap();
                for _ in 0..2 {
                    if chars.peek().is_some_and(|c| ('0'..='7').contains(c)) {
                        value = value * 8 + chars.next().unwrap().to_digit(8).unwrap();
                    } else {
                        break;
                    }
                }
                bytes.push(value as u8);
            }
            other => {
                let mut buf = [0; 4];
                bytes.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| inner.to_owned())
}

fn split_location(s: &str) -> (&str, Option<u32>, Option<u32>) {
    let mut parts = s.rsplitn(3, ':');
    let Some(last) = parts.next() else {
        return (s, None, None);
    };
    let before = parts.next();
    let first = parts.next();
    if let (Some(b), Some(a), Ok(col @ 1..)) = (before, first, last.parse::<u32>())
        && let Ok(line @ 1..) = b.parse::<u32>()
    {
        return (a, Some(line), Some(col));
    }
    if let Ok(line @ 1..) = last.parse::<u32>()
        && let Some((name, _)) = s.rsplit_once(':')
    {
        return (name, Some(line), None);
    }
    (s, None, None)
}

#[derive(Debug)]
pub struct Session {
    candidates: Vec<Occurrence>,
    hints: Vec<String>,
    prefix: String,
    viewport: usize,
    dimensions: terminal_core::TerminalDimensions,
}
impl Session {
    pub fn new(terminal: &TerminalState, cwd: Option<&Path>) -> Option<Self> {
        let candidates = detect(terminal, cwd);
        (!candidates.is_empty()).then(|| Self {
            hints: url_hints::hints(candidates.len()),
            candidates,
            prefix: String::new(),
            viewport: terminal.viewport_offset(),
            dimensions: terminal.dimensions(),
        })
    }
    pub fn visible(&self) -> impl Iterator<Item = (&Occurrence, &str)> {
        self.candidates
            .iter()
            .zip(&self.hints)
            .filter(|(_, h)| h.starts_with(&self.prefix))
            .map(|(c, h)| (c, h.as_str()))
    }
    pub fn push(&mut self, text: &str) -> Option<Target> {
        let index = url_hints::push_label(&mut self.prefix, &self.hints, text)?;
        let candidate = &self.candidates[index];
        Some(Target {
            path: candidate.path.clone(),
            line: candidate.line,
            column: candidate.column,
        })
    }

    pub fn backspace(&mut self) {
        self.prefix.pop();
    }
    pub fn valid(&self, terminal: &TerminalState) -> bool {
        url_hints::enabled(terminal)
            && self.viewport == terminal.viewport_offset()
            && self.dimensions == terminal.dimensions()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use terminal_core::{TerminalDimensions, TerminalParser};

    fn fixture() -> (crate::saved_workspaces::TestWorkspaceState, PathBuf) {
        let state = crate::saved_workspaces::TestWorkspaceState::new();
        let dir = state.path().parent().unwrap().to_owned();
        std::fs::create_dir(&dir).unwrap();
        (state, dir)
    }

    fn terminal(text: &str) -> TerminalState {
        let mut t = TerminalState::new(TerminalDimensions::new(100, 3).unwrap());
        TerminalParser::new()
            .advance(&mut t, text.as_bytes())
            .unwrap();
        t
    }

    #[test]
    fn detects_git_status_paths_with_spaces_and_location_suffix() {
        let (_state, cwd) = fixture();
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/main file.rs"), "").unwrap();
        let t = terminal(" modified: src/main file.rs:12:4\n");
        let found = detect(&t, Some(&cwd));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, cwd.join("src/main file.rs"));
        assert_eq!((found[0].line, found[0].column), (Some(12), Some(4)));
        assert!(!found[0].spans.is_empty());
    }

    #[test]
    fn detects_indented_untracked_filename_with_spaces() {
        let (_state, cwd) = fixture();
        std::fs::write(cwd.join("draft notes.txt"), "").unwrap();
        let t = terminal("  draft notes.txt\n");
        let found = detect(&t, Some(&cwd));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, cwd.join("draft notes.txt"));
    }

    #[test]
    fn ignores_nonexistent_paths_and_parses_line_column() {
        let (_state, cwd) = fixture();
        std::fs::write(cwd.join("existing.rs"), "").unwrap();
        let t = terminal("existing.rs:8:3 missing.rs\n");
        let found = detect(&t, Some(&cwd));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].column), (Some(8), Some(3)));
    }

    #[test]
    fn parses_compiler_diagnostic_and_git_quoted_path() {
        let (_state, cwd) = fixture();
        std::fs::write(cwd.join("with space.rs"), "").unwrap();
        let compiler = terminal("  --> with space.rs:42:7: error\n");
        let found = detect(&compiler, Some(&cwd));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].column), (Some(42), Some(7)));
        assert_eq!(decode_quoted("\"with\\040space.rs\""), "with space.rs");
    }
}
