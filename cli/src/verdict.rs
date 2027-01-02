//! `--script` verdict mode: a small, fixed YAML subset describing a serial test, plus the
//! host-side state machine that runs it against a live [`crate::Machine`].
//!
//! The legacy `--script` format is `<emulated-seconds> <action>` lines (see `Machine::load_script`);
//! this module is only for files whose top level contains a `steps:` list. The two are detected
//! from the file text in `parse` and never mixed.
//!
//! The YAML subset is deliberately tiny and dependency-free (the CLI crate has no YAML/serde
//! dependency): block maps, block sequences, plain/single/double quoted scalars, and comments.
//!
//! ```yaml
//! name: boot hello
//! timeout: 30s            # overall wall-clock budget (default 120s); --timeout overrides it
//! fail-text:              # repeatable here; the CLI's --fail-text appends more
//!   - "Guru Meditation"
//! steps:
//!   - wait-serial: "Hello world!"   # substring on ANY console stream (usb/uart0/uart1)
//!     timeout: 10s                  # optional, per wait-serial step
//!   - write-serial: "help\n"        # bytes into UART0; \n \r \t \\ \xNN escapes accepted
//!     uart: 0                       # optional, 0 (default) or 1
//!   - delay: 500ms                  # wall-clock delay; the guest keeps running
//!   - control: reset                # reset | stop | heap-mark [NAME] | heap-report
//! ```
//!
//! Exit codes (decided by the caller in `run`): 0 when every step completes or `--exit-on`
//! matches, 1 on a `--fail-text` hit, a control failure or a guest crash/early stop, 2 for a
//! malformed file (reported during argument parsing), 3 when a wait or the overall timeout
//! expires before a verdict.
//!
//! There is no runtime control channel in this CLI (docs/cli.md notes the missing
//! `--control-tcp`), so `control:` only drives in-process operations this binary already owns;
//! heap mark/diff/report is the one analysis exposed mid-verdict, while a plain `--heap-trace`
//! run gets its report at exit.

use std::time::Duration;

use super::duration;

// --------------------------------------------------------------------------- YAML subset parser

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Yaml {
    Null,
    Str(String),
    Seq(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

impl Yaml {
    fn as_str(&self) -> Option<&str> { if let Yaml::Str(s) = self { Some(s) } else { None } }
    fn get(&self, key: &str) -> Option<&Yaml> {
        if let Yaml::Map(entries) = self { entries.iter().find(|(k, _)| k == key).map(|(_, v)| v) } else { None }
    }
    fn seq(&self) -> Option<&[Yaml]> { if let Yaml::Seq(v) = self { Some(v) } else { None } }
}

/// One meaningful source line: its leading-space indent and its trimmed text.
struct YLine { indent: usize, text: String }

/// Parse the supported YAML subset. Error strings name the line where the problem was found.
pub fn parse_yaml(input: &str) -> Result<Yaml, String> {
    let mut lines: Vec<YLine> = Vec::new();
    for (idx, raw) in input.lines().enumerate() {
        // Tabs are legal whitespace in YAML indentation only in restricted places; expanding them
        // keeps column math simple and turns a tab-indented file into the obvious shape.
        let expanded = raw.replace('\t', "  ");
        let text = strip_comment(&expanded);
        if text.trim().is_empty() { continue; }
        let indent = text.bytes().take_while(|b| *b == b' ').count();
        let trimmed = text.trim().to_string();
        // A leading `---` document marker carries no data; skip it (and a trailing `...`).
        if trimmed == "---" || trimmed == "..." { continue; }
        lines.push(YLine { indent, text: trimmed });
        let _ = idx;
    }
    if lines.is_empty() { return Ok(Yaml::Null); }
    let first = lines[0].indent;
    let mut i = 0;
    let root = parse_block(&lines, &mut i, first)?;
    if i != lines.len() { return Err(format!("yaml line {}: unexpected indentation or content", lines[i].indent + 1)); }
    Ok(root)
}

/// Remove a `#` comment that begins a token (start of line or preceded by whitespace), respecting
/// single and double quoted strings.
fn strip_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' { out.push(c); if let Some(n) = chars.next() { out.push(n); } continue; }
                if c == q { quote = None; }
                out.push(c);
            }
            None => {
                if c == '\'' || c == '"' { quote = Some(c); out.push(c); }
                else if c == '#' && out.chars().last().is_none_or(char::is_whitespace) { break; }
                else { out.push(c); }
            }
        }
    }
    out
}

fn is_dash(text: &str) -> bool { text == "-" || text.starts_with("- ") }

/// Split `key: value` into (key, optional raw value), only at a colon followed by space/EOL that
/// is outside quotes.
fn split_entry(text: &str) -> Option<(String, Option<String>)> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == b'\\' && q == b'"' { i += 2; continue; }
                if b == q { quote = None; }
            }
            None => {
                if b == b'\'' || b == b'"' { quote = Some(b); }
                if b == b':' && (i + 1 == bytes.len() || bytes[i + 1] == b' ') {
                    let key = unquote(text[..i].trim()).ok()?;
                    let rest = text[i + 1..].trim();
                    return Some((key, if rest.is_empty() { None } else { Some(rest.to_string()) }));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_block(lines: &[YLine], i: &mut usize, indent: usize) -> Result<Yaml, String> {
    if *i >= lines.len() { return Ok(Yaml::Null); }
    if lines[*i].indent != indent {
        return Err(format!("yaml line {}: expected indent {indent}, found {}", *i + 1, lines[*i].indent));
    }
    if is_dash(&lines[*i].text) { parse_seq(lines, i, indent) } else { parse_map(lines, i, indent) }
}

fn parse_map(lines: &[YLine], i: &mut usize, indent: usize) -> Result<Yaml, String> {
    let mut entries: Vec<(String, Yaml)> = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent < indent { break; }
        if line.indent > indent { return Err(format!("yaml line {}: unexpected indentation", *i + 1)); }
        if is_dash(&line.text) { break; }
        let Some((key, raw)) = split_entry(&line.text) else {
            return Err(format!("yaml line {}: expected `key: value`, found {:?}", *i + 1, line.text));
        };
        *i += 1;
        let value = match raw {
            Some(raw) => parse_scalar(&raw)?,
            None => {
                if *i < lines.len() {
                    let next = &lines[*i];
                    if next.indent > indent { parse_block(lines, i, next.indent)? }
                    else if is_dash(&next.text) && next.indent >= indent { parse_seq(lines, i, next.indent)? }
                    else { Yaml::Null }
                } else { Yaml::Null }
            }
        };
        entries.push((key, value));
    }
    Ok(Yaml::Map(entries))
}

fn parse_seq(lines: &[YLine], i: &mut usize, indent: usize) -> Result<Yaml, String> {
    let mut items = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent != indent || !is_dash(&line.text) { break; }
        let after = &line.text[1..];
        let lead = after.len() - after.trim_start().len();
        let content = after.trim();
        if content.is_empty() {
            *i += 1;
            if *i < lines.len() && lines[*i].indent > indent { items.push(parse_block(lines, i, lines[*i].indent)?); }
            else { items.push(Yaml::Null); }
            continue;
        }
        if split_entry(content).is_some() {
            // `- key: value` starts a map whose first key sits at this column; sibling keys align
            // at that column (the dash counts as one column plus the spaces after it).
            let map_indent = indent + 1 + lead;
            let mut entries = Vec::new();
            let (key, raw) = split_entry(content).expect("checked above");
            *i += 1;
            let value = match raw {
                Some(raw) => parse_scalar(&raw)?,
                None => {
                    if *i < lines.len() && (lines[*i].indent > map_indent || (is_dash(&lines[*i].text) && lines[*i].indent >= map_indent)) {
                        parse_block(lines, i, lines[*i].indent)?
                    } else { Yaml::Null }
                }
            };
            entries.push((key, value));
            while *i < lines.len() && lines[*i].indent == map_indent && !is_dash(&lines[*i].text) {
                let l = &lines[*i];
                let Some((k, raw)) = split_entry(&l.text) else { return Err(format!("yaml line {}: expected `key: value`", *i + 1)); };
                *i += 1;
                let v = match raw {
                    Some(raw) => parse_scalar(&raw)?,
                    None => if *i < lines.len() && lines[*i].indent > map_indent { parse_block(lines, i, lines[*i].indent)? } else { Yaml::Null },
                };
                entries.push((k, v));
            }
            items.push(Yaml::Map(entries));
        } else {
            items.push(parse_scalar(content)?);
            *i += 1;
        }
    }
    Ok(Yaml::Seq(items))
}

fn parse_scalar(raw: &str) -> Result<Yaml, String> {
    let raw = raw.trim();
    if raw.is_empty() { return Ok(Yaml::Null); }
    if raw.starts_with('"') {
        let decoded = unquote_double(raw)?;
        return Ok(Yaml::Str(decoded));
    }
    if let Some(inner) = raw.strip_prefix('\'') {
        let Some(end) = inner.rfind('\'') else { return Err("yaml: unterminated single-quoted string".into()); };
        let s = inner[..end].replace("''", "'");
        return Ok(Yaml::Str(s));
    }
    // Inline empty collections are not part of the supported subset.
    if raw == "[]" || raw == "{}" { return Ok(Yaml::Seq(Vec::new())); }
    Ok(Yaml::Str(raw.to_string()))
}

fn unquote(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.starts_with('"') { unquote_double(key) }
    else if key.starts_with('\'') { Ok(key.trim_matches('\'').replace("''", "'")) }
    else { Ok(key.to_string()) }
}

fn unquote_double(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.first() != Some(&b'"') || bytes.last() != Some(&b'"') || raw.len() < 2 {
        return Err(format!("yaml: malformed quoted string {raw:?}"));
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' { out.push(c); continue; }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('0') => out.push('\0'),
            Some('x') => {
                let h: String = chars.by_ref().take(2).collect();
                let v = u8::from_str_radix(&h, 16).map_err(|_| format!("yaml: bad \\x{h} escape"))?;
                out.push(v as char);
            }
            Some(other) => { out.push('\\'); out.push(other); }
            None => out.push('\\'),
        }
    }
    Ok(out)
}

// --------------------------------------------------------------------------- schema

/// A `control:` step's in-process action. There is no external control channel; these are the
/// operations the CLI run loop can perform on the machine it owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Pulse the reset button and let the normal reboot policy bring the chip back.
    Reset,
    /// End the run successfully at this step.
    Stop,
    /// Snapshot the live heap for the end-of-run mark/diff report.
    HeapMark(Option<String>),
    /// Print the current heap report immediately (the final report still prints at exit).
    HeapReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Wait until `text` appears on a captured console stream (substring, split-safe).
    WaitSerial { text: String, timeout: Option<Duration> },
    /// Write `bytes` into a UART's receive path.
    WriteSerial { bytes: Vec<u8>, uart: usize },
    /// Wall-clock delay while the guest keeps running.
    Delay(Duration),
    Control(Control),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub name: Option<String>,
    pub timeout: Option<Duration>,
    pub fail_text: Vec<String>,
    pub steps: Vec<Step>,
}

/// True when the text is a verdict YAML (a column-0 `steps:` key), as opposed to a legacy
/// `<time> <action>` script. A legacy line can never start with a bare `steps:` key.
pub fn looks_like_verdict(text: &str) -> bool {
    text.lines().any(|raw| {
        // Measure indent from the RAW line: trimming first would erase it and an
        // indented `  steps:` list entry would look like a top-level key.
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let l = raw.trim_start();
        indent == 0 && (l == "steps:" || l.starts_with("steps: ") || l.starts_with("steps:\t"))
    })
}

pub fn parse(text: &str) -> Result<Verdict, String> {
    let root = parse_yaml(text)?;
    let map = match &root {
        Yaml::Map(m) => m,
        Yaml::Null => return Err("verdict script is empty".into()),
        _ => return Err("verdict script must be a YAML map with a `steps:` list".into()),
    };
    let known_top = ["name", "timeout", "fail-text", "fail_text", "steps"];
    for (k, _) in map {
        if !known_top.contains(&k.as_str()) {
            return Err(format!("verdict: unknown top-level key {k:?}; expected one of name, timeout, fail-text, steps"));
        }
    }
    let name = root.get("name").and_then(Yaml::as_str).map(str::to_string);
    let timeout = match root.get("timeout") {
        None => None,
        Some(Yaml::Str(s)) => Some(duration(s).map_err(|e| format!("verdict timeout: {e}"))?),
        Some(Yaml::Null) => None,
        Some(_) => return Err("verdict: timeout must be a duration string such as 30s".into()),
    };
    let mut fail_text = Vec::new();
    if let Some(f) = root.get("fail-text").or_else(|| root.get("fail_text")) {
        match f {
            Yaml::Str(s) => fail_text.push(s.clone()),
            Yaml::Seq(xs) => for x in xs { fail_text.push(x.as_str().ok_or("verdict: fail-text entries must be strings")?.to_string()); },
            Yaml::Null => {}
            _ => return Err("verdict: fail-text must be a string or a list of strings".into()),
        }
    }
    let steps_yaml = root.get("steps").ok_or_else(|| "verdict: missing required `steps:` list".to_string())?;
    let list = steps_yaml.seq().ok_or_else(|| "verdict: `steps:` must be a list of steps".to_string())?;
    if list.is_empty() { return Err("verdict: `steps:` must contain at least one step".into()); }
    let mut steps = Vec::with_capacity(list.len());
    for (n, item) in list.iter().enumerate() {
        steps.push(parse_step(item, n + 1)?);
    }
    for t in &fail_text {
        if t.is_empty() { return Err("verdict: fail-text entries must be non-empty".into()); }
    }
    Ok(Verdict { name, timeout, fail_text, steps })
}

fn parse_step(item: &Yaml, n: usize) -> Result<Step, String> {
    let err = |m: String| format!("verdict step {n}: {m}");
    let map = match item {
        Yaml::Map(m) => m,
        _ => return Err(err("each step must be a map such as `- wait-serial: \"...\"`".into())),
    };
    if map.len() > 3 { return Err(err("a step has too many keys; one action plus its options".into())); }
    let primary = map.iter().find(|(k, _)| matches!(k.as_str(), "wait-serial" | "wait_serial" | "write-serial" | "write_serial" | "delay" | "control"))
        .ok_or_else(|| err("expected one of wait-serial, write-serial, delay, control".into()))?;
    let (kind, value) = primary;
    let allowed: &[&str] = match kind.as_str() {
        "wait-serial" | "wait_serial" => &["timeout"],
        "write-serial" | "write_serial" => &["uart"],
        _ => &[],
    };
    for (k, _) in map {
        if k != kind && !allowed.contains(&k.as_str()) {
            return Err(err(format!("unknown option {k:?} for {kind}; allowed: {allowed:?}")));
        }
    }
    let get_opt = |keys: &[&str]| -> Option<&Yaml> { keys.iter().find_map(|k| map.iter().find(|(mk, _)| mk == k).map(|(_, v)| v)) };
    match kind.as_str() {
        "wait-serial" | "wait_serial" => {
            let text = match value {
                Yaml::Str(s) => s.clone(),
                Yaml::Map(_) => {
                    let t = value.get("text").or_else(|| value.get("match")).and_then(Yaml::as_str)
                        .ok_or_else(|| err("wait-serial map needs a text: string".into()))?;
                    t.to_string()
                }
                _ => return Err(err("wait-serial needs a text string".into())),
            };
            if text.is_empty() { return Err(err("wait-serial text must be non-empty".into())); }
            let timeout = match get_opt(&["timeout"]) {
                None => None,
                Some(Yaml::Str(s)) => Some(duration(s).map_err(|e| err(format!("timeout: {e}")))?),
                Some(Yaml::Null) => None,
                Some(_) => return Err(err("timeout must be a duration string".into())),
            };
            Ok(Step::WaitSerial { text, timeout })
        }
        "write-serial" | "write_serial" => {
            let raw = value.as_str().ok_or_else(|| err("write-serial needs a string".into()))?;
            // Same escape grammar as --inject so existing test payloads copy across.
            let decoded = super::unescape(raw).map_err(|e| err(format!("write-serial: {e}")))?;
            let uart = match get_opt(&["uart"]) {
                None => 0,
                Some(Yaml::Str(s)) => s.parse::<usize>().map_err(|_| err("uart must be 0 or 1".into()))?,
                _ => return Err(err("uart must be 0 or 1".into())),
            };
            if uart > 1 { return Err(err("only UART0 (0) and UART1 (1) accept host writes".into())); }
            if decoded.is_empty() { return Err(err("write-serial payload must be non-empty".into())); }
            Ok(Step::WriteSerial { bytes: decoded.into_bytes(), uart })
        }
        "delay" => {
            let s = value.as_str().ok_or_else(|| err("delay needs a duration such as 250ms".into()))?;
            let d = duration(s).map_err(&err)?;
            if d > Duration::from_secs(24 * 3600) { return Err(err("delay too long (> 24h)".into())); }
            Ok(Step::Delay(d))
        }
        "control" => {
            let s = value.as_str().ok_or_else(|| err("control needs a string".into()))?;
            let control = parse_control(s).map_err(err)?;
            Ok(Step::Control(control))
        }
        _ => unreachable!(),
    }
}

fn parse_control(s: &str) -> Result<Control, String> {
    let s = s.trim();
    let (verb, rest) = match s.split_once(char::is_whitespace) { Some((v, r)) => (v, r.trim()), None => (s, "") };
    match verb {
        "reset" | "reboot" if rest.is_empty() => Ok(Control::Reset),
        "stop" | "done" | "pass" if rest.is_empty() => Ok(Control::Stop),
        "heap-report" | "heap_report" if rest.is_empty() => Ok(Control::HeapReport),
        "heap-mark" | "heap_mark" => Ok(Control::HeapMark(if rest.is_empty() { None } else { Some(rest.to_string()) })),
        _ => Err(format!("unknown control {s:?}; supported: reset, stop, heap-mark [NAME], heap-report")),
    }
}

// --------------------------------------------------------------------------- runner

/// How the verdict ended. The CLI maps these to exit codes 0/1/3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerdictEnd {
    /// Every step completed (or an explicit `control: stop`/`--exit-on` ended it first).
    Pass(String),
    /// A `--fail-text`/YAML fail-text matched, or the guest crashed before the verdict.
    Fail(String),
    /// The overall budget or a `wait-serial` timeout expired before the verdict.
    Timeout(String),
}

/// Commands the run loop must apply to the machine after a poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerdictCmd {
    Write { uart: usize, bytes: Vec<u8> },
    Reset,
    HeapMark(Option<String>),
    HeapReport,
}

/// Default overall wall-clock budget when neither YAML `timeout:` nor `--timeout` is given.
pub const DEFAULT_OVERALL_MS: u64 = 120_000;

/// Wait text retained while matching; older output is dropped past this.
const WAIT_BUF_CAP: usize = 4 << 20;

/// Pure-ish state machine: feed it new console bytes and the elapsed wall clock, get commands and
/// a final verdict. Time is injected in milliseconds so the timeout paths are unit-testable.
pub struct VerdictRunner {
    verdict: Verdict,
    patterns: Vec<String>,
    idx: usize,
    entered_ms: Option<u64>,
    overall_ms: u64,
    wait_deadline_ms: Option<u64>,
    wait_buf: Vec<u8>,
    fail_tail: Vec<u8>,
    fail_tail_keep: usize,
    mark_seq: u32,
    pub end: Option<VerdictEnd>,
    pub events: Vec<String>,
}

impl VerdictRunner {
    pub fn new(verdict: Verdict, cli_fail_texts: &[String], cli_timeout: Option<Duration>, _now_ms: u64) -> Self {
        let mut patterns = verdict.fail_text.clone();
        for t in cli_fail_texts { if !patterns.contains(t) { patterns.push(t.clone()); } }
        let overall = cli_timeout.or(verdict.timeout).unwrap_or_else(|| Duration::from_millis(DEFAULT_OVERALL_MS));
        let fail_tail_keep = patterns.iter().map(|p| p.len()).max().unwrap_or(1).saturating_sub(1);
        VerdictRunner {
            verdict, patterns, idx: 0, entered_ms: None,
            overall_ms: overall.as_millis().min(u128::from(u64::MAX)) as u64,
            wait_deadline_ms: None, wait_buf: Vec::new(),
            fail_tail: Vec::new(), fail_tail_keep, mark_seq: 0,
            end: None, events: Vec::new(),
        }
    }

    /// Whether the current step is blocked on wall time or serial output (the loop may briefly
    /// sleep so an idle guest does not become a host busy-spin).
    pub fn blocked(&self) -> bool {
        matches!(self.verdict.steps.get(self.idx), Some(Step::WaitSerial { .. } | Step::Delay(_)))
    }

    pub fn take_events(&mut self) -> Vec<String> { std::mem::take(&mut self.events) }

    fn current(&self) -> Option<&Step> { self.verdict.steps.get(self.idx) }

    fn advance(&mut self, now_ms: u64) {
        self.idx += 1;
        self.entered_ms = Some(now_ms);
        self.wait_deadline_ms = None;
        self.wait_buf.clear();
    }

    fn fail_scan(&mut self, new: &[u8]) -> Option<String> {
        if self.patterns.is_empty() || new.is_empty() { return None; }
        let mut scan = Vec::with_capacity(self.fail_tail.len() + new.len());
        scan.extend_from_slice(&self.fail_tail);
        scan.extend_from_slice(new);
        let hit = self.patterns.iter().find(|p| scan.windows(p.len()).any(|w| w == p.as_bytes())).cloned();
        let keep = self.fail_tail_keep;
        if keep > 0 { self.fail_tail = scan[scan.len().saturating_sub(keep)..].to_vec(); } else { self.fail_tail.clear(); }
        hit
    }

    /// Process one poll. `new_bytes` is console output produced since the previous poll (already
    /// mirrored to stdout by the machine's console drain).
    pub fn poll(&mut self, now_ms: u64, new_bytes: &[u8]) -> Vec<VerdictCmd> {
        let mut cmds = Vec::new();
        if self.end.is_some() { return cmds; }
        if now_ms >= self.overall_ms {
            self.end = Some(VerdictEnd::Timeout(format!(
                "overall verdict timeout ({} ms) before step {}/{} completed",
                self.overall_ms, (self.idx + 1).min(self.verdict.steps.len()), self.verdict.steps.len())));
            return cmds;
        }
        if let Some(text) = self.fail_scan(new_bytes) {
            self.end = Some(VerdictEnd::Fail(format!("fail-text matched: {text:?}")));
            return cmds;
        }
        // The wait step that was current at poll start gets the new bytes.
        if let Some(Step::WaitSerial { text, timeout }) = self.current().cloned() {
            if self.entered_ms.is_none() { self.entered_ms = Some(now_ms); }
            if self.wait_deadline_ms.is_none() {
                if let Some(d) = timeout { self.wait_deadline_ms = Some(now_ms.saturating_add(d.as_millis() as u64)); }
            }
            self.wait_buf.extend_from_slice(new_bytes);
            if self.wait_buf.len() > WAIT_BUF_CAP {
                let keep = text.len().max(4096);
                let cut = self.wait_buf.len() - keep.min(self.wait_buf.len());
                self.wait_buf.drain(..cut);
            }
            let matched = self.wait_buf.windows(text.len().max(1)).any(|w| w == text.as_bytes());
            if matched {
                self.events.push(format!("[verdict] {}/{} wait-serial {:?} matched at {} ms", self.idx + 1, self.verdict.steps.len(), text, now_ms));
                self.advance(now_ms);
            } else if let Some(dl) = self.wait_deadline_ms {
                if now_ms >= dl {
                    self.end = Some(VerdictEnd::Timeout(format!(
                        "wait-serial {:?} timed out after {} ms (step {}/{})",
                        text, dl, self.idx + 1, self.verdict.steps.len())));
                    return cmds;
                }
                return cmds; // keep waiting
            } else {
                return cmds; // no per-step timeout: the overall budget bounds us
            }
        }
        // Immediate steps cascade in one poll.
        loop {
            if self.end.is_some() { break; }
            let Some(step) = self.current().cloned() else {
                self.end = Some(VerdictEnd::Pass(format!("all {} verdict steps completed", self.verdict.steps.len())));
                break;
            };
            if self.entered_ms.is_none() { self.entered_ms = Some(now_ms); }
            match step {
                Step::WaitSerial { .. } => break, // set up above / on entry; bytes arrive next poll
                Step::Delay(d) => {
                    let start = self.entered_ms.unwrap_or(now_ms);
                    let need = d.as_millis() as u64;
                    if now_ms.saturating_sub(start) < need { break; }
                    self.events.push(format!("[verdict] {}/{} delay {} elapsed", self.idx + 1, self.verdict.steps.len(), fmt_dur(d)));
                    self.advance(now_ms);
                }
                Step::WriteSerial { bytes, uart } => {
                    let shown = String::from_utf8_lossy(&bytes);
                    self.events.push(format!("[verdict] {}/{} write-serial uart{uart} {:?}", self.idx + 1, self.verdict.steps.len(), shown));
                    cmds.push(VerdictCmd::Write { uart, bytes });
                    self.advance(now_ms);
                }
                Step::Control(c) => {
                    match c {
                        Control::Reset => {
                            self.events.push(format!("[verdict] {}/{} control reset", self.idx + 1, self.verdict.steps.len()));
                            cmds.push(VerdictCmd::Reset);
                        }
                        Control::Stop => {
                            self.events.push(format!("[verdict] {}/{} control stop: verdict passed", self.idx + 1, self.verdict.steps.len()));
                            self.end = Some(VerdictEnd::Pass("control: stop".into()));
                            break;
                        }
                        Control::HeapMark(name) => {
                            let label = name.unwrap_or_else(|| { self.mark_seq += 1; format!("mark{}", self.mark_seq) });
                            self.events.push(format!("[verdict] {}/{} control heap-mark {label}", self.idx + 1, self.verdict.steps.len()));
                            cmds.push(VerdictCmd::HeapMark(Some(label)));
                        }
                        Control::HeapReport => {
                            self.events.push(format!("[verdict] {}/{} control heap-report", self.idx + 1, self.verdict.steps.len()));
                            cmds.push(VerdictCmd::HeapReport);
                        }
                    }
                    self.advance(now_ms);
                }
            }
        }
        cmds
    }
}

fn fmt_dur(d: Duration) -> String {
    if d.as_millis().is_multiple_of(1000) { format!("{}s", d.as_secs()) } else { format!("{}ms", d.as_millis()) }
}

// --------------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn pv(text: &str) -> Verdict { parse(text).unwrap() }

    #[test]
    fn detects_only_top_level_steps() {
        assert!(looks_like_verdict("name: x\nsteps:\n  - delay: 1ms\n"));
        assert!(looks_like_verdict("steps: []\n"));
        assert!(!looks_like_verdict("0.1 uart0 steps: nothing\n"));
        assert!(!looks_like_verdict("  steps:\n")); // indented: a legacy line, not top-level
    }

    #[test]
    fn parses_full_schema() {
        let v = pv(r#"
# a comment
name: demo
timeout: 7s
fail-text:
  - "Guru Meditation"
  - abort()
steps:
  - wait-serial: "boot"
    timeout: 2s
  - write-serial: "help\n"
    uart: 0
  - delay: 250ms
  - control: reset
  - control: heap-mark after-boot
  - control: heap-report
"#);
        assert_eq!(v.name.as_deref(), Some("demo"));
        assert_eq!(v.timeout, Some(Duration::from_secs(7)));
        assert_eq!(v.fail_text, ["Guru Meditation", "abort()"]);
        assert_eq!(v.steps.len(), 6);
        assert!(matches!(&v.steps[0], Step::WaitSerial { text, timeout: Some(t) } if text == "boot" && *t == Duration::from_secs(2)));
        assert!(matches!(&v.steps[1], Step::WriteSerial { uart: 0, bytes } if bytes == b"help\n"));
        assert!(matches!(&v.steps[2], Step::Delay(d) if *d == Duration::from_millis(250)));
        assert_eq!(v.steps[3], Step::Control(Control::Reset));
        assert_eq!(v.steps[4], Step::Control(Control::HeapMark(Some("after-boot".into()))));
        assert_eq!(v.steps[5], Step::Control(Control::HeapReport));
    }

    #[test]
    fn plain_scalars_and_inline_fail_text() {
        let v = pv("steps:\n  - wait-serial: READY\nfail-text: ERROR\n");
        assert_eq!(v.steps[0], Step::WaitSerial { text: "READY".into(), timeout: None });
        assert_eq!(v.fail_text, ["ERROR"]);
    }

    #[test]
    fn rejects_bad_schema_with_step_numbers() {
        for bad in [
            "name: x\n",                                  // no steps
            "steps: []",                                  // empty steps
            "steps:\n  - frobnicate: x\n",                // unknown action
            "steps:\n  - wait-serial: \"\"\n",            // empty wait
            "steps:\n  - delay: soon\n",                  // bad duration
            "steps:\n  - write-serial: hi\n    bog: 1\n",// unknown option? actually extra sibling
            "steps:\n  - control: explode\n",             // bad control
            "steps:\n  - delay: 1ms\n    timeout: 2s\n", // timeout on non-wait
        ] {
            assert!(parse(bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn runner_happy_path_writes_and_passes() {
        let v = pv("steps:\n  - wait-serial: READY\n  - write-serial: hi\n  - delay: 10ms\n");
        let mut r = VerdictRunner::new(v, &[], Some(Duration::from_secs(5)), 0);
        // Nothing yet: wait blocks.
        assert!(r.poll(0, b"boot... ").is_empty());
        assert!(r.end.is_none());
        // Serial split across two polls still matches.
        assert!(r.poll(1, b"REA").is_empty());
        let cmds = r.poll(2, b"DY\n");
        // wait matched; write emitted in the same cascade; delay now blocks.
        assert_eq!(cmds, [VerdictCmd::Write { uart: 0, bytes: b"hi".to_vec() }]);
        assert!(r.end.is_none());
        assert!(r.blocked());
        // Delay not elapsed.
        assert!(r.poll(5, b"").is_empty());
        assert!(r.end.is_none());
        // Delay elapsed: cascade reaches the end and passes.
        let cmds = r.poll(20, b"");
        assert!(cmds.is_empty());
        assert_eq!(r.end, Some(VerdictEnd::Pass("all 3 verdict steps completed".into())));
    }

    #[test]
    fn runner_fail_text_wins_and_splits_across_polls() {
        let v = pv("fail-text: PANIC\nsteps:\n  - wait-serial: ok\n");
        let mut r = VerdictRunner::new(v, &["abort".into()], None, 0);
        r.poll(0, b"run PA");
        let cmds = r.poll(1, b"NIC now");
        assert!(cmds.is_empty());
        assert!(matches!(r.end, Some(VerdictEnd::Fail(_))));
        // A CLI fail-text split across chunks is caught too.
        let v2 = pv("steps:\n  - delay: 1s\n");
        let mut r2 = VerdictRunner::new(v2, &["abort".into()], None, 0);
        r2.poll(0, b"abor");
        assert!(r2.end.is_none());
        r2.poll(1, b"t!");
        assert!(matches!(r2.end, Some(VerdictEnd::Fail(_))));
    }

    #[test]
    fn runner_wait_timeout_and_overall_timeout_codes() {
        let v = pv("steps:\n  - wait-serial: never\n    timeout: 50ms\n");
        let mut r = VerdictRunner::new(v, &[], Some(Duration::from_secs(10)), 0);
        r.poll(0, b"");
        r.poll(40, b"noise");
        assert!(r.end.is_none());
        r.poll(60, b"more");
        assert!(matches!(r.end, Some(VerdictEnd::Timeout(_))));
        // Overall budget (YAML timeout) bounds a long delay list.
        let v = pv("timeout: 100ms\nsteps:\n  - delay: 10s\n");
        let mut r = VerdictRunner::new(v, &[], None, 0);
        r.poll(0, b"");
        r.poll(150, b"");
        assert!(matches!(r.end, Some(VerdictEnd::Timeout(_))));
    }

    #[test]
    fn runner_control_stop_and_reset() {
        let v = pv("steps:\n  - control: reset\n  - control: stop\n");
        let mut r = VerdictRunner::new(v, &[], None, 0);
        let cmds = r.poll(0, b"");
        assert_eq!(cmds, [VerdictCmd::Reset]);
        assert_eq!(r.end, Some(VerdictEnd::Pass("control: stop".into())));
    }

    #[test]
    fn runner_heap_mark_commands_carry_labels() {
        let v = pv("steps:\n  - control: heap-mark\n  - control: heap-mark after\n  - control: heap-report\n");
        let mut r = VerdictRunner::new(v, &[], None, 0);
        let cmds = r.poll(0, b"");
        assert_eq!(cmds, [
            VerdictCmd::HeapMark(Some("mark1".into())),
            VerdictCmd::HeapMark(Some("after".into())),
            VerdictCmd::HeapReport,
        ]);
        assert!(matches!(r.end, Some(VerdictEnd::Pass(_))));
    }

    #[test]
    fn yaml_parser_handles_nested_and_comments() {
        let y = parse_yaml("# c\nsteps:\n  - wait-serial: \"x # not comment\"\n    timeout: 1s\n").unwrap();
        let s = y.get("steps").and_then(Yaml::seq).unwrap();
        assert_eq!(s[0].get("wait-serial").and_then(Yaml::as_str), Some("x # not comment"));
        assert_eq!(s[0].get("timeout").and_then(Yaml::as_str), Some("1s"));
    }
}
