//! A small comment-preserving patcher for JSONC (JSON with comments and trailing commas).
//!
//! It is just enough to add, compare, replace and remove one member of a nested object (the
//! `mcp` object of an OpenCode configuration) while leaving every other byte of the file
//! alone: comments, ordering, spacing and the user's other settings. The result is always
//! validated as JSON before anyone writes it.
use anyhow::{bail, Context, Result};
use serde_json::Value;

/// `text` as plain JSON: comments and trailing commas removed (strings are left alone).
pub fn strip(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(c.len());
    let (mut i, mut in_str) = (0, false);
    while i < c.len() {
        let ch = c[i];
        if in_str {
            out.push(ch);
            if ch == '\\' && i + 1 < c.len() {
                out.push(c[i + 1]);
                i += 1;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        } else {
            if (ch == '}' || ch == ']')
                && out
                    .iter()
                    .rposition(|x| !x.is_whitespace())
                    .is_some_and(|p| out[p] == ',')
            {
                let p = out.iter().rposition(|x| !x.is_whitespace()).unwrap_or(0);
                out.remove(p);
            }
            out.push(ch);
        }
        i += 1;
    }
    out.into_iter().collect()
}

/// Parse JSONC text into a value.
pub fn parse(text: &str) -> Result<Value> {
    serde_json::from_str(&strip(text.trim_start_matches('\u{feff}'))).context("not valid JSON(C)")
}

struct Member {
    key: String,
    key_start: usize,
    val_start: usize,
    val_end: usize,
    /// Index of the comma that follows this member, if any.
    comma: Option<usize>,
}
struct Object {
    open: usize,
    close: usize,
    members: Vec<Member>,
}

struct Scan<'a> {
    b: &'a [u8],
    i: usize,
}
impl Scan<'_> {
    fn trivia(&mut self) -> Result<()> {
        loop {
            match self.b.get(self.i) {
                Some(c) if c.is_ascii_whitespace() => self.i += 1,
                Some(b'/') if self.b.get(self.i + 1) == Some(&b'/') => {
                    while self.i < self.b.len() && self.b[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                Some(b'/') if self.b.get(self.i + 1) == Some(&b'*') => {
                    self.i += 2;
                    while self.i + 1 < self.b.len()
                        && !(self.b[self.i] == b'*' && self.b[self.i + 1] == b'/')
                    {
                        self.i += 1;
                    }
                    if self.i + 1 >= self.b.len() {
                        bail!("unterminated comment");
                    }
                    self.i += 2;
                }
                _ => return Ok(()),
            }
        }
    }
    fn string(&mut self) -> Result<(usize, usize)> {
        let start = self.i;
        if self.b.get(self.i) != Some(&b'"') {
            bail!("expected a string at byte {}", self.i);
        }
        self.i += 1;
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    return Ok((start, self.i));
                }
                _ => self.i += 1,
            }
        }
        bail!("unterminated string")
    }
    /// Skip one value; returns its end.
    fn skip_value(&mut self) -> Result<usize> {
        match self.b.get(self.i) {
            Some(b'"') => {
                self.string()?;
            }
            Some(b'{') => {
                self.object()?;
            }
            Some(b'[') => {
                self.i += 1;
                loop {
                    self.trivia()?;
                    match self.b.get(self.i) {
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        Some(b',') => self.i += 1,
                        Some(_) => {
                            self.skip_value()?;
                        }
                        None => bail!("unterminated array"),
                    }
                }
            }
            Some(_) => {
                while let Some(&c) = self.b.get(self.i) {
                    if matches!(c, b',' | b'}' | b']' | b'/') || c.is_ascii_whitespace() {
                        break;
                    }
                    self.i += 1;
                }
            }
            None => bail!("missing value"),
        }
        Ok(self.i)
    }
    fn object(&mut self) -> Result<Object> {
        let open = self.i;
        if self.b.get(self.i) != Some(&b'{') {
            bail!("expected an object at byte {}", self.i);
        }
        self.i += 1;
        let mut members: Vec<Member> = Vec::new();
        loop {
            self.trivia()?;
            match self.b.get(self.i) {
                Some(b'}') => {
                    let close = self.i;
                    self.i += 1;
                    return Ok(Object {
                        open,
                        close,
                        members,
                    });
                }
                Some(b',') => {
                    self.i += 1;
                    if let Some(m) = members.last_mut() {
                        m.comma.get_or_insert(self.i - 1);
                    }
                }
                Some(b'"') => {
                    let key_start = self.i;
                    let (ks, ke) = self.string()?;
                    let key: String = serde_json::from_slice(&self.b[ks..ke]).context("bad key")?;
                    self.trivia()?;
                    if self.b.get(self.i) != Some(&b':') {
                        bail!("expected ':' after a key");
                    }
                    self.i += 1;
                    self.trivia()?;
                    let val_start = self.i;
                    let val_end = self.skip_value()?;
                    members.push(Member {
                        key,
                        key_start,
                        val_start,
                        val_end,
                        comma: None,
                    });
                }
                _ => bail!("unexpected content in an object at byte {}", self.i),
            }
        }
    }
}

fn root(text: &str) -> Result<(Object, usize)> {
    let b = text.as_bytes();
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut s = Scan { b, i: bom };
    s.trivia()?;
    let start = s.i;
    Ok((s.object()?, start))
}

fn find(obj: &Object, key: &str) -> Option<usize> {
    obj.members.iter().position(|m| m.key == key)
}
fn child(text: &str, m: &Member) -> Result<Object> {
    let mut s = Scan {
        b: text.as_bytes(),
        i: m.val_start,
    };
    s.object()
        .with_context(|| format!("\"{}\" is not an object", m.key))
}

fn line_indent(text: &str, at: usize) -> String {
    let start = text[..at].rfind('\n').map_or(0, |p| p + 1);
    text[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn indent_of_members(text: &str, obj: &Object) -> String {
    match obj.members.first() {
        Some(m) => line_indent(text, m.key_start),
        None => line_indent(text, obj.open) + "  ",
    }
}

/// `value` as text for member position: pretty-printed, continuation lines indented by `ind`.
fn render(value: &Value, ind: &str, nl: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_default();
    pretty
        .split('\n')
        .collect::<Vec<_>>()
        .join(&format!("{nl}{ind}"))
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Inserted,
    Unchanged,
    Replaced,
    /// A different value is already there; carries it.
    Conflict(Value),
    Removed,
    Absent,
}

/// Where `path` leads: the object to work in and the part of the path that does not exist yet.
fn locate<'a>(text: &str, path: &'a [&'a str]) -> Result<(Object, &'a [&'a str])> {
    let (mut obj, _) = root(text)?;
    for (n, seg) in path.iter().enumerate() {
        match find(&obj, seg) {
            Some(p) => obj = child(text, &obj.members[p])?,
            None => return Ok((obj, &path[n..])),
        }
    }
    Ok((obj, &[]))
}

/// Insert `key: value` as the first member of `obj`.
fn insert_first(text: &str, obj: &Object, key: &str, value: &Value) -> String {
    let nl = newline(text);
    let ind = indent_of_members(text, obj);
    let member = format!(
        "{}: {}",
        serde_json::to_string(key).unwrap_or_default(),
        render(value, &ind, nl)
    );
    let mut out = String::with_capacity(text.len() + member.len() + 8);
    if obj.members.is_empty() {
        let outer = line_indent(text, obj.open);
        out.push_str(&text[..=obj.open]);
        out.push_str(&format!("{nl}{ind}{member}{nl}{outer}"));
        out.push_str(&text[obj.close..]);
    } else {
        out.push_str(&text[..=obj.open]);
        out.push_str(&format!("{nl}{ind}{member},"));
        out.push_str(&text[obj.open + 1..]);
    }
    out
}

/// Set `path.key` to `value`. A missing chain of objects is created. An existing different value
/// is kept (`Conflict`) unless `replace`.
pub fn set(
    text: &str,
    path: &[&str],
    key: &str,
    value: &Value,
    replace: bool,
) -> Result<(String, Outcome)> {
    if strip(text).trim().is_empty() {
        let full = match path.split_first() {
            None => serde_json::json!({ key: value }),
            Some((first, rest)) => serde_json::json!({ *first: nest(rest, key, value) }),
        };
        let nl = newline(text);
        return Ok((format!("{}{nl}", render(&full, "", nl)), Outcome::Inserted));
    }
    let (obj, missing) = locate(text, path)?;
    if let Some((first, rest)) = missing.split_first() {
        let wrapped = nest(rest, key, value);
        return Ok((insert_first(text, &obj, first, &wrapped), Outcome::Inserted));
    }
    match find(&obj, key) {
        None => Ok((insert_first(text, &obj, key, value), Outcome::Inserted)),
        Some(p) => {
            let m = &obj.members[p];
            let existing = parse(&text[m.val_start..m.val_end])?;
            if &existing == value {
                return Ok((text.to_owned(), Outcome::Unchanged));
            }
            if !replace {
                return Ok((text.to_owned(), Outcome::Conflict(existing)));
            }
            let ind = line_indent(text, m.key_start);
            let new = render(value, &ind, newline(text));
            Ok((
                format!("{}{}{}", &text[..m.val_start], new, &text[m.val_end..]),
                Outcome::Replaced,
            ))
        }
    }
}

fn nest(path: &[&str], key: &str, value: &Value) -> Value {
    let mut v = serde_json::json!({ key: value });
    for seg in path.iter().rev() {
        v = serde_json::json!({ *seg: v });
    }
    v
}

/// Remove `path.key` if it is there.
pub fn remove(text: &str, path: &[&str], key: &str) -> Result<(String, Outcome)> {
    if strip(text).trim().is_empty() {
        return Ok((text.to_owned(), Outcome::Absent));
    }
    let (obj, missing) = locate(text, path)?;
    if !missing.is_empty() {
        return Ok((text.to_owned(), Outcome::Absent));
    }
    let Some(p) = find(&obj, key) else {
        return Ok((text.to_owned(), Outcome::Absent));
    };
    let m = &obj.members[p];
    let line_start = text[..m.key_start].rfind('\n').map_or(0, |q| q + 1);
    let own_line = text[line_start..m.key_start].trim().is_empty();
    let mut end = m.comma.map_or(m.val_end, |c| c + 1);
    // Take the rest of the line (spaces, a trailing newline) when the member has it to itself.
    let rest = text[end..].find('\n').map(|n| end + n + 1);
    let alone = text[end..rest.unwrap_or(text.len())].trim().is_empty();
    let start = if own_line && alone {
        end = rest.unwrap_or(text.len());
        line_start
    } else {
        m.key_start
    };
    let mut out = format!("{}{}", &text[..start], &text[end..]);
    // The last member took no comma with it: drop the one that now dangles before it.
    if m.comma.is_none() && p > 0 {
        if let Some(c) = obj.members[p - 1].comma {
            out.remove(c);
        }
    }
    Ok((out, Outcome::Removed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry() -> Value {
        json!({"type": "local", "command": ["/bin/eng", "mcp"], "enabled": true})
    }
    fn has_eng(text: &str) -> bool {
        parse(text).unwrap()["mcp"]["eng"] == entry()
    }

    #[test]
    fn strip_keeps_strings_and_drops_comments_and_trailing_commas() {
        let t = "{\n // c\n \"url\": \"https://x.test/a//b\", /* block */\n \"a\": [1, 2,],\n}\n";
        assert_eq!(
            parse(t).unwrap(),
            json!({"url": "https://x.test/a//b", "a": [1, 2]})
        );
        assert_eq!(parse("\u{feff}{\"a\": 1}").unwrap(), json!({"a": 1}));
    }

    #[test]
    fn an_empty_or_missing_file_gets_a_fresh_object() {
        for t in ["", "  \n", "// only a comment\n"] {
            let (out, o) = set(t, &["mcp"], "eng", &entry(), false).unwrap();
            assert_eq!(o, Outcome::Inserted);
            assert!(has_eng(&out), "{out}");
        }
    }

    #[test]
    fn it_inserts_into_an_existing_file_without_touching_the_rest() {
        let original = "{\n  // keep me\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": {\n    // servers\n    \"github\": {\"type\": \"remote\", \"url\": \"https://a.test/mcp\", /* why */ \"enabled\": true,},\n  },\n  \"lsp\": {},\n}\n";
        let (out, o) = set(original, &["mcp"], "eng", &entry(), false).unwrap();
        assert_eq!(o, Outcome::Inserted);
        assert!(has_eng(&out), "{out}");
        assert!(
            out.contains("// keep me") && out.contains("// servers") && out.contains("/* why */"),
            "comments survive"
        );
        assert_eq!(
            parse(&out).unwrap()["mcp"]["github"],
            parse(original).unwrap()["mcp"]["github"]
        );
        assert_eq!(parse(&out).unwrap()["lsp"], json!({}));
        // Removing it again restores the original byte for byte.
        let (back, o) = remove(&out, &["mcp"], "eng").unwrap();
        assert_eq!((back.as_str(), o), (original, Outcome::Removed));
    }

    #[test]
    fn it_creates_the_mcp_object_or_fills_an_empty_one() {
        let (out, _) = set("{\n  \"lsp\": {}\n}\n", &["mcp"], "eng", &entry(), false).unwrap();
        assert!(
            has_eng(&out) && parse(&out).unwrap()["lsp"] == json!({}),
            "{out}"
        );
        let (back, _) = remove(&out, &["mcp"], "eng").unwrap();
        assert_eq!(
            parse(&back).unwrap()["mcp"],
            json!({}),
            "the object stays, empty"
        );
        let (out, _) = set("{\n  \"mcp\": {}\n}\n", &["mcp"], "eng", &entry(), false).unwrap();
        assert!(has_eng(&out), "{out}");
        let (out, _) = set("{}", &["mcp"], "eng", &entry(), false).unwrap();
        assert!(has_eng(&out), "{out}");
    }

    #[test]
    fn the_same_entry_is_unchanged_and_a_different_one_is_a_conflict_until_replaced() {
        let (once, _) = set("{\"mcp\": {}}", &["mcp"], "eng", &entry(), false).unwrap();
        let (twice, o) = set(&once, &["mcp"], "eng", &entry(), false).unwrap();
        assert_eq!((twice.as_str(), o), (once.as_str(), Outcome::Unchanged));
        let other = json!({"type": "local", "command": ["/old/eng", "mcp"], "enabled": true});
        let (kept, o) = set(&once, &["mcp"], "eng", &other, false).unwrap();
        assert_eq!(kept, once);
        assert_eq!(o, Outcome::Conflict(entry()));
        let (replaced, o) = set(&once, &["mcp"], "eng", &other, true).unwrap();
        assert_eq!(o, Outcome::Replaced);
        assert_eq!(parse(&replaced).unwrap()["mcp"]["eng"], other, "{replaced}");
    }

    #[test]
    fn crlf_tabs_and_braces_inside_strings_are_handled() {
        let crlf = "{\r\n  \"a\": \"}{ // not a comment\",\r\n  \"mcp\": {}\r\n}\r\n";
        let (out, _) = set(crlf, &["mcp"], "eng", &entry(), false).unwrap();
        assert!(
            has_eng(&out) && out.matches("\r\n").count() == out.matches('\n').count(),
            "{out:?}"
        );
        let tabs = "{\n\t\"mcp\": {\n\t\t\"x\": 1\n\t}\n}\n";
        let (out, _) = set(tabs, &["mcp"], "eng", &entry(), false).unwrap();
        assert!(has_eng(&out) && out.contains("\n\t\t\"eng\""), "{out}");
    }

    #[test]
    fn removing_the_last_member_leaves_valid_json() {
        let t = "{\n  \"mcp\": {\n    \"a\": 1,\n    \"eng\": {\"type\": \"local\", \"command\": [\"/bin/eng\", \"mcp\"], \"enabled\": true}\n  }\n}\n";
        let (out, o) = remove(t, &["mcp"], "eng").unwrap();
        assert_eq!(o, Outcome::Removed);
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            json!({"mcp": {"a": 1}}),
            "{out}"
        );
        assert_eq!(remove(&out, &["mcp"], "eng").unwrap().1, Outcome::Absent);
        assert_eq!(remove("{}", &["mcp"], "eng").unwrap().1, Outcome::Absent);
    }

    #[test]
    fn broken_input_is_an_error_not_a_rewrite() {
        for t in [
            "{\"mcp\": ",
            "[1, 2]",
            "{\"mcp\": 5}",
            "{\"a\": \"unterminated}",
        ] {
            assert!(set(t, &["mcp"], "eng", &entry(), false).is_err(), "{t}");
        }
    }
}
