//! Tokens per day and per model from the Claude Code history on this computer.
//! Only the id, time, model and token counts of a reply are kept, never its text.

use chrono::{DateTime, Days, Local, NaiveDate};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const DAYS: u64 = 7;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// The last seven days, oldest first; the last one is today.
    pub days: Vec<(NaiveDate, u64)>,
    /// Most used first.
    pub models: Vec<(String, u64)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Reply {
    day: NaiveDate,
    model: String,
    tokens: u64,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: String,
    timestamp: String,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    id: String,
    model: String,
    usage: Tokens,
}

#[derive(Deserialize)]
struct Tokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
}

fn parse_line(line: &[u8]) -> Option<(String, Reply)> {
    // Most of a history is text and tool output; do not parse what cannot match.
    let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
    if !has(b"\"output_tokens\"") {
        return None;
    }
    let l: Line = serde_json::from_slice(line).ok()?;
    if l.kind != "assistant" || l.message.model.starts_with('<') {
        return None;
    }
    let day = DateTime::parse_from_rfc3339(&l.timestamp)
        .ok()?
        .with_timezone(&Local)
        .date_naive();
    let u = &l.message.usage;
    let tokens = [
        u.input_tokens,
        u.output_tokens,
        u.cache_read_input_tokens,
        u.cache_creation_input_tokens,
    ]
    .into_iter()
    .flatten()
    .fold(0, u64::saturating_add);
    let id = format!("{}/{}", l.message.id, l.request_id.unwrap_or_default());
    let model = l.message.model;
    Some((id, Reply { day, model, tokens }))
}

/// A reply is written once per content block and copied into forked chats:
/// the same id counts once, with its largest (final) numbers.
fn merge(into: &mut HashMap<String, Reply>, id: &str, r: &Reply) {
    match into.get_mut(id) {
        Some(old) => {
            old.day = old.day.min(r.day);
            if r.tokens > old.tokens {
                old.tokens = r.tokens;
                old.model.clone_from(&r.model);
            }
        }
        None => {
            into.insert(id.to_string(), r.clone());
        }
    }
}

#[derive(Default)]
struct Seen {
    /// Everything before this byte is already counted.
    offset: u64,
    replies: HashMap<String, Reply>,
}

/// Remembers how far each file was read, so a refresh only reads what was added.
pub struct Reader {
    root: PathBuf,
    files: HashMap<PathBuf, Seen>,
}

impl Reader {
    pub fn new(root: PathBuf) -> Reader {
        Reader {
            root,
            files: HashMap::new(),
        }
    }

    pub fn read(&mut self, today: NaiveDate) -> Usage {
        let start = today - Days::new(DAYS - 1);
        let mut paths = Vec::new();
        collect(&self.root, start, &mut paths);
        self.files.retain(|p, _| paths.contains(p));
        for path in paths {
            let seen = self.files.entry(path.clone()).or_default();
            // A file that cannot be read now is tried again next time.
            let _ = read_new(&path, seen);
            seen.replies.retain(|_, r| r.day >= start);
        }
        let mut replies = HashMap::new();
        for seen in self.files.values() {
            for (id, r) in &seen.replies {
                merge(&mut replies, id, r);
            }
        }
        summarize(replies.values(), start, today)
    }
}

fn collect(dir: &Path, start: NaiveDate, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, start, out);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            let recent = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| DateTime::<Local>::from(t).date_naive() >= start);
            if recent {
                out.push(path);
            }
        }
    }
}

fn read_new(path: &Path, seen: &mut Seen) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() < seen.offset {
        *seen = Seen::default();
    }
    file.seek(SeekFrom::Start(seen.offset))?;
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        // Without its line break the last line is still being written.
        if n == 0 || line.last() != Some(&b'\n') {
            return Ok(());
        }
        seen.offset += n as u64;
        if let Some((id, reply)) = parse_line(&line) {
            merge(&mut seen.replies, &id, &reply);
        }
    }
}

fn summarize<'a>(
    replies: impl Iterator<Item = &'a Reply>,
    start: NaiveDate,
    today: NaiveDate,
) -> Usage {
    let mut days: Vec<(NaiveDate, u64)> = start
        .iter_days()
        .take_while(|d| *d <= today)
        .map(|d| (d, 0))
        .collect();
    let mut models: HashMap<String, u64> = HashMap::new();
    for r in replies.filter(|r| r.tokens > 0) {
        if let Some(day) = days.iter_mut().find(|(d, _)| *d == r.day) {
            day.1 += r.tokens;
            *models.entry(model_name(&r.model)).or_default() += r.tokens;
        }
    }
    let mut models: Vec<_> = models.into_iter().collect();
    models.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Usage { days, models }
}

/// `claude-opus-5-6` → `Opus 5.6`, `claude-3-5-sonnet-20241022` → `Sonnet 3.5`.
pub fn model_name(id: &str) -> String {
    let base = id.split(['[', '@']).next().unwrap_or(id);
    let Some(rest) = base.strip_prefix("claude-") else {
        return id.to_string();
    };
    let (numbers, words): (Vec<&str>, Vec<&str>) = rest
        .split('-')
        .filter(|p| !(p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit())))
        .partition(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let Some(family) = words.first().filter(|w| !w.is_empty()) else {
        return id.to_string();
    };
    let name = family[..1].to_uppercase() + &family[1..];
    format!("{name} {}", numbers.join(".")).trim_end().into()
}

/// 1234 → `1.2K`, 36_700_000 → `36.7M`.
pub fn compact(n: u64) -> String {
    for (size, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if n >= size {
            let s = format!("{:.1}", n as f64 / size as f64);
            return format!("{}{suffix}", s.strip_suffix(".0").unwrap_or(&s));
        }
    }
    n.to_string()
}

const EVERY: std::time::Duration = std::time::Duration::from_secs(180);

/// Reads the history at start, every three minutes and when the popup asks for it.
pub fn spawn(app: tauri::AppHandle) {
    use tauri::Manager;
    tauri::async_runtime::spawn(async move {
        let mut reader = Reader::new(crate::credentials::config_dir().join("projects"));
        loop {
            let work = tauri::async_runtime::spawn_blocking(move || {
                let usage = reader.read(Local::now().date_naive());
                (reader, usage)
            });
            let Ok((back, usage)) = work.await else {
                return;
            };
            reader = back;
            let shared = app.state::<crate::Shared>();
            shared.state.lock().unwrap().usage = Some(usage);
            crate::popup::emit_state(&app);
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {}
                _ = shared.history_refresh.notified() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn today() -> NaiveDate {
        Local::now().date_naive()
    }

    fn line(id: &str, days_ago: u64, model: &str, output: u64) -> String {
        let day = today() - Days::new(days_ago);
        let noon = day.and_hms_opt(12, 0, 0).unwrap();
        let ts = noon.and_local_timezone(Local).unwrap().to_rfc3339();
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","requestId":"r-{id}","message":{{"id":"{id}","model":"{model}","content":[],"usage":{{"input_tokens":1,"output_tokens":{output},"cache_read_input_tokens":100,"cache_creation_input_tokens":null}}}}}}"#
        ) + "\n"
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("cut-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("project/sub")).unwrap();
            Dir(d)
        }
        fn append(&self, file: &str, text: &str) {
            let mut f = File::options()
                .create(true)
                .append(true)
                .open(self.0.join(file))
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_days_and_models() {
        let d = Dir::new("days");
        d.append("project/a.jsonl", &line("1", 0, "claude-opus-5-6", 9));
        d.append("project/a.jsonl", "{\"type\":\"user\"}\nnot json\n");
        d.append("project/a.jsonl", &line("2", 6, "claude-fable-5-2", 899));
        d.append("project/a.jsonl", &line("3", 7, "claude-opus-5-6", 5000));
        d.append("project/sub/b.jsonl", &line("4", 0, "<synthetic>", 7));
        let u = Reader::new(d.0.clone()).read(today());
        assert_eq!(u.days.len(), 7);
        assert_eq!(u.days[0], (today() - Days::new(6), 1000));
        assert_eq!(u.days[6], (today(), 110));
        assert_eq!(
            u.models,
            vec![("Fable 5.2".into(), 1000), ("Opus 5.6".into(), 110)]
        );
    }

    #[test]
    fn repeated_replies_count_once_with_final_numbers() {
        let d = Dir::new("repeat");
        d.append("project/a.jsonl", &line("1", 0, "claude-opus-5-6", 0));
        d.append("project/a.jsonl", &line("1", 0, "claude-opus-5-6", 399));
        d.append("project/fork.jsonl", &line("1", 0, "claude-opus-5-6", 399));
        let u = Reader::new(d.0.clone()).read(today());
        assert_eq!(u.days[6].1, 500);
    }

    #[test]
    fn reads_only_what_was_added() {
        let d = Dir::new("append");
        let mut r = Reader::new(d.0.clone());
        d.append("project/a.jsonl", &line("1", 0, "claude-opus-5-6", 9));
        assert_eq!(r.read(today()).days[6].1, 110);
        let next = line("2", 0, "claude-opus-5-6", 19);
        let (half, rest) = next.split_at(60);
        d.append("project/a.jsonl", half);
        assert_eq!(r.read(today()).days[6].1, 110);
        d.append("project/a.jsonl", rest);
        assert_eq!(r.read(today()).days[6].1, 230);
        std::fs::write(d.0.join("project/a.jsonl"), line("3", 0, "x", 4)).unwrap();
        assert_eq!(r.read(today()).days[6].1, 105);
        std::fs::remove_file(d.0.join("project/a.jsonl")).unwrap();
        assert_eq!(r.read(today()).days[6].1, 0);
    }

    #[test]
    fn missing_folder_is_empty() {
        let u = Reader::new("does/not/exist".into()).read(today());
        assert_eq!(u.days.len(), 7);
        assert!(u.models.is_empty());
    }

    #[test]
    fn model_names() {
        for (id, name) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("claude-sonnet-5", "Sonnet 5"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5"),
            ("claude-opus-5-6[1m]", "Opus 5.6"),
            ("claude-", "claude-"),
            ("other-model", "other-model"),
        ] {
            assert_eq!(model_name(id), name);
        }
    }

    #[test]
    fn compact_numbers() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_234), "1.2K");
        assert_eq!(compact(36_700_000), "36.7M");
        assert_eq!(compact(2_000_000_000), "2B");
    }

    /// `cargo test --release local_history -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real history of this computer"]
    fn local_history() {
        let mut r = Reader::new(crate::credentials::config_dir().join("projects"));
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let u = r.read(today());
            println!("{:?} {u:?}", t.elapsed());
        }
    }
}
