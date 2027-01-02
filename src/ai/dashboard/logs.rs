//! 本机 Pi / Claude / Codex 日志用量扫描。
//!
//! 只读三家日志的用量与时间等必要元数据，不保留对话内容、完整路径或会话正文。
//! 文件按字节偏移增量读取，游标与解析结果缓存到数据目录下的独立 JSON 文件，
//! 不改主库 doggy.db。扫描结果只含 `Row`（`local = false`）。
mod codex;
#[cfg(test)]
mod tests;

use super::Row;
use codex::{CodexScanCtx, discover_codex, read_codex_log};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const CACHE_VERSION: u32 = 1;
const CODEX_STATE_VERSION: u32 = 1;
const TAIL_BYTES: u64 = 4096;

const PI_NEEDLES: &[&[u8]] = &[b"\"usage\"", b"\"model_change\"", b"\"session\""];
const CLAUDE_NEEDLES: &[&[u8]] = &[b"\"usage\""];
/// 扫描三家本机日志，返回去重后的外部记录与不含路径/内容的简明错误。
pub(super) fn scan() -> Result<(Vec<Row>, Vec<String>), String> {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let home = dirs::home_dir().ok_or_else(|| "找不到用户目录".to_string())?;
    let sources = resolve_sources(&home, &env);
    let cache_path = default_cache_path(&env).ok_or_else(|| "找不到用量缓存目录".to_string())?;
    scan_sources(&sources, &cache_path)
}

#[derive(Clone)]
pub(crate) struct Sources {
    pub(crate) pi_sessions: PathBuf,
    pub(crate) claude_projects: PathBuf,
    pub(crate) codex_home: PathBuf,
}

/// 供会话导入复用的只读日志文件，只带 Agent 与路径，不碰用量缓存。
pub(crate) struct LogFile {
    pub(crate) agent: &'static str,
    pub(crate) path: PathBuf,
}

fn resolve_relative(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

fn resolve_sources(home: &Path, env: &impl Fn(&str) -> Option<String>) -> Sources {
    // Pi：优先 PI_CODING_AGENT_SESSION_DIR，其次 agent 目录里的 settings.json sessionDir。
    let agent_dir = env("PI_CODING_AGENT_DIR")
        .map(|v| resolve_relative(home, &v))
        .unwrap_or_else(|| home.join(".pi/agent"));
    let pi_sessions = if let Some(raw) = env("PI_CODING_AGENT_SESSION_DIR") {
        resolve_relative(home, &raw)
    } else {
        let settings = fs::read_to_string(agent_dir.join("settings.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<PiSettings>(&raw).ok())
            .and_then(|s| s.session_dir)
            .filter(|v| !v.trim().is_empty());
        settings
            .map(|v| resolve_relative(&agent_dir, &v))
            .unwrap_or_else(|| agent_dir.join("sessions"))
    };
    let claude_config = env("CLAUDE_CONFIG_DIR")
        .map(|v| resolve_relative(home, &v))
        .unwrap_or_else(|| home.join(".claude"));
    let codex_home = env("CODEX_HOME")
        .map(|v| resolve_relative(home, &v))
        .unwrap_or_else(|| home.join(".codex"));
    Sources {
        pi_sessions,
        claude_projects: claude_config.join("projects"),
        codex_home,
    }
}

fn import_files_from_sources(sources: &Sources) -> (Vec<LogFile>, Vec<String>) {
    let mut problems = Problems::default();
    let mut out = Vec::new();
    // Pi 与 Claude 只有项目目录下第一层的日志是日常会话，子代理目录属于内部记录。
    for path in discover_pi(&sources.pi_sessions, &mut problems) {
        if is_import_session_root(&sources.pi_sessions, &path) {
            out.push(LogFile { agent: "pi", path });
        }
    }
    for path in discover_claude(&sources.claude_projects, &mut problems) {
        if is_import_session_root(&sources.claude_projects, &path) {
            out.push(LogFile { agent: "claude", path });
        }
    }
    for file in discover_codex(&sources.codex_home, &mut problems) {
        out.push(LogFile { agent: "codex", path: file.path });
    }
    (out, problems.messages())
}

fn is_import_session_root(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .is_ok_and(|rel| rel.components().count() == 2)
}

/// 会话导入用的只读发现，沿用用量扫描的目录解析与安全遍历。
#[cfg(not(test))]
pub(crate) fn import_files() -> Result<(Vec<LogFile>, Vec<String>), String> {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let home = dirs::home_dir().ok_or_else(|| "找不到用户目录".to_string())?;
    let sources = resolve_sources(&home, &env);
    Ok(import_files_from_sources(&sources))
}

#[cfg(test)]
pub(crate) fn import_files_in(sources: &Sources) -> (Vec<LogFile>, Vec<String>) {
    import_files_from_sources(sources)
}

fn default_cache_path(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    // 与 src/store.rs 的打开规则保持一致：优先 DOGGY_DATA_DIR，否则系统数据目录。
    let dir = env("DOGGY_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("doggy-toolbox-rust")))?;
    Some(dir.join("usage-cache.json"))
}

#[derive(Deserialize, Default)]
struct PiSettings {
    #[serde(rename = "sessionDir")]
    session_dir: Option<String>,
}

#[derive(Default)]
struct Problems {
    pi_failed: u64,
    claude_failed: u64,
    codex_failed: u64,
    codex_deferred: u64,
    codex_zst: u64,
    dir_failed: u64,
    cache_invalid: bool,
    cache_save: bool,
}

impl Problems {
    fn messages(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.pi_failed > 0 {
            out.push(format!("Pi 有 {} 个日志文件读取失败", self.pi_failed));
        }
        if self.claude_failed > 0 {
            out.push(format!(
                "Claude 有 {} 个日志文件读取失败",
                self.claude_failed
            ));
        }
        if self.codex_failed > 0 {
            out.push(format!("Codex 有 {} 个日志文件读取失败", self.codex_failed));
        }
        if self.codex_deferred > 0 {
            out.push(format!(
                "Codex 有 {} 个日志文件暂未就绪",
                self.codex_deferred
            ));
        }
        if self.codex_zst > 0 {
            out.push(format!("Codex 有 {} 个压缩日志未读取", self.codex_zst));
        }
        if self.dir_failed > 0 {
            out.push(format!("有 {} 个日志目录无法读取", self.dir_failed));
        }
        if self.cache_invalid {
            out.push("用量缓存无法解析，已重建".into());
        }
        if self.cache_save {
            out.push("用量缓存保存失败".into());
        }
        out
    }
}

// 缓存模型：键为文件绝对路径的哈希，不落完整路径；行内也保留内部去重键。
#[derive(Serialize, Deserialize, Default)]
struct Cache {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    files: BTreeMap<String, FileCache>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct FileCache {
    #[serde(default)]
    agent: String,
    size: u64,
    mtime: u64,
    offset: u64,
    tail: u64,
    #[serde(default)]
    rows: Vec<CachedRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pi: Option<PiState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude: Option<ClaudeState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex: Option<CodexState>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedRow {
    key: RowKey,
    row: Row,
    #[serde(default)]
    stopped: bool,
    #[serde(default)]
    cache_write_1h: u64,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct PiState {
    project: String,
    model: String,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct ClaudeState {}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
struct Tokens {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct PendingUsage {
    key: RowKey,
    usage: Tokens,
    at: i64,
    model: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct UnmodeledRow {
    key: RowKey,
    delta: Tokens,
    at: i64,
    #[serde(default)]
    requests: Option<u64>,
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ParentKind {
    #[default]
    None,
    Parent,
    Continuation,
    Deferred,
}

#[derive(Clone, Serialize, Deserialize)]
struct CodexState {
    #[serde(default)]
    v: u32,
    meta_seen: bool,
    thread_id: Option<String>,
    project: String,
    cutoff_ns: Option<u64>,
    parent_kind: ParentKind,
    parent_id: Option<String>,
    history_base_id: Option<String>,
    model: String,
    n: u64,
    high_water: Option<Tokens>,
    #[serde(default)]
    by_source: BTreeMap<String, String>,
    previous: Option<String>,
    pending: Option<PendingUsage>,
    #[serde(default)]
    unmodeled: Vec<UnmodeledRow>,
    replay_open: bool,
    replay_pos: usize,
    last_at_ms: Option<i64>,
}

impl Default for CodexState {
    fn default() -> Self {
        Self {
            v: CODEX_STATE_VERSION,
            meta_seen: false,
            thread_id: None,
            project: String::new(),
            cutoff_ns: None,
            parent_kind: ParentKind::None,
            parent_id: None,
            history_base_id: None,
            model: String::new(),
            n: 0,
            high_water: None,
            by_source: BTreeMap::new(),
            previous: None,
            pending: None,
            unmodeled: Vec::new(),
            replay_open: false,
            replay_pos: 0,
            last_at_ms: None,
        }
    }
}

#[derive(Clone, Copy)]
enum ScanErr {
    Deferred,
    Failed,
}

// 直接按缓存里的 32 字节比较，避免每条键单独分配，也不必在复读时解析十六进制。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Deserialize)]
#[serde(try_from = "String")]
struct RowKey([u8; 32]);

impl TryFrom<String> for RowKey {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.as_bytes()
            .try_into()
            .map(Self)
            .map_err(|_| "用量缓存键长度不正确")
    }
}

impl Serialize for RowKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // 构造入口只有格式化的十六进制文本与完整的 UTF-8 缓存键。
        serializer.serialize_str(std::str::from_utf8(&self.0).unwrap())
    }
}

fn path_key(path: &Path) -> String {
    String::from_utf8(row_key(&path.to_string_lossy()).0.to_vec()).unwrap()
}

fn row_key(raw: &str) -> RowKey {
    let hash = Sha256::digest(raw.as_bytes());
    let value = u128::from_be_bytes(hash[..16].try_into().unwrap());
    let mut key = [0; 32];
    write!(&mut key[..], "{value:032x}").unwrap();
    RowKey(key)
}

fn file_mtime_ns(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn tail_hash(path: &Path, offset: u64) -> Result<u64, ScanErr> {
    if offset == 0 {
        return Ok(0);
    }
    let start = offset.saturating_sub(TAIL_BYTES);
    let need = (offset - start) as usize;
    let mut file = File::open(path).map_err(|_| ScanErr::Failed)?;
    file.seek(SeekFrom::Start(start))
        .map_err(|_| ScanErr::Failed)?;
    let mut buf = vec![0u8; need];
    file.read_exact(&mut buf).map_err(|_| ScanErr::Failed)?;
    Ok(hash_bytes(&buf))
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 单次扫描判断是否命中任一引号包裹的关键字，避免 windows 对整行反复扫描。
fn holds_any(line: &[u8], needles: &[&[u8]]) -> bool {
    if needles.is_empty() {
        return true;
    }
    if needles.iter().all(|n| n.first() == Some(&b'"')) {
        let mut cursor = 0;
        while cursor < line.len() {
            let Some(offset) = line[cursor..].iter().position(|&b| b == b'"') else {
                return false;
            };
            let start = cursor + offset;
            let rest = &line[start..];
            if needles.iter().any(|needle| rest.starts_with(needle)) {
                return true;
            }
            cursor = start + 1;
        }
        return false;
    }
    // 兜底走标准库子串搜索；当前三家日志的关键字常量都命中上面的单遍分支。
    std::str::from_utf8(line).is_ok_and(|text| {
        needles.iter().any(|needle| {
            std::str::from_utf8(needle).is_ok_and(|part| !part.is_empty() && text.contains(part))
        })
    })
}

/// 读取 `[start, size)` 内的完整行；半行留到下次扫描。回调只接收命中的行。
fn for_each_line(
    path: &Path,
    start: u64,
    size: u64,
    needles: Option<&[&[u8]]>,
    include_tail: bool,
    mut f: impl FnMut(&[u8], u64) -> Result<(), ScanErr>,
) -> Result<u64, ScanErr> {
    let mut file = File::open(path).map_err(|_| ScanErr::Failed)?;
    file.seek(SeekFrom::Start(start))
        .map_err(|_| ScanErr::Failed)?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut limited = (&mut reader).take(size.saturating_sub(start));
    let mut offset = start;
    let mut buf = Vec::with_capacity(4096);
    loop {
        buf.clear();
        let read = limited
            .read_until(b'\n', &mut buf)
            .map_err(|_| ScanErr::Failed)?;
        if read == 0 {
            break;
        }
        let complete = buf.last() == Some(&b'\n');
        if !complete && !include_tail {
            break;
        }
        let end = offset + read as u64;
        let mut line_end = if complete { buf.len() - 1 } else { buf.len() };
        if line_end > 0 && buf[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let line = &buf[..line_end];
        if needles.is_none_or(|list| holds_any(line, list)) {
            f(line, end)?;
        }
        offset = end;
        if !complete {
            break;
        }
    }
    Ok(offset)
}

fn load_cache(path: &Path, problems: &mut Problems) -> (Cache, bool) {
    let default = || Cache {
        version: CACHE_VERSION,
        files: BTreeMap::new(),
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return (default(), false),
    };
    // 直接流式反序列化，避免同时持有整份缓存 JSON 字符串与解析后的结构。
    match serde_json::from_reader::<_, Cache>(BufReader::new(file)) {
        Ok(cache) if cache.version == CACHE_VERSION => (cache, false),
        Ok(_) => (default(), false),
        Err(_) => {
            problems.cache_invalid = true;
            (default(), true)
        }
    }
}

fn save_cache(path: &Path, cache: &Cache) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(dir)
        .map_err(|e| e.to_string())?;
    let tmp = tempfile::Builder::new()
        .prefix(".usage-cache-")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    let mut writer = BufWriter::new(tmp.as_file());
    // 流式写出，避免额外生成一份全量 JSON 字符串。
    serde_json::to_writer(&mut writer, cache).map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    drop(writer);
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

fn project_name(cwd: Option<&str>) -> String {
    let Some(raw) = cwd.map(str::trim).filter(|v| !v.is_empty()) else {
        return String::new();
    };
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

fn normalize_model(raw: &str) -> String {
    let mut model = raw.trim().to_lowercase();
    const TAG_WORDS: &[&str] = &[
        "extra-high",
        "x-high",
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "persistent",
        "thinking",
        "tiered",
        "none",
        "off",
    ];
    for _ in 0..3 {
        let trimmed = model.trim_end();
        if trimmed.ends_with(']') {
            if let Some(idx) = trimmed.rfind('[') {
                model = trimmed[..idx].trim_end().to_string();
                continue;
            }
        }
        if trimmed.ends_with(')') {
            if let Some(idx) = trimmed.rfind('(') {
                let inside = trimmed[idx + 1..trimmed.len() - 1].trim();
                if TAG_WORDS.contains(&inside) {
                    model = trimmed[..idx].trim_end().to_string();
                    continue;
                }
            }
        }
        break;
    }
    let parts: Vec<&str> = model.split('/').filter(|p| !p.is_empty()).collect();
    let mut last = parts.last().copied().unwrap_or("");
    const EFFORTS: &[&str] = &[
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "x-high",
        "extra-high",
        "max",
        "persistent",
        "none",
        "off",
    ];
    if parts.len() > 1 && EFFORTS.contains(&last) {
        last = parts[parts.len() - 2];
    }
    let mut out = last.to_string();
    if let Some(base) = strip_date_suffix(&out) {
        out = base;
    }
    if out == "gemini-4-helium" {
        out = "gemini-helium".into();
    }
    out
}

fn strip_date_suffix(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if bytes.len() >= 9 && bytes[bytes.len() - 9] == b'-' {
        let tail = &value[value.len() - 8..];
        if tail.bytes().all(|b| b.is_ascii_digit()) {
            return Some(value[..value.len() - 9].to_string());
        }
    }
    if bytes.len() >= 11 && bytes[bytes.len() - 11] == b'-' {
        let tail = &value[value.len() - 10..];
        if tail.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        }) {
            return Some(value[..value.len() - 11].to_string());
        }
    }
    None
}

fn better_row(next: &CachedRow, stored: &CachedRow) -> bool {
    if next.stopped != stored.stopped {
        return next.stopped;
    }
    if next.row.output != stored.row.output {
        return next.row.output > stored.row.output;
    }
    let next_total = next
        .row
        .input
        .saturating_add(next.row.output)
        .saturating_add(next.row.read)
        .saturating_add(next.row.write);
    let stored_total = stored
        .row
        .input
        .saturating_add(stored.row.output)
        .saturating_add(stored.row.read)
        .saturating_add(stored.row.write);
    if next_total != stored_total {
        return next_total > stored_total;
    }
    if next.cache_write_1h != stored.cache_write_1h {
        return next.cache_write_1h > stored.cache_write_1h;
    }
    if stored.row.model.is_empty() && !next.row.model.is_empty() {
        return true;
    }
    if stored.row.project.is_empty() && !next.row.project.is_empty() {
        return true;
    }
    stored.row.cost.is_none() && next.row.cost.is_some()
}

fn upsert_row(rows: &mut HashMap<RowKey, CachedRow>, row: CachedRow) {
    use std::collections::hash_map::Entry;
    match rows.entry(row.key) {
        Entry::Occupied(mut slot) => {
            if better_row(&row, slot.get()) {
                slot.insert(row);
            }
        }
        Entry::Vacant(slot) => {
            slot.insert(row);
        }
    }
}

fn cached_map(rows: Vec<CachedRow>) -> HashMap<RowKey, CachedRow> {
    rows.into_iter().map(|row| (row.key, row)).collect()
}

fn sorted_rows(map: HashMap<RowKey, CachedRow>) -> Vec<CachedRow> {
    let mut rows: Vec<CachedRow> = map.into_values().collect();
    rows.sort_unstable_by(|a, b| a.key.cmp(&b.key));
    rows
}

fn parse_rfc3339_ns(raw: &str) -> Option<u64> {
    let parsed = chrono::DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .or_else(|| {
            let mut fixed = raw.trim().to_string();
            if matches!(fixed.get(10..11), Some(" ") | Some("t")) {
                fixed.replace_range(10..11, "T");
            }
            if fixed.ends_with('z') {
                fixed.pop();
                fixed.push('Z');
            }
            chrono::DateTime::parse_from_rfc3339(&fixed).ok()
        })?;
    let ns = parsed.timestamp_nanos_opt()?;
    u64::try_from(ns).ok()
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    parse_rfc3339_ns(raw).map(|ns| (ns / 1_000_000) as i64)
}

fn ms_to_ts(ms: i64) -> i64 {
    ms.max(0) / 1000
}

// ---------------------------------------------------------------------------
// 目录发现与文件遍历
// ---------------------------------------------------------------------------

fn is_missing(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn discover_pi(root: &Path, problems: &mut Problems) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_pi(root, &mut out, problems);
    out.sort();
    out
}

/// 递归遍历 Pi 会话目录；子代理日志在 project/父会话/run-id/run-0 四层目录下，不能限深。
fn walk_pi(dir: &Path, out: &mut Vec<PathBuf>, problems: &mut Problems) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_missing(&err) => return,
        Err(_) => {
            problems.dir_failed += 1;
            return;
        }
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_file() {
            if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                out.push(path);
            }
            continue;
        }
        if kind.is_dir() {
            walk_pi(&path, out, problems);
        }
    }
}

fn discover_claude(root: &Path, problems: &mut Problems) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let projects = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if is_missing(&err) => return out,
        Err(_) => {
            problems.dir_failed += 1;
            return out;
        }
    };
    for project in projects.flatten() {
        let Ok(kind) = project.file_type() else {
            continue;
        };
        if kind.is_symlink() || !kind.is_dir() {
            continue;
        }
        let dir = project.path();
        let Ok(entries) = fs::read_dir(&dir) else {
            problems.dir_failed += 1;
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_file() {
                if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    out.push(path);
                }
                continue;
            }
            if !kind.is_dir() {
                continue;
            }
            let subagents = path.join("subagents");
            let Ok(sub_entries) = fs::read_dir(&subagents) else {
                continue;
            };
            for sub in sub_entries.flatten() {
                let Ok(sub_kind) = sub.file_type() else {
                    continue;
                };
                if sub_kind.is_symlink() {
                    continue;
                }
                let sub_path = sub.path();
                if sub_kind.is_file() {
                    if sub_path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                        out.push(sub_path);
                    }
                    continue;
                }
                if sub_kind.is_dir() && sub.file_name().to_str() == Some("workflows") {
                    let Ok(workflows) = fs::read_dir(&sub_path) else {
                        continue;
                    };
                    for workflow in workflows.flatten() {
                        let Ok(workflow_kind) = workflow.file_type() else {
                            continue;
                        };
                        if workflow_kind.is_symlink() || !workflow_kind.is_dir() {
                            continue;
                        }
                        let Ok(files) = fs::read_dir(workflow.path()) else {
                            continue;
                        };
                        for file in files.flatten() {
                            let Ok(file_kind) = file.file_type() else {
                                continue;
                            };
                            if file_kind.is_symlink() || !file_kind.is_file() {
                                continue;
                            }
                            let file_path = file.path();
                            if file_path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                                out.push(file_path);
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// Pi
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct PiRecord {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    cwd: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "durationMs")]
    duration_ms: Option<f64>,
    model: Option<String>,
    #[serde(rename = "modelId")]
    model_id: Option<String>,
    message: Option<PiMessage>,
    usage: Option<PiUsage>,
    input: Option<i64>,
    output: Option<i64>,
    #[serde(rename = "cacheRead")]
    cache_read: Option<i64>,
    #[serde(rename = "cacheWrite")]
    cache_write: Option<i64>,
    reasoning: Option<i64>,
    cost: Option<PiCost>,
}

#[derive(Deserialize, Default)]
struct PiMessage {
    role: Option<String>,
    model: Option<String>,
    timestamp: Option<f64>,
    #[serde(rename = "durationMs")]
    duration_ms: Option<f64>,
    usage: Option<PiUsage>,
}

#[derive(Deserialize, Default)]
struct PiUsage {
    input: Option<i64>,
    output: Option<i64>,
    #[serde(rename = "cacheRead")]
    cache_read: Option<i64>,
    #[serde(rename = "cacheWrite")]
    cache_write: Option<i64>,
    reasoning: Option<i64>,
    cost: Option<PiCost>,
}

#[derive(Deserialize, Default, Clone)]
struct PiCost {
    total: Option<f64>,
    #[serde(rename = "totalFromProvider")]
    total_from_provider: Option<bool>,
}

struct ParsedPiUsage {
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    cost: Option<f64>,
    has_tokens: bool,
}

fn non_neg_u64(value: Option<i64>) -> Option<u64> {
    value.filter(|v| *v >= 0).map(|v| v as u64)
}

/// Pi 日志里的 `durationMs` 转毫秒；非有限或负值按缺失留空。
fn elapsed_ms_from(duration: Option<f64>) -> Option<u64> {
    duration
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value.round() as u64)
}

fn parse_pi_usage(usage: &PiUsage) -> Option<ParsedPiUsage> {
    let input = non_neg_u64(usage.input);
    let output = non_neg_u64(usage.output);
    let read = non_neg_u64(usage.cache_read);
    let write = non_neg_u64(usage.cache_write);
    let reasoning = non_neg_u64(usage.reasoning);
    let cost = usage.cost.as_ref().and_then(|c| {
        let total = c.total.filter(|v| v.is_finite() && *v >= 0.0)?;
        if total > 0.0 || c.total_from_provider == Some(true) {
            Some(total)
        } else {
            None
        }
    });
    if input.is_none()
        && output.is_none()
        && read.is_none()
        && write.is_none()
        && reasoning.is_none()
        && cost.is_none()
    {
        return None;
    }
    let has_tokens = input
        .unwrap_or(0)
        .saturating_add(output.unwrap_or(0))
        .saturating_add(read.unwrap_or(0))
        .saturating_add(write.unwrap_or(0))
        > 0;
    Some(ParsedPiUsage {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
        read: read.unwrap_or(0),
        write: write.unwrap_or(0),
        cost,
        has_tokens,
    })
}

fn pi_model_name(raw: Option<&str>) -> Option<String> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    let lower = value.to_lowercase();
    if lower == "unknown" || lower == "unknown/unknown" {
        return None;
    }
    Some(value.to_string())
}

fn parse_pi_times(
    entry: Option<&str>,
    message_ts: Option<f64>,
    duration: Option<f64>,
) -> Option<i64> {
    let entry_at = entry.and_then(parse_rfc3339_ms);
    let msg_at = message_ts
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.trunc() as i64);
    let dur = duration.filter(|v| v.is_finite() && *v >= 0.0);
    let mut sent = msg_at;
    let mut ended = entry_at;
    if sent.is_none() && ended.is_some() && dur.is_some() {
        sent = Some((ended.unwrap() as f64 - dur.unwrap()).round().max(0.0) as i64);
    }
    if ended.is_none() && sent.is_some() && dur.is_some() {
        ended = Some((sent.unwrap() as f64 + dur.unwrap()).round() as i64);
    }
    if let (Some(s), Some(e)) = (sent, ended) {
        if e < s {
            ended = Some(dur.map(|d| (s as f64 + d).round() as i64).unwrap_or(s));
        }
    }
    if sent.is_none() && ended.is_some() {
        sent = ended;
    }
    ended.or(sent)
}

fn handle_pi_record(
    rec: &PiRecord,
    line_end: u64,
    file_key: &str,
    fallback_at_ms: i64,
    state: &mut PiState,
    rows: &mut HashMap<RowKey, CachedRow>,
) {
    match rec.kind.as_deref() {
        Some("session") => {
            state.project = project_name(rec.cwd.as_deref());
        }
        Some("model_change") => {
            let model = pi_model_name(rec.model_id.as_deref())
                .or_else(|| pi_model_name(rec.model.as_deref()));
            if let Some(model) = model {
                state.model = normalize_model(&model);
            }
        }
        Some("message") => {
            let Some(message) = rec.message.as_ref() else {
                return;
            };
            if message.role.as_deref() != Some("assistant") {
                return;
            }
            let Some(usage) = message.usage.as_ref().and_then(parse_pi_usage) else {
                return;
            };
            if !usage.has_tokens {
                return;
            }
            let at_ms = parse_pi_times(
                rec.timestamp.as_deref(),
                message.timestamp,
                message.duration_ms,
            )
            .unwrap_or(fallback_at_ms);
            let model = pi_model_name(message.model.as_deref())
                .or_else(|| pi_model_name(Some(&state.model)))
                .map(|v| normalize_model(&v))
                .unwrap_or_default();
            let entry_id = rec.id.as_deref().map(str::trim).filter(|v| !v.is_empty());
            // 按 entry id + 完成时间跨会话去重：fork 复制出来的同一响应只留一条。
            let raw_key = match entry_id {
                Some(id) => format!("pi:{id}:{at_ms}"),
                None => format!("pi:line:{file_key}:{line_end}"),
            };
            let key = row_key(&raw_key);
            let row = Row {
                ts: ms_to_ts(at_ms),
                agent: "pi".into(),
                model,
                project: state.project.clone(),
                input: usage.input,
                output: usage.output,
                read: usage.read,
                write: usage.write,
                cost: usage.cost,
                requests: Some(1),
                elapsed_ms: elapsed_ms_from(message.duration_ms),
                outcome: None,
                local: false,
            };
            upsert_row(
                rows,
                CachedRow {
                    key,
                    row,
                    stopped: false,
                    cache_write_1h: 0,
                },
            );
        }
        Some("usage") => {
            let top = PiUsage {
                input: rec.input,
                output: rec.output,
                cache_read: rec.cache_read,
                cache_write: rec.cache_write,
                reasoning: rec.reasoning,
                cost: rec.cost.clone(),
            };
            let usage = rec
                .usage
                .as_ref()
                .and_then(parse_pi_usage)
                .or_else(|| parse_pi_usage(&top));
            let Some(usage) = usage else {
                return;
            };
            if !usage.has_tokens {
                return;
            }
            let at_ms = parse_pi_times(rec.timestamp.as_deref(), None, rec.duration_ms)
                .unwrap_or(fallback_at_ms);
            let model = pi_model_name(rec.model.as_deref())
                .or_else(|| pi_model_name(rec.model_id.as_deref()))
                .or_else(|| pi_model_name(Some(&state.model)))
                .map(|v| normalize_model(&v))
                .unwrap_or_default();
            let entry_id = rec.id.as_deref().map(str::trim).filter(|v| !v.is_empty());
            let raw_key = match entry_id {
                Some(id) => format!("pi:u:{id}:{at_ms}"),
                None => format!("pi:u:line:{file_key}:{line_end}"),
            };
            let key = row_key(&raw_key);
            let row = Row {
                ts: ms_to_ts(at_ms),
                agent: "pi".into(),
                model,
                project: state.project.clone(),
                input: usage.input,
                output: usage.output,
                read: usage.read,
                write: usage.write,
                cost: usage.cost,
                requests: Some(1),
                elapsed_ms: elapsed_ms_from(rec.duration_ms),
                outcome: None,
                local: false,
            };
            upsert_row(
                rows,
                CachedRow {
                    key,
                    row,
                    stopped: false,
                    cache_write_1h: 0,
                },
            );
        }
        _ => {}
    }
}

fn read_pi_log(
    path: &Path,
    file_key: &str,
    size: u64,
    mtime_ns: u64,
    old: Option<FileCache>,
) -> Result<FileCache, ScanErr> {
    let mut start = 0;
    let mut rows = HashMap::new();
    let mut state = PiState::default();
    if let Some(old) = old.filter(|c| c.agent == "pi") {
        if old.offset > 0
            && old.offset <= size
            && tail_hash(path, old.offset).ok() == Some(old.tail)
        {
            start = old.offset;
            rows = cached_map(old.rows);
            state = old.pi.unwrap_or_default();
        }
    }
    let fallback_at_ms = (mtime_ns / 1_000_000) as i64;
    let end = for_each_line(path, start, size, Some(PI_NEEDLES), false, |line, end| {
        let Ok(text) = std::str::from_utf8(line) else {
            return Ok(());
        };
        let Ok(rec) = serde_json::from_str::<PiRecord>(text) else {
            return Ok(());
        };
        handle_pi_record(&rec, end, file_key, fallback_at_ms, &mut state, &mut rows);
        Ok(())
    })?;
    let tail = tail_hash(path, end)?;
    Ok(FileCache {
        agent: "pi".into(),
        size,
        mtime: mtime_ns,
        offset: end,
        tail,
        rows: sorted_rows(rows),
        pi: Some(state),
        claude: None,
        codex: None,
    })
}

// ---------------------------------------------------------------------------
// Claude
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize, Default)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    #[serde(rename = "stop_reason")]
    stop_reason: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize, Default)]
struct ClaudeUsage {
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_read_input_tokens: Option<i64>,
    cache_creation_input_tokens: Option<i64>,
    cache_creation: Option<ClaudeCacheCreation>,
}

#[derive(Deserialize, Default)]
struct ClaudeCacheCreation {
    ephemeral_1h_input_tokens: Option<i64>,
}

fn count_u64(value: Option<i64>) -> u64 {
    value.filter(|v| *v >= 0).map(|v| v as u64).unwrap_or(0)
}

fn handle_claude_line(
    line: &ClaudeLine,
    fallback_at_ms: i64,
    rows: &mut HashMap<RowKey, CachedRow>,
) {
    if line.kind.as_deref() != Some("assistant") {
        return;
    }
    let Some(message) = line.message.as_ref() else {
        return;
    };
    let Some(id) = message.id.as_deref().filter(|v| !v.is_empty()) else {
        return;
    };
    let Some(usage) = message.usage.as_ref() else {
        return;
    };
    let input = count_u64(usage.input_tokens);
    let output = count_u64(usage.output_tokens);
    let read = count_u64(usage.cache_read_input_tokens);
    let write = count_u64(usage.cache_creation_input_tokens);
    let cache_write_1h = usage
        .cache_creation
        .as_ref()
        .map(|c| count_u64(c.ephemeral_1h_input_tokens))
        .unwrap_or(0);
    // 零用量行不计入请求，也不覆盖同 id 的有效记录。
    if input == 0 && output == 0 && read == 0 && write == 0 {
        return;
    }
    let at_ms = line
        .timestamp
        .as_deref()
        .and_then(parse_rfc3339_ms)
        .unwrap_or(fallback_at_ms);
    let key = row_key(&format!("claude:{id}"));
    let row = Row {
        ts: ms_to_ts(at_ms),
        agent: "claude".into(),
        model: normalize_model(message.model.as_deref().unwrap_or("")),
        project: project_name(line.cwd.as_deref()),
        input,
        output,
        read,
        write,
        cost: None,
        requests: Some(1),
        // Claude 日志没有耗时字段，保持缺失而不推算。
        elapsed_ms: None,
        // 外部 CLI 日志没有可靠结束语义，状态保持未知。
        outcome: None,
        local: false,
    };
    upsert_row(
        rows,
        CachedRow {
            key,
            row,
            stopped: message.stop_reason.is_some(),
            cache_write_1h,
        },
    );
}

fn read_claude_log(
    path: &Path,
    size: u64,
    mtime_ns: u64,
    old: Option<FileCache>,
) -> Result<FileCache, ScanErr> {
    let mut start = 0;
    let mut rows = HashMap::new();
    if let Some(old) = old.filter(|c| c.agent == "claude") {
        if old.offset > 0
            && old.offset <= size
            && tail_hash(path, old.offset).ok() == Some(old.tail)
        {
            start = old.offset;
            rows = cached_map(old.rows);
        }
    }
    let fallback_at_ms = (mtime_ns / 1_000_000) as i64;
    let end = for_each_line(path, start, size, Some(CLAUDE_NEEDLES), false, |line, _| {
        let Ok(text) = std::str::from_utf8(line) else {
            return Ok(());
        };
        let Ok(parsed) = serde_json::from_str::<ClaudeLine>(text) else {
            return Ok(());
        };
        handle_claude_line(&parsed, fallback_at_ms, &mut rows);
        Ok(())
    })?;
    let tail = tail_hash(path, end)?;
    Ok(FileCache {
        agent: "claude".into(),
        size,
        mtime: mtime_ns,
        offset: end,
        tail,
        rows: sorted_rows(rows),
        pi: None,
        claude: Some(ClaudeState {}),
        codex: None,
    })
}

// ---------------------------------------------------------------------------
// 汇总扫描
// ---------------------------------------------------------------------------

fn scan_sources(sources: &Sources, cache_path: &Path) -> Result<(Vec<Row>, Vec<String>), String> {
    let mut problems = Problems::default();
    let (cache, invalid_cache) = load_cache(cache_path, &mut problems);
    let mut dirty = invalid_cache;
    let mut old_files = cache.files;
    let mut next_files: BTreeMap<String, FileCache> = BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();

    let pi_files = discover_pi(&sources.pi_sessions, &mut problems);
    let claude_files = discover_claude(&sources.claude_projects, &mut problems);
    let codex_files = discover_codex(&sources.codex_home, &mut problems);
    let mut codex_ctx = CodexScanCtx::new(&codex_files);

    for path in pi_files {
        let file_key = path_key(&path);
        if !seen.insert(file_key.clone()) {
            continue;
        }
        let old = old_files.remove(&file_key);
        let Ok(meta) = fs::metadata(&path) else {
            problems.pi_failed += 1;
            if let Some(old) = old {
                next_files.insert(file_key, old);
            }
            continue;
        };
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        if old
            .as_ref()
            .is_some_and(|c| c.agent == "pi" && c.size == size && c.mtime == mtime_ns)
        {
            next_files.insert(file_key, old.unwrap());
            continue;
        }
        match read_pi_log(&path, &file_key, size, mtime_ns, old) {
            Ok(entry) => {
                dirty = true;
                next_files.insert(file_key, entry);
            }
            Err(_) => {
                problems.pi_failed += 1;
            }
        }
    }

    for path in claude_files {
        let file_key = path_key(&path);
        if !seen.insert(file_key.clone()) {
            continue;
        }
        let old = old_files.remove(&file_key);
        let Ok(meta) = fs::metadata(&path) else {
            problems.claude_failed += 1;
            if let Some(old) = old {
                next_files.insert(file_key, old);
            }
            continue;
        };
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        if old
            .as_ref()
            .is_some_and(|c| c.agent == "claude" && c.size == size && c.mtime == mtime_ns)
        {
            next_files.insert(file_key, old.unwrap());
            continue;
        }
        match read_claude_log(&path, size, mtime_ns, old) {
            Ok(entry) => {
                dirty = true;
                next_files.insert(file_key, entry);
            }
            Err(_) => {
                problems.claude_failed += 1;
            }
        }
    }

    for file in codex_files {
        let file_key = path_key(&file.path);
        if !seen.insert(file_key.clone()) {
            continue;
        }
        let old = old_files.remove(&file_key);
        if old.as_ref().is_some_and(|c| {
            c.agent == "codex"
                && c.size == file.size
                && c.mtime == file.mtime_ns
                && c.codex.as_ref().is_some_and(|s| s.v == CODEX_STATE_VERSION)
        }) {
            next_files.insert(file_key, old.unwrap());
            continue;
        }
        match read_codex_log(&file, old, &mut codex_ctx) {
            Ok(entry) => {
                dirty = true;
                next_files.insert(file_key, entry);
            }
            Err(ScanErr::Deferred) => {
                problems.codex_deferred += 1;
            }
            Err(ScanErr::Failed) => {
                problems.codex_failed += 1;
            }
        }
    }

    let cache = Cache {
        version: CACHE_VERSION,
        files: next_files,
    };
    if dirty || problems.cache_invalid {
        if save_cache(cache_path, &cache).is_err() {
            problems.cache_save = true;
        }
    }

    // 全局按内部去重键原地排序去重：同 key 优先者排前，dedup_by 直接保留首条，不再复制整份 Vec。
    let count = cache.files.values().map(|file| file.rows.len()).sum();
    let mut all_rows = Vec::with_capacity(count);
    for file in cache.files.into_values() {
        all_rows.extend(file.rows);
    }
    all_rows.sort_unstable_by(|a, b| a.key.cmp(&b.key).then_with(|| dedupe_order(a, b)));
    all_rows.dedup_by(|a, b| a.key == b.key);
    let rows: Vec<Row> = all_rows.into_iter().map(|row| row.row).collect();
    Ok((rows, problems.messages()))
}

/// 同 key 记录的优先顺序：终态 > output > 总 token > 1h 缓存写 > 非空 model/project > 有 cost。
fn dedupe_order(a: &CachedRow, b: &CachedRow) -> std::cmp::Ordering {
    let a_total = a
        .row
        .input
        .saturating_add(a.row.output)
        .saturating_add(a.row.read)
        .saturating_add(a.row.write);
    let b_total = b
        .row
        .input
        .saturating_add(b.row.output)
        .saturating_add(b.row.read)
        .saturating_add(b.row.write);
    b.stopped
        .cmp(&a.stopped)
        .then_with(|| b.row.output.cmp(&a.row.output))
        .then_with(|| b_total.cmp(&a_total))
        .then_with(|| b.cache_write_1h.cmp(&a.cache_write_1h))
        .then_with(|| a.row.model.is_empty().cmp(&b.row.model.is_empty()))
        .then_with(|| a.row.project.is_empty().cmp(&b.row.project.is_empty()))
        .then_with(|| b.row.cost.is_some().cmp(&a.row.cost.is_some()))
        .then_with(|| a.key.cmp(&b.key))
}

#[cfg(test)]
mod elapsed_tests {
    use super::*;

    #[test]
    fn pi_duration_ms_fills_message_and_usage_rows_and_missing_stays_none() {
        let rec: PiRecord = serde_json::from_str(
            r#"{"type":"message","id":"m1","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"assistant","model":"gpt-5","timestamp":1767323045000,"durationMs":1250.4,"usage":{"input":100,"output":20}}}"#,
        )
        .unwrap();
        let mut state = PiState::default();
        let mut rows = HashMap::new();
        handle_pi_record(&rec, 1, "filekey", 0, &mut state, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.values().next().unwrap().row.elapsed_ms, Some(1250));

        let rec: PiRecord = serde_json::from_str(
            r#"{"type":"usage","id":"u1","timestamp":"2026-01-02T03:04:06.000Z","durationMs":2500,"model":"m","input":10,"output":2}"#,
        )
        .unwrap();
        let mut rows = HashMap::new();
        handle_pi_record(&rec, 2, "filekey", 0, &mut state, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.values().next().unwrap().row.elapsed_ms, Some(2500));

        let rec: PiRecord = serde_json::from_str(
            r#"{"type":"message","id":"m2","timestamp":"2026-01-02T03:05:06.000Z","message":{"role":"assistant","model":"gpt-5","timestamp":1767323105000,"usage":{"input":5,"output":1}}}"#,
        )
        .unwrap();
        let mut rows = HashMap::new();
        handle_pi_record(&rec, 3, "filekey", 0, &mut state, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.values().next().unwrap().row.elapsed_ms, None);
        assert_eq!(elapsed_ms_from(Some(f64::NAN)), None);
        assert_eq!(elapsed_ms_from(Some(-1.0)), None);
    }

    #[test]
    fn claude_rows_leave_elapsed_missing() {
        let line: ClaudeLine = serde_json::from_str(
            r#"{"type":"assistant","timestamp":"2026-02-01T10:00:00.000Z","cwd":"/tmp/Proj","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":50,"output_tokens":10}}}"#,
        )
        .unwrap();
        let mut rows = HashMap::new();
        handle_claude_line(&line, 0, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.values().next().unwrap().row.elapsed_ms, None);
    }
}
