use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub field: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}
// Walk validated JSON tokens, retaining value offsets and duplicate keys.
struct Scan<'a> {
    s: &'a [u8],
    i: usize,
    spans: BTreeMap<String, usize>,
    duplicates: Vec<(String, usize)>,
}
impl Scan<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn string(&mut self) -> String {
        let start = self.i;
        self.i += 1;
        while self.s[self.i] != b'"' {
            if self.s[self.i] == b'\\' {
                self.i += 1;
            }
            self.i += 1;
        }
        self.i += 1;
        serde_json::from_slice(&self.s[start..self.i]).unwrap()
    }
    fn value(&mut self, p: String) {
        self.ws();
        self.spans.insert(p.clone(), self.i);
        match self.s[self.i] {
            b'{' => {
                self.i += 1;
                self.ws();
                let mut seen = std::collections::HashSet::new();
                while self.s[self.i] != b'}' {
                    let at = self.i;
                    let k = self.string();
                    let q = format!("{}/{}", p, k.replace('~', "~0").replace('/', "~1"));
                    if !seen.insert(k) {
                        self.duplicates.push((q.clone(), at));
                    }
                    self.ws();
                    self.i += 1;
                    self.value(q);
                    self.ws();
                    if self.s[self.i] == b',' {
                        self.i += 1;
                        self.ws();
                    } else {
                        break;
                    }
                }
                self.i += 1;
            }
            b'[' => {
                self.i += 1;
                self.ws();
                let mut n = 0;
                while self.s[self.i] != b']' {
                    self.value(format!("{p}/{n}"));
                    n += 1;
                    self.ws();
                    if self.s[self.i] == b',' {
                        self.i += 1;
                        self.ws();
                    } else {
                        break;
                    }
                }
                self.i += 1;
            }
            b'"' => {
                self.string();
            }
            _ => {
                while self.i < self.s.len() && !b",]} \r\n\t".contains(&self.s[self.i]) {
                    self.i += 1;
                }
            }
        }
    }
}
pub fn validate(raw: &[u8]) -> Vec<Diagnostic> {
    let v: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(e) => {
            return vec![Diagnostic {
                code: "E_JSON_001",
                field: "".into(),
                line: e.line(),
                column: e.column(),
                message: e.to_string(),
            }]
        }
    };
    let mut scan = Scan {
        s: raw,
        i: 0,
        spans: BTreeMap::new(),
        duplicates: vec![],
    };
    scan.value(String::new());
    let mut out = vec![];
    let mut add = |code: &'static str, field: &str, at: usize, message: String| {
        let prefix = &raw[..at];
        let line = prefix.iter().filter(|&&b| b == b'\n').count() + 1;
        let column = prefix.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
        out.push(Diagnostic {
            code,
            field: field.into(),
            line,
            column,
            message,
        });
    };
    for (p, at) in &scan.duplicates {
        add("E_JSON_002", p, *at, "Duplicate key".into());
    }
    let mut err = |p: &str, m: &str| {
        let mut q = p;
        while !scan.spans.contains_key(q) {
            q = q.rsplit_once('/').map(|x| x.0).unwrap_or("");
        }
        add("E_CFG_001", p, scan.spans[q], m.into());
    };
    if let Some(o) = v.as_object() {
        if let Some(x) = o.get("environment") {
            if !x.as_str().is_some_and(crate::util::valid_name) {
                err(
                    "/environment",
                    "Expected a registered environment name matching ^[a-z][a-z0-9_-]{0,31}$",
                );
            }
            for k in ["runtime", "execution"] {
                if o.contains_key(k) {
                    err(&format!("/{k}"),"Cannot be combined with \"environment\"; the registered profile defines the runtime");
                }
            }
        }
        for k in ["workspace", "build_root", "name"] {
            if let Some(x) = o.get(k) {
                if !x
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && !s.contains('\0'))
                {
                    err(&format!("/{k}"), "Expected a nonempty string without NUL");
                }
            }
        }
        if let Some(x) = o.get("timeout_seconds") {
            if !x.as_u64().is_some_and(|n| n > 0 && n <= i64::MAX as u64) {
                err(
                    "/timeout_seconds",
                    "Expected a positive integer within signed 64-bit range",
                );
            }
        }
        if let Some(r) = o.get("runtime") {
            if let Some(r) = r.as_object() {
                let t = r
                    .get("type")
                    .map(|x| x.as_str().unwrap_or(""))
                    .unwrap_or("host");
                let fields: &[&str] = match t {
                    "host" => &[],
                    "docker" => &["container", "workdir"],
                    "tmux" => &["target", "shared_dir", "workdir"],
                    "runner" => &["shared_dir", "workdir"],
                    _ => {
                        err("/runtime/type", "Expected host, docker, runner or tmux");
                        &[]
                    }
                };
                for k in fields {
                    let p = format!("/runtime/{k}");
                    if !r.get(*k).and_then(Value::as_str).is_some_and(|s| {
                        !s.is_empty()
                            && !s.contains('\0')
                            && if *k == "workdir" || *k == "shared_dir" {
                                s.starts_with('/')
                            } else {
                                !s.starts_with('-')
                            }
                    }) {
                        err(
                            &p,
                            if *k == "workdir" {
                                "Expected absolute runtime path; use pwd -P inside Docker"
                            } else if *k == "shared_dir" {
                                "Expected absolute Host path; ~ is not expanded"
                            } else {
                                "Expected nonempty identifier not starting with '-'"
                            },
                        );
                    }
                }
                for k in r.keys() {
                    if k != "type"
                        && !fields.contains(&k.as_str())
                        && !(t == "docker" && k == "setup")
                    {
                        err(
                            &format!("/runtime/{k}"),
                            "Unknown or incompatible runtime field",
                        );
                    }
                }
                if let Some(x) = r.get("setup") {
                    if !x.is_null() && !x.as_str().is_some_and(|s| !s.contains('\0')) {
                        err("/runtime/setup", "Expected string or null without NUL");
                    }
                }
            } else {
                err("/runtime", "Expected object");
            }
        }
        if let Some(e) = o.get("execution") {
            if let Some(e) = e.as_object() {
                let mode = e.get("mode").and_then(Value::as_str).unwrap_or("");
                let rt = o
                    .get("runtime")
                    .and_then(|r| r.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("host");
                if !["direct", "persistent"].contains(&mode) {
                    err("/execution/mode", "Expected direct or persistent");
                }
                if rt != "docker" {
                    err(
                        "/execution",
                        "Execution settings currently require Docker runtime",
                    );
                }
                for (k, x) in e {
                    if ![
                        "mode",
                        "profile",
                        "setup",
                        "shared_dir",
                        "runtime_shared_dir",
                        "runner_script",
                    ]
                    .contains(&k.as_str())
                    {
                        err(&format!("/execution/{k}"), "Unknown execution field");
                    } else if !x
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && !s.contains('\0'))
                    {
                        err(&format!("/execution/{k}"), "Expected nonempty string");
                    }
                }
                if mode == "persistent" {
                    for k in ["shared_dir", "runtime_shared_dir", "runner_script"] {
                        if !e
                            .get(k)
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.starts_with('/'))
                        {
                            err(&format!("/execution/{k}"), "Expected absolute path");
                        }
                    }
                    if o.get("runtime")
                        .and_then(|r| r.get("setup"))
                        .is_some_and(|v| !v.is_null())
                    {
                        err("/runtime/setup", "Use execution.setup for persistent mode");
                    }
                }
            } else {
                err("/execution", "Expected object");
            }
        }
        if let Some(t) = o.get("tasks") {
            if let Some(t) = t.as_object() {
                for (k, a) in t {
                    let p = format!("/tasks/{}", k.replace('~', "~0").replace('/', "~1"));
                    if k.is_empty() {
                        err(&p, "Empty task name");
                    }
                    if let Some(a) = a.as_array().filter(|a| !a.is_empty()) {
                        for (i, c) in a.iter().enumerate() {
                            if !c.as_array().is_some_and(|a| {
                                !a.is_empty()
                                    && a.iter().enumerate().all(|(j, x)| {
                                        x.as_str().is_some_and(|s| {
                                            !s.contains('\0') && (j != 0 || !s.is_empty())
                                        })
                                    })
                            }) {
                                err(
                                    &format!("{p}/{i}"),
                                    "Expected nonempty command array, e.g. [\"make\",\"-j8\"]",
                                );
                            }
                        }
                    } else {
                        err(&p, "Expected nonempty array of command arrays");
                    }
                }
            } else {
                err("/tasks", "Expected object");
            }
        }
        if let Some(r) = o.get("requires") {
            if let Some(r) = r.as_object() {
                let mut names: std::collections::BTreeSet<String> = o
                    .get("tasks")
                    .and_then(Value::as_object)
                    .map(|t| t.keys().cloned().collect())
                    .unwrap_or_default();
                for k in ["build", "test", "lint", "clean"] {
                    if o.contains_key(k) {
                        names.insert(k.into());
                    }
                }
                let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for (k, v) in r {
                    let p = format!("/requires/{}", k.replace('~', "~0").replace('/', "~1"));
                    if !names.contains(k) {
                        err(&p, "Not a configured task");
                    }
                    let Some(list) = v.as_array().filter(|l| !l.is_empty()) else {
                        err(&p, "Expected a nonempty array of task names");
                        continue;
                    };
                    for (i, x) in list.iter().enumerate() {
                        let q = format!("{p}/{i}");
                        match x.as_str() {
                            Some(n) if n == k => err(&q, "A task cannot require itself"),
                            Some(n) if !names.contains(n) => err(&q, "Not a configured task"),
                            Some(n) => graph.entry(k).or_default().push(n),
                            None => err(&q, "Expected a task name"),
                        }
                    }
                }
                // A requirement cycle could never be satisfied.
                for start in graph.keys() {
                    let (mut stack, mut seen) = (vec![*start], std::collections::BTreeSet::new());
                    while let Some(n) = stack.pop() {
                        for next in graph.get(n).into_iter().flatten() {
                            if next == start {
                                err(
                                    &format!(
                                        "/requires/{}",
                                        start.replace('~', "~0").replace('/', "~1")
                                    ),
                                    "Requirement cycle",
                                );
                                stack.clear();
                                break;
                            }
                            if seen.insert(*next) {
                                stack.push(next);
                            }
                        }
                    }
                }
            } else {
                err("/requires", "Expected object");
            }
        }
    } else {
        err("", "Expected JSON object");
    }
    out
}
/// Line of each JSON pointer in a valid document (for `eng config explain`).
pub fn field_lines(raw: &[u8]) -> BTreeMap<String, usize> {
    if serde_json::from_slice::<Value>(raw).is_err() {
        return BTreeMap::new();
    }
    let mut scan = Scan {
        s: raw,
        i: 0,
        spans: BTreeMap::new(),
        duplicates: vec![],
    };
    scan.value(String::new());
    scan.spans
        .into_iter()
        .map(|(k, at)| (k, raw[..at].iter().filter(|&&b| b == b'\n').count() + 1))
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn environment_conflict() {
        let d = validate(br#"{"environment":"phx","runtime":{"type":"host"}}"#);
        assert_eq!(d[0].field, "/runtime");
        assert!(validate(br#"{"environment":"Bad Name"}"#).len() == 1);
        assert!(validate(br#"{"environment":"phx","tasks":{"build":[["x"]]}}"#).is_empty());
    }
    #[test]
    fn requires_validation() {
        let ok = br#"{"tasks":{"build":[["b"]],"test":[["t"]]},"requires":{"test":["build"]}}"#;
        assert!(validate(ok).is_empty());
        for bad in [
            &br#"{"tasks":{"build":[["b"]]},"requires":{"test":["build"]}}"#[..],
            br#"{"tasks":{"build":[["b"]],"test":[["t"]]},"requires":{"test":["nope"]}}"#,
            br#"{"tasks":{"test":[["t"]]},"requires":{"test":["test"]}}"#,
            br#"{"tasks":{"build":[["b"]],"test":[["t"]]},"requires":{"test":[],"build":["test"]}}"#,
            br#"{"tasks":{"build":[["b"]],"test":[["t"]]},"requires":{"test":["build"],"build":["test"]}}"#,
            br#"{"requires":[]}"#,
        ] {
            assert!(!validate(bad).is_empty(), "{}", String::from_utf8_lossy(bad));
        }
    }
    #[test]
    fn paths() {
        let d=validate(b"{\n\"runtime\":{\"type\":\"tmux\",\"target\":\"x\",\n\"shared_dir\":\"~/x\",\n\"workdir\":\"~/y\"}} ");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].line, 3);
        assert_eq!(d[1].line, 4);
    }
    #[test]
    fn duplicate() {
        assert_eq!(
            validate(br#"{"workspace":"a","workspace":"b"}"#)[0].code,
            "E_JSON_002"
        );
    }
}
