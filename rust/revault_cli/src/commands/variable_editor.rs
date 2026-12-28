use std::io::{self, IsTerminal, Write};

use revault_lockbox_api::{Error, SecretString, SecretVec, VariableName, VariableSensitivity};
use zeroize::Zeroizing;

use super::context::{open_existing, Access, CliResult};
use super::variables::is_hidden_variable;

const LIMIT: usize = 1024 * 1024;
const ENTER_SCREEN: &[u8] = b"\x1b[?1049h\x1b[?2004h\x1b[?25l";
const CLEAR: &[u8] = b"\x1b[2J\x1b[H";
const LEAVE_SCREEN: &[u8] = b"\x1b[?25h\x1b[?2004l\x1b[?1049l";

#[cfg_attr(unix, path = "variable_editor/unix.rs")]
#[cfg_attr(windows, path = "variable_editor/windows.rs")]
mod terminal;
use terminal::{dimensions, read_byte, Out, Terminal};

fn byte() -> io::Result<u8> {
    read_byte(None)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "terminal disconnected"))
}

#[derive(PartialEq, Eq)]
enum Key {
    Byte(u8),
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Del,
    Paste,
    Ignore,
}

fn key() -> io::Result<Key> {
    let b = byte()?;
    if b != 27 {
        return Ok(Key::Byte(b));
    }
    let timeout = Some(std::time::Duration::from_millis(100));
    let Some(prefix) = read_byte(timeout)? else {
        return Ok(Key::Esc);
    };
    if !matches!(prefix, b'[' | b'O') {
        return Ok(Key::Ignore);
    }
    let mut seq = Zeroizing::new([0; 12]);
    for n in 0..seq.len() {
        // Escape bytes are terminal control framing, never accepted as value input.
        let Some(next) = read_byte(timeout)? else {
            return Ok(Key::Ignore);
        };
        seq[n] = next;
        if (b'@'..=b'~').contains(&seq[n]) {
            return Ok(match &seq[..=n] {
                b"A" => Key::Up,
                b"B" => Key::Down,
                b"C" => Key::Right,
                b"D" => Key::Left,
                b"H" | b"1~" | b"7~" => Key::Home,
                b"F" | b"4~" | b"8~" => Key::End,
                b"3~" => Key::Del,
                b"200~" => Key::Paste,
                _ => Key::Ignore,
            });
        }
    }
    Ok(Key::Ignore)
}

// Consume the entire bracketed paste, even when it is invalid or too large.
// Accumulate text in locked storage rather than an event-library String.
fn paste() -> CliResult<Option<SecretVec>> {
    const END: &[u8] = b"\x1b[201~";
    let mut result = SecretVec::new();
    let mut prefix = 0;
    let mut rejected = false;
    loop {
        let b = byte()?;
        if b == END[prefix] {
            prefix += 1;
            if prefix == END.len() {
                break;
            }
            continue;
        }
        if prefix != 0 {
            rejected = true;
        }
        prefix = usize::from(b == END[0]);
        if prefix != 0 {
            continue;
        }
        if !matches!(b, b'\t' | b'\r' | b'\n' | 32..=126 | 128..=255) || result.len() == LIMIT {
            rejected = true;
        }
        if !rejected {
            result.try_push(b)?;
        }
    }
    let valid = result.with_bytes(|b| {
        std::str::from_utf8(b).is_ok_and(|s| {
            s.chars()
                .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        })
    })?;
    Ok((!rejected && valid).then_some(result))
}

struct Draft {
    bytes: SecretVec,
    cursor: usize,
    dirty: bool,
}

impl Draft {
    fn new(bytes: SecretVec) -> Self {
        Self {
            bytes,
            cursor: 0,
            dirty: false,
        }
    }

    fn insert(&mut self, input: &SecretVec) -> CliResult<bool> {
        if input.is_empty() {
            return Ok(true);
        }
        if self.bytes.len() + input.len() > LIMIT {
            return Ok(false);
        }
        let mut next = self.bytes.try_clone_range(0, self.cursor)?;
        next.try_extend_from_secure(input)?;
        next.try_extend_secure_range(&self.bytes, self.cursor, self.bytes.len() - self.cursor)?;
        self.bytes = next;
        self.cursor += input.len();
        self.dirty = true;
        Ok(true)
    }

    fn insert_bytes(&mut self, input: &[u8]) -> CliResult<bool> {
        let len = self.bytes.len();
        if len + input.len() > LIMIT {
            return Ok(false);
        }
        self.bytes.resize_zeroed(len + input.len())?;
        self.bytes.with_mut_bytes(|buf| {
            buf.copy_within(self.cursor..len, self.cursor + input.len());
            buf[self.cursor..self.cursor + input.len()].copy_from_slice(input);
        })?;
        self.cursor += input.len();
        self.dirty = true;
        Ok(true)
    }

    fn delete(&mut self, start: usize, end: usize) -> CliResult<()> {
        if start == end {
            return Ok(());
        }
        let len = self.bytes.len();
        self.bytes
            .with_mut_bytes(|buf| buf.copy_within(end..len, start))?;
        self.bytes.truncate(len - (end - start))?;
        self.cursor = start;
        self.dirty = true;
        Ok(())
    }

    fn apply(&mut self, k: Key) -> CliResult<bool> {
        use Key::*;
        let p = self.cursor;
        let (prev, next, start, end, up, down) = self.bytes.with_bytes(|bytes| {
            let s = std::str::from_utf8(bytes).expect("draft only accepts UTF-8");
            let start = s[..p].rfind('\n').map_or(0, |i| i + 1);
            let end = s[p..].find('\n').map_or(s.len(), |i| i + p);
            let col = s[start..p].chars().count();
            let at = |a: usize, b: usize| s[a..b].char_indices().nth(col).map_or(b, |(i, _)| a + i);
            let up = if start == 0 {
                p
            } else {
                let e = start - 1;
                at(s[..e].rfind('\n').map_or(0, |i| i + 1), e)
            };
            let down = if end == s.len() {
                p
            } else {
                let a = end + 1;
                at(a, s[a..].find('\n').map_or(s.len(), |i| i + a))
            };
            (
                s[..p].char_indices().next_back().map_or(0, |(i, _)| i),
                p + s[p..].chars().next().map_or(0, char::len_utf8),
                start,
                end,
                up,
                down,
            )
        })?;
        match k {
            Left => self.cursor = prev,
            Right => self.cursor = next,
            Home => self.cursor = start,
            End => self.cursor = end,
            Up => self.cursor = up,
            Down => self.cursor = down,
            Byte(8 | 127) => self.delete(prev, p)?,
            Del => self.delete(p, next)?,
            Byte(21) => self.delete(0, self.bytes.len())?,
            Paste => {
                return match paste()? {
                    Some(v) => self.insert(&v),
                    None => Ok(false),
                }
            }
            Byte(b @ (9 | 10 | 13 | 32..=126 | 194..=244)) => {
                let mut bytes = Zeroizing::new([0u8; 4]);
                bytes[0] = if b == 13 { 10 } else { b };
                let n = match b {
                    194..=223 => 2,
                    224..=239 => 3,
                    240..=244 => 4,
                    _ => 1,
                };
                for slot in &mut bytes[1..n] {
                    *slot = byte()?;
                }
                let data = &bytes[..n];
                if std::str::from_utf8(data).is_ok_and(|s| {
                    s.chars()
                        .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                }) {
                    return self.insert_bytes(data);
                }
                return Ok(false);
            }
            _ => {}
        }
        Ok(true)
    }
}

fn usable_dimensions(columns: usize, rows: usize) -> (usize, usize) {
    (
        columns.saturating_sub(8).max(12),
        rows.saturating_sub(6).max(2),
    )
}

fn render(draft: &Draft) -> CliResult<()> {
    let (width, height) = dimensions();
    draft.bytes.with_bytes(|b| -> io::Result<()> {
        let s = std::str::from_utf8(b).expect("valid draft");
        // Wrap for display only. Byte ranges continue to point into locked storage.
        let mut visual_row = 0usize;
        let mut col = 0;
        for c in s[..draft.cursor].chars() {
            if c == '\n' {
                visual_row += 1;
                col = 0;
            } else {
                if col == width {
                    visual_row += 1;
                    col = 0;
                }
                col += 1;
            }
        }
        if col == width {
            visual_row += 1;
        }
        let top = visual_row.saturating_sub(height - 1);
        let mut row = 0;
        let mut col = 0;
        for (i, c) in s.char_indices().chain(std::iter::once((s.len(), ' '))) {
            if col == width && c != '\n' {
                if row >= top && row < top + height {
                    Out.write_all(b"\r\n")?;
                }
                row += 1;
                col = 0;
            }
            if c == '\n' {
                if row >= top && row < top + height {
                    if i == draft.cursor && col < width {
                        Out.write_all(b"\x1b[7m \x1b[0m")?;
                    }
                    Out.write_all(b"\r\n")?;
                }
                row += 1;
                col = 0;
                continue;
            }
            if row >= top + height {
                break;
            }
            if row >= top {
                if i == draft.cursor {
                    Out.write_all(b"\x1b[7m")?;
                }
                if i == s.len() || c.is_control() {
                    Out.write_all(b" ")?;
                } else {
                    Out.write_all(&b[i..i + c.len_utf8()])?;
                }
                if i == draft.cursor {
                    Out.write_all(b"\x1b[0m")?;
                }
            }
            col += 1;
        }
        Ok(())
    })??;
    Ok(())
}

fn edit(
    name: &VariableName,
    bytes: SecretVec,
    secret: bool,
    new: bool,
) -> CliResult<Option<SecretString>> {
    let mut draft = Draft::new(bytes);
    let mut invalid = false;
    loop {
        Out.write_all(CLEAR)?;
        write!(Out, "{name}{}\r\nCtrl+S Stage | Esc Cancel | Ctrl+U Clear | Arrows Move | Home/End\r\n{}\r\n",
            if secret {" [SECRET VISIBLE]"} else {""},
            if invalid {"Input rejected: invalid text or value too large."} else {""})?;
        render(&draft)?;
        match key()? {
            Key::Esc | Key::Byte(3 | 17) => return Ok(None),
            Key::Byte(19) => {
                return Ok((draft.dirty || new).then(|| SecretString::from_secure_vec(draft.bytes)))
            }
            k => invalid = !draft.apply(k)?,
        }
    }
}

fn confirmed() -> CliResult<bool> {
    match key()? {
        Key::Paste => {
            let _ = paste()?;
            Ok(false)
        }
        k => Ok(k == Key::Byte(b'y')),
    }
}

fn ask_name(
    lb: &revault_lockbox_api::Lockbox,
    current: Option<&VariableName>,
    initial: &str,
) -> CliResult<Option<VariableName>> {
    let mut draft = Draft::new(SecretVec::try_from_slice(initial.as_bytes())?);
    draft.cursor = initial.len();
    let title = if current.is_some() {
        "Rename variable"
    } else {
        "New variable path (type / to start at the root)"
    };
    let mut error = String::new();
    loop {
        Out.write_all(CLEAR)?;
        write!(Out, "{title}\r\nEnter Continue | Esc Cancel | Ctrl+U Clear | Arrows Move | Home/End\r\n{error}\r\n")?;
        render(&draft)?;
        let k = key()?;
        match k {
            Key::Esc | Key::Byte(3 | 17) => return Ok(None),
            Key::Byte(13 | 10) => {
                let parsed = draft.bytes.with_bytes(|bytes| {
                    let path = std::str::from_utf8(bytes).expect("ASCII variable path");
                    if path.split('/').any(|part| part.starts_with('.')) {
                        return Err("Variable name parts may not start with a dot (.)");
                    }
                    if path.is_empty() {
                        return Err("Enter a variable name.");
                    }
                    if path.len() == 256 && !path.starts_with('/') {
                        return Err("A variable name without a leading slash can have at most 255 characters.");
                    }
                    if path.ends_with('/') || path.contains("//") {
                        return Err("Enter a name after each slash.");
                    }
                    if path.contains('/') && !path.starts_with('/') {
                        return Err("Start a grouped variable name with a slash, like /prod/TOKEN.");
                    }
                    if path.split('/').any(|part| part.as_bytes().first().is_some_and(u8::is_ascii_digit)) {
                        return Err("Start each variable name part with a letter or underscore.");
                    }
                    VariableName::new(path).map_err(|_| "Use only letters A-Z, a-z, digits and underscores in each name part.")
                })?;
                let name = match parsed {
                    Ok(name) => name,
                    Err(message) => {
                        error = message.into();
                        continue;
                    }
                };
                if current == Some(&name) {
                    return Ok(None);
                }
                let child_prefix = format!("{name}/");
                let conflict = lb.list_variables()?.into_iter().find_map(|(other, _)| {
                    if current == Some(&other) {
                        None
                    } else if name == other {
                        Some(format!("Variable {name} already exists. Choose another name."))
                    } else if other.as_str().starts_with(&child_prefix) {
                        Some(format!("{name} is a directory containing {other}. Choose a variable name inside it."))
                    } else if name.as_str().strip_prefix(other.as_str()).is_some_and(|rest| rest.starts_with('/')) {
                        Some(format!("{other} is a variable. Rename it before adding a child."))
                    } else {
                        None
                    }
                });
                if let Some(message) = conflict {
                    error = message;
                    continue;
                }
                return Ok(Some(name));
            }
            Key::Paste => {
                let Some(text) = paste()? else {
                    error = "Invalid variable name.".into();
                    continue;
                };
                let absolute = current.is_none()
                    && !draft.dirty
                    && draft.cursor == initial.len()
                    && text.with_bytes(|b| b.starts_with(b"/"))?;
                if absolute
                    && text.len() <= 256
                    && text.with_bytes(|b| b.iter().all(u8::is_ascii_graphic))?
                {
                    draft.apply(Key::Byte(21))?;
                }
                if text.with_bytes(|b| b.iter().all(u8::is_ascii_graphic))?
                    && draft.bytes.len() + text.len() <= 256
                {
                    draft.insert(&text)?;
                    error.clear();
                } else {
                    error = "Paste a single variable path of at most 256 characters.".into();
                }
            }
            Key::Byte(b'/')
                if current.is_none() && !draft.dirty && draft.cursor == initial.len() =>
            {
                draft.apply(Key::Byte(21))?;
                draft.apply(k)?;
                error.clear();
            }
            Key::Byte(33..=126) if draft.bytes.len() >= 256 => {
                error = "Variable paths can have at most 256 characters.".into()
            }
            Key::Byte(8 | 127 | 21 | 33..=126) | Key::Del => {
                draft.apply(k)?;
                error.clear();
            }
            Key::Home | Key::End | Key::Left | Key::Right => {
                draft.apply(k)?;
            }
            _ => {}
        }
    }
}

fn import_paste(lb: &mut revault_lockbox_api::Lockbox) -> CliResult<bool> {
    use super::variable_import::{is_unencrypted, parse, UNENCRYPTED_WARNING};
    if is_unencrypted(lb) {
        write!(
            Out,
            "\r\n{UNENCRYPTED_WARNING}\r\nImport into this unencrypted Lockbox? [y/N]\r\n"
        )?;
        match key()? {
            Key::Byte(b'y') => {}
            Key::Paste => {
                paste()?;
                return Ok(false);
            }
            _ => return Ok(false),
        }
    }
    Out.write_all(b"\r\nImport from paste: paste one bracketed block (hidden) | Esc Cancel\r\n")?;
    if key()? != Key::Paste {
        return Ok(false);
    }
    let Some(data) = paste()? else {
        return Ok(false);
    };
    let suggested = data.with_bytes(|bytes| {
        let s = std::str::from_utf8(bytes).unwrap_or("").trim_start();
        if s.starts_with('{') || s.starts_with('[') && !s.lines().any(|l| l.contains('=')) {
            "json"
        } else if s.lines().any(|l| l.contains('=')) {
            "toml"
        } else {
            "yaml"
        }
    })?;
    let mut prefix = String::from("/");
    loop {
        write!(Out,"\r\nFormat: {suggested} (Enter) | J JSON | T TOML | Y YAML | P Prefix {prefix} | Esc Cancel\r\n")?;
        let format = match key()? {
            Key::Byte(13 | 10) => suggested,
            Key::Byte(b'j') => "json",
            Key::Byte(b't') => "toml",
            Key::Byte(b'y') => "yaml",
            Key::Byte(b'p') => {
                Out.write_all(b"Prefix: /")?;
                prefix.truncate(1);
                loop {
                    match key()? {
                        Key::Byte(13 | 10) => break,
                        Key::Byte(8 | 127) if prefix.len() > 1 => {
                            prefix.pop();
                            Out.write_all(b"\x08 \x08")?;
                        }
                        Key::Byte(b)
                            if prefix.len() < 256
                                && (b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_')) =>
                        {
                            prefix.push(char::from(b));
                            Out.write_all(&[b])?;
                        }
                        Key::Paste => {
                            paste()?;
                            return Ok(false);
                        }
                        _ => return Ok(false),
                    }
                }
                continue;
            }
            Key::Paste => {
                paste()?;
                return Ok(false);
            }
            _ => return Ok(false),
        };
        let plan = data
            .with_bytes(|bytes| parse(std::str::from_utf8(bytes).unwrap_or(""), format, &prefix))?;
        let Ok(plan) = plan else {
            Out.write_all(b"Invalid configuration or prefix. Choose another format or cancel.")?;
            continue;
        };
        let plan = plan.protect()?;
        let Ok((preview, conflicts)) = plan.preview(&lb.list_variables()?) else {
            Out.write_all(b"Container conflict. Change prefix or cancel.")?;
            continue;
        };
        write!(
            Out,
            "\r\n{format} prefix {prefix}: {}\r\n{conflicts} conflicts. ",
            preview.replace('\n', "\r\n")
        )?;
        Out.write_all(if conflicts == 0 {
            b"Stage import? [y/N]"
        } else {
            b"S Skip existing | O Overwrite as secrets | Esc Cancel"
        })?;
        let skip = match key()? {
            Key::Byte(b'y') if conflicts == 0 => false,
            Key::Byte(b's') if conflicts > 0 => true,
            Key::Byte(b'o') if conflicts > 0 => false,
            Key::Paste => {
                paste()?;
                return Ok(false);
            }
            _ => return Ok(false),
        };
        return Ok(plan.stage(lb, skip)? > 0);
    }
}

pub(super) fn run(path: &str, access: &Access) -> CliResult<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Error::InvalidOperation(
            "variables edit requires an interactive terminal".into(),
        )
        .into());
    }
    // Unlock, when necessary, before changing terminal modes.
    let mut lb = open_existing(path, access)?;
    let _tty = Terminal::open()?;
    let mut row = 0usize;
    let mut dirty = false;
    let mut notice = "";
    loop {
        let rows: Vec<_> = lb
            .list_variables()?
            .into_iter()
            .filter(|(n, _)| !is_hidden_variable(n))
            .collect();
        row = row.min(rows.len().saturating_sub(1));
        Out.write_all(CLEAR)?;
        write!(Out,"Lockbox variables\r\nArrows Select | Enter Edit | A Add | S Add secret | N Rename | D Remove\r\nI Import from paste | Ctrl+S Save all | Q Quit\r\nOpening a secret shows its value in this terminal.\r\n{notice}\r\n")?;
        notice = "";
        let (width, height) = dimensions();
        for (i, (name, sensitivity)) in rows
            .iter()
            .enumerate()
            .skip(row.saturating_sub(height - 1))
            .take(height)
        {
            let n = name.as_str();
            let cut = n.len().min(width.saturating_sub(12));
            write!(
                Out,
                "{} {}{} {}\r\n",
                if i == row { ">" } else { " " },
                &n[..cut],
                if cut < n.len() { "..." } else { "" },
                if *sensitivity == VariableSensitivity::Secret {
                    "********"
                } else {
                    "[value]"
                }
            )?;
        }
        if rows.is_empty() {
            Out.write_all(b"(no variables)\r\n")?;
        }
        match key()? {
            Key::Byte(b'i') => {
                if import_paste(&mut lb)? {
                    dirty = true;
                    notice = "Import staged.";
                } else {
                    notice = "No variables imported.";
                }
            }
            Key::Up => row = row.saturating_sub(1),
            Key::Down => row = (row + 1).min(rows.len().saturating_sub(1)),
            Key::Byte(13 | 10) if !rows.is_empty() => {
                let (name, sensitivity) = &rows[row];
                let secret = *sensitivity == VariableSensitivity::Secret;
                let value = if secret {
                    let mut bytes = SecretVec::new();
                    lb.with_secret_variable(name, |s| s.append_to_secure_vec(&mut bytes))?
                        .ok_or_else(|| Error::NotFound(name.to_string()))??;
                    bytes
                } else {
                    let value = lb
                        .get_variable(name)?
                        .ok_or_else(|| Error::NotFound(name.to_string()))?;
                    SecretVec::try_from_slice(value.as_bytes())?
                };
                if let Some(value) = edit(name, value, secret, false)? {
                    if secret {
                        lb.set_secret_variable(name, &value)?;
                    } else {
                        lb.set_variable(name, &value.with_str(str::to_owned)?)?;
                    }
                    dirty = true;
                    notice = "Value staged.";
                }
            }
            Key::Byte(b @ (b'a' | b's')) => {
                let parent = rows.get(row).map_or("", |(selected, _)| {
                    let path = selected.as_str();
                    match path.rfind('/') {
                        Some(i) if i > 0 => &path[..=i],
                        _ => "",
                    }
                });
                let Some(name) = ask_name(&lb, None, parent)? else {
                    continue;
                };
                let secret = b == b's';
                if let Some(value) = edit(&name, SecretVec::new(), secret, true)? {
                    if secret {
                        lb.set_secret_variable(&name, &value)?;
                    } else {
                        lb.set_variable(&name, &value.with_str(str::to_owned)?)?;
                    }
                    dirty = true;
                    row = rows.partition_point(|(other, _)| other < &name);
                    notice = "Variable staged.";
                }
            }
            Key::Byte(b'n') if !rows.is_empty() => {
                let old = &rows[row].0;
                let Some(new) = ask_name(&lb, Some(old), old.as_str())? else {
                    continue;
                };
                match lb.move_variables(&[(old.clone(), new)]) {
                    Ok(()) => {
                        dirty = true;
                        notice = "Rename staged.";
                    }
                    Err(
                        Error::AlreadyExists(_) | Error::InvalidPath(_) | Error::InvalidInput(_),
                    ) => notice = "That path conflicts with another variable.",
                    Err(e) => return Err(e.into()),
                }
            }
            Key::Byte(b'd') if !rows.is_empty() => {
                write!(Out, "\r\nStage removal of {}? [y/N]", rows[row].0)?;
                if confirmed()? {
                    lb.delete_variable(&rows[row].0)?;
                    dirty = true;
                    notice = "Removal staged.";
                }
            }
            Key::Byte(19) if dirty => {
                Out.write_all(b"\r\nSave all staged changes? [y/N]")?;
                if confirmed()? {
                    Out.write_all(CLEAR)?;
                    match lb.commit() {
                        Ok(())=>{}
                        Err(error @ Error::RecoveryRequired { .. }) => return Err(io::Error::other(format!(
                            "Changes were published, but cleanup needs recovery. Reopen the lockbox before further edits: {error}"
                        )).into()),
                        Err(error) => return Err(io::Error::other(format!(
                            "Could not confirm a clean save: {error}. Reopen the lockbox and check its state before retrying."
                        )).into()),
                    }
                    dirty = false;
                    notice = "Changes saved.";
                }
            }
            Key::Byte(19) => notice = "No changes to save.",
            Key::Esc | Key::Byte(3 | 17 | b'q') => {
                if dirty {
                    Out.write_all(b"\r\nDiscard staged changes and quit? [y/N]")?;
                    if !confirmed()? {
                        continue;
                    }
                    lb.abort()?;
                }
                return Ok(());
            }
            Key::Paste => {
                let _ = paste()?;
            }
            _ => {}
        }
    }
}
