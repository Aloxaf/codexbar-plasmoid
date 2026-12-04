//! Stable Codex token and API-equivalent cost history from local rollout logs.
//!
//! Completed local-calendar days are immutable for this widget. The cache stores
//! token buckets, not calculated dollars, and never exposes its representation to
//! the CLI contract. Today's live logs are always parsed again.

use crate::local_cost::{CostSnapshot, DailyCostPoint, ModelCostPoint};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const CACHE_VERSION: u32 = 7;
// 2027-03-01 00:00 太平洋时间（08:00 UTC），GPT-6.2 Ultrafast 的按量付费优惠结束。
const ULTRAFAST_PROMO_END: i64 = 1_803_888_000;
const HISTORY_DAYS: i64 = 30;
const LONG_CONTEXT_THRESHOLD: u64 = 272_000;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SpeedTier {
    Standard,
    Fast,
    UltrafastPromo,
    Ultrafast,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ContextTier {
    Standard,
    Long,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenUsage {
    input_tokens: u64,
    cached_input_tokens: u64,
    output_tokens: u64,
    reasoning_output_tokens: u64,
    total_tokens: u64,
}

impl TokenUsage {
    fn normalized(mut self) -> Self {
        self.cached_input_tokens = self.cached_input_tokens.min(self.input_tokens);
        if self.total_tokens == 0 {
            self.total_tokens = self.input_tokens.saturating_add(self.output_tokens);
        }
        self
    }

    fn subtract(self, previous: Option<Self>) -> Self {
        let previous = previous.unwrap_or_default();
        Self {
            input_tokens: self.input_tokens.saturating_sub(previous.input_tokens),
            cached_input_tokens: self
                .cached_input_tokens
                .saturating_sub(previous.cached_input_tokens),
            output_tokens: self.output_tokens.saturating_sub(previous.output_tokens),
            reasoning_output_tokens: self
                .reasoning_output_tokens
                .saturating_sub(previous.reasoning_output_tokens),
            total_tokens: self.total_tokens.saturating_sub(previous.total_tokens),
        }
        .normalized()
    }

    fn is_empty(self) -> bool {
        self.input_tokens == 0
            && self.cached_input_tokens == 0
            && self.output_tokens == 0
            && self.reasoning_output_tokens == 0
    }

    fn add(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.reasoning_output_tokens = self
            .reasoning_output_tokens
            .saturating_add(other.reasoning_output_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenBucket {
    display_model: String,
    billing_model: String,
    speed: SpeedTier,
    context: ContextTier,
    usage: TokenUsage,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DayUsage {
    buckets: Vec<TokenBucket>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexCostCache {
    version: u32,
    roots: Vec<String>,
    days: BTreeMap<String, DayUsage>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum EventSpeed {
    Unknown,
    Standard,
    Fast,
    Ultrafast,
}

impl EventSpeed {
    fn cache_tier(self, model: &str, timestamp: DateTime<Utc>) -> SpeedTier {
        match self {
            Self::Fast => SpeedTier::Fast,
            // 先按事件时间区分优惠，同一个本地日内也可能有两种价格。
            Self::Ultrafast => match model {
                "gpt-6.2-astra" | "gpt-6.2-sol" if timestamp.timestamp() < ULTRAFAST_PROMO_END => {
                    SpeedTier::UltrafastPromo
                }
                "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6-astra" | "gpt-6.1-sol" => {
                    SpeedTier::Ultrafast
                }
                _ => SpeedTier::Standard,
            },
            Self::Unknown | Self::Standard => SpeedTier::Standard,
        }
    }

    fn dedupe_rank(self) -> u8 {
        match self {
            Self::Standard => 4,
            Self::Fast => 3,
            Self::Ultrafast => 2,
            Self::Unknown => 1,
        }
    }
}

#[derive(Debug, Clone)]
struct UsageEvent {
    timestamp_raw: String,
    timestamp: DateTime<Utc>,
    display_model: String,
    billing_model: String,
    speed: EventSpeed,
    usage: TokenUsage,
    turn_id: Option<String>,
    total: Option<TokenUsage>,
    turn_started_at: Option<DateTime<Utc>>,
    timestamp_rewritten: bool,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
enum EventKey {
    Turn {
        turn_id: String,
        total: TokenUsage,
        usage: TokenUsage,
    },
    Legacy {
        timestamp: String,
        billing_model: String,
        usage: TokenUsage,
    },
}

#[derive(Default)]
struct SessionMetadata {
    session_id: Option<String>,
    parent_id: Option<String>,
    forked_at: Option<DateTime<Utc>>,
}

struct ParsedSession {
    metadata: SessionMetadata,
    events: Vec<UsageEvent>,
}

#[derive(Debug, Clone, Copy)]
struct ModelPrice {
    input: f64,
    cached: f64,
    output: f64,
    fast_multiplier: f64,
    long_context: bool,
}

/// Produce the existing provider-level cost shape while hiding rollout/cache details.
pub fn fetch_codex_cost(home: &Path) -> Result<CostSnapshot> {
    let roots = codex_roots(home);
    let now = Local::now();
    let cache_path = cache_path(home);
    build_snapshot(&roots, &cache_path, now)
}

fn build_snapshot(
    roots: &[PathBuf],
    cache_path: &Path,
    now: DateTime<Local>,
) -> Result<CostSnapshot> {
    let root_keys = roots
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let today = now.date_naive();
    let window = (0..HISTORY_DAYS)
        .rev()
        .map(|offset| today - Duration::days(offset))
        .collect::<Vec<_>>();
    let window_keys = window.iter().map(day_key).collect::<Vec<_>>();

    let mut cache = read_cache(cache_path, &root_keys);
    cache
        .days
        .retain(|key, _| window_keys.contains(key) && key != &day_key(&today));

    let missing_days = window
        .iter()
        .copied()
        .filter(|date| *date != today && !cache.days.contains_key(&day_key(date)))
        .collect::<Vec<_>>();
    let earliest_scan = missing_days.first().copied().unwrap_or(today);
    let target_days = missing_days
        .iter()
        .copied()
        .chain(std::iter::once(today))
        .collect::<Vec<_>>();

    let files = discover_rollouts(roots, earliest_scan, &now.timezone())?;
    let parsed = files
        .iter()
        .map(|path| parse_session(path).with_context(|| format!("read {}", path.display())))
        .collect::<Result<Vec<_>>>()?;
    let events = deduplicated_events(parsed);
    let scanned_days = aggregate_events(events, &target_days);

    for date in missing_days {
        let key = day_key(&date);
        cache.days.insert(
            key.clone(),
            scanned_days.get(&key).cloned().unwrap_or_default(),
        );
    }
    write_cache(cache_path, &cache)?;

    let today_key = day_key(&today);
    let today_usage = scanned_days.get(&today_key).cloned().unwrap_or_default();
    let mut all_days = cache.days.clone();
    all_days.insert(today_key.clone(), today_usage.clone());

    if all_days.values().all(|day| day.buckets.is_empty()) {
        return Err(anyhow!(
            "No Codex token history found under {}.",
            roots
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    Ok(snapshot_from_days(
        &all_days,
        &today_key,
        now.with_timezone(&Utc),
    ))
}

fn codex_roots(home: &Path) -> Vec<PathBuf> {
    let raw = env::var("CODEX_HOME").unwrap_or_default();
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    configured_codex_roots(home, &raw, &config_home.join("codexbar/config.json"))
}

fn configured_codex_roots(home: &Path, raw: &str, config_path: &Path) -> Vec<PathBuf> {
    let mut roots = vec![home.join(".codex")];
    roots.extend(
        raw.split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| expand_home(value, home)),
    );
    if let Some(config) = fs::read(config_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
    {
        for provider in config["providers"].as_array().into_iter().flatten() {
            if provider["id"].as_str() != Some("codex") {
                continue;
            }
            roots.extend(
                provider["codexProfileHomePaths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|value| expand_home(value, home)),
            );
        }
    }
    roots.sort();
    roots.dedup();
    roots
}

fn expand_home(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        return home.to_path_buf();
    }
    value
        .strip_prefix("~/")
        .map(|rest| home.join(rest))
        .unwrap_or_else(|| PathBuf::from(value))
}

fn cache_path(home: &Path) -> PathBuf {
    let cache_home = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"));
    cache_home
        .join("codexbar-plasmoid")
        .join("codex-cost-v1.json")
}

fn read_cache(path: &Path, roots: &[String]) -> CodexCostCache {
    let parsed = fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<CodexCostCache>(&raw).ok());
    match parsed {
        Some(cache) if cache.version == CACHE_VERSION && cache.roots == roots => cache,
        _ => CodexCostCache {
            version: CACHE_VERSION,
            roots: roots.to_vec(),
            days: BTreeMap::new(),
        },
    }
}

fn write_cache(path: &Path, cache: &CodexCostCache) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Invalid Codex cost cache path: {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let raw = serde_json::to_vec(cache)?;
    fs::write(&temporary, raw)?;
    fs::rename(&temporary, path)?;
    Ok(())
}

fn discover_rollouts(
    roots: &[PathBuf],
    earliest: NaiveDate,
    timezone: &Local,
) -> Result<Vec<PathBuf>> {
    let cutoff = timezone
        .from_local_datetime(
            &earliest
                .and_hms_opt(0, 0, 0)
                .ok_or_else(|| anyhow!("Invalid local day {earliest}"))?,
        )
        .earliest()
        .ok_or_else(|| anyhow!("Cannot resolve local day {earliest}"))?
        .with_timezone(&Utc);
    let mut selected = BTreeMap::<String, PathBuf>::new();

    for (root_index, root) in roots.iter().enumerate() {
        for directory in ["archived_sessions", "sessions"] {
            let base = root.join(directory);
            let mut candidates = Vec::new();
            collect_jsonl(&base, &mut candidates)?;
            // 压缩副本与原文件共存时，优先读取仍可追加的原文件。
            candidates.sort_unstable_by_key(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
            for path in candidates {
                if !file_might_include(&path, earliest, cutoff) {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                // Session ids are unique within one CODEX_HOME. Prefixing the root
                // preserves identically named sessions from explicitly separate homes.
                let name = name.strip_suffix(".zst").unwrap_or(name);
                selected.insert(format!("{root_index}:{name}"), path);
            }
        }
    }
    Ok(selected.into_values().collect())
}

fn collect_jsonl(directory: &Path, output: &mut Vec<PathBuf>) -> Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_jsonl(&path, output)?;
        } else if file_type.is_file()
            && entry.file_name().to_str().is_some_and(|name| {
                name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")
            })
        {
            output.push(path);
        }
    }
    Ok(())
}

fn file_might_include(path: &Path, earliest: NaiveDate, cutoff: DateTime<Utc>) -> bool {
    if rollout_date(path).is_some_and(|date| date >= earliest) {
        return true;
    }
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(DateTime::<Utc>::from)
        .is_some_and(|modified| modified >= cutoff)
}

fn rollout_date(path: &Path) -> Option<NaiveDate> {
    let name = path.file_name()?.to_str()?;
    let start = name.find("rollout-")? + "rollout-".len();
    let value = name.get(start..start + 10)?;
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn parse_session(path: &Path) -> Result<ParsedSession> {
    let file = File::open(path)?;
    let mut reader: Box<dyn BufRead> = if path.extension().is_some_and(|ext| ext == "zst") {
        Box::new(BufReader::new(zstd::Decoder::new(file)?))
    } else {
        Box::new(BufReader::new(file))
    };
    let mut buffer = Vec::new();
    let mut metadata = SessionMetadata::default();
    let mut events = Vec::new();
    let mut current_model: Option<String> = None;
    let mut current_speed = EventSpeed::Unknown;
    let mut previous_total: Option<TokenUsage> = None;
    let mut current_turn: Option<String> = None;
    let mut turn_started_at = None;

    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        if !contains_any_marker(&buffer) {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&buffer) else {
            continue;
        };
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let payload = value.get("payload").and_then(Value::as_object);

        if event_type == "session_meta" {
            if let Some(payload) = payload {
                metadata.session_id = metadata
                    .session_id
                    .take()
                    .or_else(|| string_field(payload, &["id", "session_id"]));
                metadata.parent_id = metadata
                    .parent_id
                    .take()
                    .or_else(|| string_field(payload, &["forked_from_id", "parent_thread_id"]))
                    .or_else(|| {
                        recursive_string(&Value::Object(payload.clone()), "parent_thread_id")
                    });
                metadata.forked_at = metadata
                    .forked_at
                    .or_else(|| timestamp_from_value(value.get("timestamp")))
                    .or_else(|| timestamp_from_value(payload.get("timestamp")));
            }
            continue;
        }

        if payload
            .and_then(|payload| payload.get("type"))
            .and_then(Value::as_str)
            == Some("task_started")
        {
            if let Some(id) = payload
                .and_then(|payload| payload.get("turn_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.starts_with("rollout-"))
            {
                current_turn = Some(id.to_string());
                turn_started_at = payload
                    .and_then(|payload| payload.get("started_at"))
                    .and_then(Value::as_i64)
                    .and_then(|seconds| DateTime::from_timestamp(seconds, 0));
            }
            // 归档重建的 rollout-N 不是新 turn，不能覆盖前面的真实 turn_context。
            continue;
        }

        if event_type == "turn_context" {
            if let Some(id) = payload
                .and_then(|payload| payload.get("turn_id"))
                .and_then(Value::as_str)
            {
                if current_turn.as_deref() != Some(id) {
                    current_turn = Some(id.to_string());
                    turn_started_at = None;
                }
            }
            if let Some(payload) = payload.and_then(model_from_object) {
                current_model = Some(payload);
            }
            continue;
        }

        if event_type == "thread_settings_applied"
            || payload
                .and_then(|payload| payload.get("type"))
                .and_then(Value::as_str)
                == Some("thread_settings_applied")
        {
            let service_tier = value
                .get("service_tier")
                .and_then(Value::as_str)
                .or_else(|| {
                    payload
                        .and_then(|payload| payload.get("service_tier"))
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    payload
                        .and_then(|payload| payload.get("thread_settings"))
                        .and_then(Value::as_object)
                        .and_then(|settings| settings.get("service_tier"))
                        .and_then(Value::as_str)
                });
            if let Some(tier) = service_tier {
                current_speed = match tier {
                    "default" | "standard" => EventSpeed::Standard,
                    "fast" | "priority" => EventSpeed::Fast,
                    "ultrafast" => EventSpeed::Ultrafast,
                    _ => EventSpeed::Unknown,
                };
            }
            continue;
        }

        if event_type != "event_msg" {
            continue;
        }
        let Some(payload) = payload else {
            continue;
        };
        if payload.get("type").and_then(Value::as_str) != Some("token_count") {
            continue;
        }
        let Some(timestamp_raw) = value.get("timestamp").and_then(Value::as_str) else {
            continue;
        };
        let Ok(timestamp) = DateTime::parse_from_rfc3339(timestamp_raw) else {
            continue;
        };
        let Some(info) = payload.get("info").and_then(Value::as_object) else {
            continue;
        };
        let total = info.get("total_token_usage").and_then(usage_from_value);
        let last = info.get("last_token_usage").and_then(usage_from_value);
        let usage = if let Some(last) = last {
            if total.is_some() && total == previous_total {
                continue;
            }
            last.normalized()
        } else if let Some(total) = total {
            total.subtract(previous_total)
        } else {
            continue;
        };
        if let Some(total) = total {
            previous_total = Some(total.normalized());
        }
        if usage.is_empty() {
            continue;
        }

        let display_model = model_from_object(payload)
            .or_else(|| model_from_object(info))
            .or_else(|| current_model.clone())
            .unwrap_or_else(|| "gpt-5".to_string());
        let billing_model = billing_model(&display_model, timestamp_raw);
        events.push(UsageEvent {
            timestamp_raw: timestamp_raw.to_string(),
            timestamp: timestamp.with_timezone(&Utc),
            display_model,
            billing_model,
            speed: current_speed,
            usage,
            turn_id: current_turn.clone(),
            total,
            turn_started_at,
            // 归档会把后续真实使用的外层时间也重写成 session_meta 时间。
            timestamp_rewritten: metadata.forked_at == Some(timestamp.with_timezone(&Utc))
                || turn_started_at.is_some_and(|started| timestamp.with_timezone(&Utc) < started)
                || (metadata.parent_id.is_some()
                    && turn_started_at
                        .zip(metadata.forked_at)
                        .is_some_and(|(started, forked)| {
                            // fork 前开始的 turn 属于祖先；副本也可能在 fork 后逐毫秒写入。
                            started.timestamp() < forked.timestamp()
                                && timestamp.with_timezone(&Utc) >= forked
                        })),
        });
    }

    Ok(ParsedSession { metadata, events })
}

fn contains_any_marker(buffer: &[u8]) -> bool {
    // 重算压缩历史时，一次扫描跳过大段无计费信息的消息正文。
    static MARKERS: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r#""(?:session_meta|turn_context|thread_settings_applied|token_count|task_started)""#).unwrap()
    });
    MARKERS.is_match(buffer)
}

fn string_field(object: &serde_json::Map<String, Value>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        object
            .get(*name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

fn recursive_string(value: &Value, key: &str) -> Option<String> {
    match value {
        Value::Object(object) => object
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                object
                    .values()
                    .find_map(|child| recursive_string(child, key))
            }),
        Value::Array(values) => values.iter().find_map(|child| recursive_string(child, key)),
        _ => None,
    }
}

fn timestamp_from_value(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|value| value.with_timezone(&Utc))
}

fn model_from_object(object: &serde_json::Map<String, Value>) -> Option<String> {
    string_field(object, &["model", "model_name"]).or_else(|| {
        object
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|metadata| string_field(metadata, &["model"]))
    })
}

fn usage_from_value(value: &Value) -> Option<TokenUsage> {
    let object = value.as_object()?;
    Some(
        TokenUsage {
            input_tokens: unsigned_field(object, &["input_tokens", "prompt_tokens", "input"]),
            cached_input_tokens: unsigned_field(
                object,
                &[
                    "cached_input_tokens",
                    "cache_read_input_tokens",
                    "cached_tokens",
                ],
            ),
            output_tokens: unsigned_field(
                object,
                &["output_tokens", "completion_tokens", "output"],
            ),
            reasoning_output_tokens: unsigned_field(
                object,
                &["reasoning_output_tokens", "reasoning_tokens"],
            ),
            total_tokens: unsigned_field(object, &["total_tokens", "total"]),
        }
        .normalized(),
    )
}

fn unsigned_field(object: &serde_json::Map<String, Value>, names: &[&str]) -> u64 {
    names
        .iter()
        .find_map(|name| object.get(*name).and_then(unsigned_value))
        .unwrap_or(0)
}

fn unsigned_value(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|value| u64::try_from(value).ok()))
        .or_else(|| value.as_str().and_then(|value| value.parse::<u64>().ok()))
}

fn billing_model(display_model: &str, timestamp: &str) -> String {
    if display_model != "codex-auto-review" {
        return display_model.to_string();
    }
    let date = timestamp.get(..10).unwrap_or_default();
    if date >= "2026-07-09" {
        "gpt-5.6-luna".to_string()
    } else {
        // 早期审查记录仍按 GPT-5.4 计价。
        "gpt-5.4".to_string()
    }
}

fn deduplicated_events(sessions: Vec<ParsedSession>) -> Vec<UsageEvent> {
    let mut by_session_id = HashMap::<&str, Vec<&ParsedSession>>::new();
    let mut turn_starts = HashMap::<String, DateTime<Utc>>::new();
    for session in &sessions {
        if let Some(id) = session.metadata.session_id.as_deref() {
            by_session_id.entry(id).or_default().push(session);
        }
        for event in &session.events {
            if let (Some(id), Some(started)) = (&event.turn_id, event.turn_started_at) {
                turn_starts
                    .entry(id.clone())
                    .and_modify(|existing| *existing = (*existing).min(started))
                    .or_insert(started);
            }
        }
    }
    // 无 turn 身份的旧日志仍可匹配已知父前缀。父事件始终不变，且同 id 的分段日志全部参与。
    let inherited_prefixes = sessions
        .iter()
        .map(|session| {
            session
                .metadata
                .parent_id
                .as_deref()
                .and_then(|id| by_session_id.get(id))
                .into_iter()
                .flatten()
                .map(|parent| {
                    session
                        .events
                        .iter()
                        .zip(parent.events.iter().filter(|event| {
                            session
                                .metadata
                                .forked_at
                                .is_none_or(|forked| event.timestamp <= forked)
                        }))
                        .take_while(|(child, parent)| child.usage == parent.usage)
                        .count()
                })
                .max()
                .unwrap_or(0)
        })
        .collect::<Vec<_>>();
    drop(by_session_id);
    let mut unique = HashMap::<EventKey, UsageEvent>::new();
    for (session, inherited) in sessions.into_iter().zip(inherited_prefixes) {
        for (index, mut event) in session.events.into_iter().enumerate() {
            let key = if let (Some(id), Some(total)) = (&event.turn_id, event.total) {
                // 重放会改写外层时间，但真实 turn id 与累计 usage 不变。
                EventKey::Turn {
                    turn_id: id.clone(),
                    total,
                    usage: event.usage,
                }
            } else {
                if event.turn_id.is_none() && index < inherited {
                    continue;
                }
                EventKey::Legacy {
                    timestamp: event.timestamp_raw.clone(),
                    billing_model: event.billing_model.clone(),
                    usage: event.usage,
                }
            };
            if event.timestamp_rewritten {
                if let Some(started) = event.turn_id.as_ref().and_then(|id| turn_starts.get(id)) {
                    // 原始副本不存在时只剩 turn 的内部起始时间；不能把所有 turn 都计入 fork 当日。
                    event.timestamp = *started;
                    event.billing_model =
                        billing_model(&event.display_model, &started.to_rfc3339());
                }
            }
            match unique.get(&key) {
                Some(existing)
                    if (
                        !existing.timestamp_rewritten,
                        existing.speed.dedupe_rank(),
                        existing.display_model == "codex-auto-review",
                        std::cmp::Reverse(existing.timestamp),
                        existing.display_model.as_str(),
                    ) >= (
                        !event.timestamp_rewritten,
                        event.speed.dedupe_rank(),
                        event.display_model == "codex-auto-review",
                        std::cmp::Reverse(event.timestamp),
                        event.display_model.as_str(),
                    ) => {}
                _ => {
                    unique.insert(key, event);
                }
            }
        }
    }
    unique.into_values().collect()
}

fn aggregate_events(
    events: Vec<UsageEvent>,
    target_days: &[NaiveDate],
) -> BTreeMap<String, DayUsage> {
    let targets = target_days.iter().map(day_key).collect::<Vec<_>>();
    let mut aggregated =
        BTreeMap::<String, HashMap<(String, String, SpeedTier, ContextTier), TokenUsage>>::new();
    for event in events {
        let key = event
            .timestamp
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string();
        if !targets.contains(&key) {
            continue;
        }
        let context = if price_for(&event.billing_model).is_some_and(|price| {
            price.long_context && event.usage.input_tokens > LONG_CONTEXT_THRESHOLD
        }) {
            ContextTier::Long
        } else {
            ContextTier::Standard
        };
        let speed = event.speed.cache_tier(&event.billing_model, event.timestamp);
        let bucket_key = (event.display_model, event.billing_model, speed, context);
        aggregated
            .entry(key)
            .or_default()
            .entry(bucket_key)
            .or_default()
            .add(event.usage);
    }

    aggregated
        .into_iter()
        .map(|(day, buckets)| {
            let mut buckets = buckets
                .into_iter()
                .map(
                    |((display_model, billing_model, speed, context), usage)| TokenBucket {
                        display_model,
                        billing_model,
                        speed,
                        context,
                        usage,
                    },
                )
                .collect::<Vec<_>>();
            buckets.sort_by(|a, b| {
                a.display_model
                    .cmp(&b.display_model)
                    .then_with(|| a.billing_model.cmp(&b.billing_model))
                    .then_with(|| format!("{:?}", a.speed).cmp(&format!("{:?}", b.speed)))
                    .then_with(|| format!("{:?}", a.context).cmp(&format!("{:?}", b.context)))
            });
            (day, DayUsage { buckets })
        })
        .collect()
}

fn snapshot_from_days(
    days: &BTreeMap<String, DayUsage>,
    today_key: &str,
    updated_at: DateTime<Utc>,
) -> CostSnapshot {
    let mut session_cost = 0.0;
    let mut session_tokens = 0_u64;
    let mut total_cost = 0.0;
    let mut total_tokens = 0_u64;
    let mut daily = Vec::new();

    for (date, usage) in days {
        let point = day_cost_point(date, usage);
        let day_cost = point.total_cost.unwrap_or(0.0);
        if date == today_key {
            session_cost = day_cost;
            session_tokens = point.total_tokens as u64;
        }
        total_cost += day_cost;
        total_tokens = total_tokens.saturating_add(point.total_tokens as u64);
        if point.total_tokens > 0 {
            daily.push(point);
        }
    }

    CostSnapshot {
        provider: "codex".to_string(),
        source: "local".to_string(),
        session_cost_usd: Some(round_money(session_cost)),
        session_tokens: clamp_i64(session_tokens),
        last30_days_cost_usd: Some(round_money(total_cost)),
        last30_days_tokens: clamp_i64(total_tokens),
        currency_code: "USD".to_string(),
        session_label: "Today".to_string(),
        last30_days_label: "30d".to_string(),
        updated_at,
        history_coverage_is_established: None,
        coverage: None,
        daily,
    }
}

fn day_cost_point(date: &str, day: &DayUsage) -> DailyCostPoint {
    let mut models = BTreeMap::<String, (f64, u64)>::new();
    let mut total_cost = 0.0;
    let mut total_tokens = 0_u64;
    for bucket in &day.buckets {
        let cost = bucket_cost(bucket);
        total_cost += cost;
        total_tokens = total_tokens.saturating_add(bucket.usage.total_tokens);
        let model = models.entry(bucket.display_model.clone()).or_default();
        model.0 += cost;
        model.1 = model.1.saturating_add(bucket.usage.total_tokens);
    }
    let mut model_breakdowns = models
        .into_iter()
        .map(|(model_name, (cost, tokens))| ModelCostPoint {
            model_name,
            cost: Some(round_money(cost)),
            total_tokens: clamp_i64(tokens),
        })
        .collect::<Vec<_>>();
    model_breakdowns.sort_by(|a, b| {
        b.cost
            .unwrap_or(-1.0)
            .partial_cmp(&a.cost.unwrap_or(-1.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.model_name.cmp(&b.model_name))
    });
    DailyCostPoint {
        date: date.to_string(),
        total_cost: Some(round_money(total_cost)),
        total_tokens: clamp_i64(total_tokens),
        coverage: None,
        model_breakdowns,
    }
}

fn bucket_cost(bucket: &TokenBucket) -> f64 {
    let Some(price) = price_for(&bucket.billing_model) else {
        return 0.0;
    };
    // 历史缓存可能保留旧定价下的长上下文标记，倍率以当前模型规则为准。
    let long_input = if price.long_context && bucket.context == ContextTier::Long {
        2.0
    } else {
        1.0
    };
    let long_output = if price.long_context && bucket.context == ContextTier::Long {
        1.5
    } else {
        1.0
    };
    // 使用购买 credits / PAYG 的等价金额；套餐内额度另有倍率。
    // https://learn.chatgpt.com/docs/pricing?codex-pricing-speed=fast
    let speed = match bucket.speed {
        SpeedTier::Standard => 1.0,
        SpeedTier::Fast => price.fast_multiplier,
        SpeedTier::UltrafastPromo => 3.0,
        SpeedTier::Ultrafast => 6.0,
    };
    let uncached = bucket
        .usage
        .input_tokens
        .saturating_sub(bucket.usage.cached_input_tokens) as f64;
    let cost = uncached * price.input * long_input
        + bucket.usage.cached_input_tokens as f64 * price.cached * long_input
        + bucket.usage.output_tokens as f64 * price.output * long_output;
    cost * speed / 1_000_000.0
}

fn price_for(model: &str) -> Option<ModelPrice> {
    let price = match model {
        // Codex 订阅计费：6.2 系列 Fast 为 2 倍，不收长上下文加价。
        // https://help.openai.com/en/articles/20001415-chatgpt-rate-card-enterprise-token-based-pricing
        "gpt-6.2-astra" => (8.0, 0.4, 40.0, 2.0, false),
        "gpt-6.2-sol" => (2.0, 0.1, 10.0, 2.0, false),
        "gpt-6-astra" => (10.0, 1.0, 50.0, 2.0, false),
        // 只采用基础价格和 Fast 倍率，不计 272K 长上下文加价。
        // https://developers.openai.com/api/docs/models/gpt-6-sol
        "gpt-6-sol" => (2.0, 0.2, 10.0, 2.0, false),
        // Sol 6.1 沿用不计长上下文加价的规则，缓存输入降为基础输入价格的 5%。
        // https://developers.openai.com/api/docs/models/gpt-6.1-sol
        "gpt-6.1-sol" => (2.0, 0.1, 10.0, 2.0, false),
        // Terra 6.1 沿用 Codex 不计长上下文加价的规则。
        // https://developers.openai.com/api/docs/models/gpt-6.1-terra
        "gpt-6.1-terra" => (1.0, 0.05, 5.0, 2.0, false),
        // https://developers.openai.com/api/docs/models/gpt-6-luna
        "gpt-6-luna" => (0.1, 0.01, 0.5, 2.0, false),
        "gpt-5" => (1.25, 0.125, 10.0, 1.0, false),
        "gpt-5.3-codex-spark" => (1.75, 0.175, 14.0, 1.0, false),
        "gpt-5.6-sol" => (4.0, 0.4, 20.0, 2.0, false),
        "gpt-5.6-terra" => (2.0, 0.2, 12.0, 2.0, true),
        "gpt-5.6-luna" => (0.2, 0.02, 1.2, 2.0, true),
        "gpt-5.5" => (5.0, 0.5, 30.0, 2.5, true),
        "gpt-5.4" => (2.5, 0.25, 15.0, 2.0, true),
        "gpt-5.4-mini" => (0.75, 0.075, 4.5, 1.0, false),
        "gpt-5.4-nano" => (0.2, 0.02, 1.25, 1.0, false),
        "gpt-5.3-codex" => (1.75, 0.175, 14.0, 2.0, false),
        _ => return None,
    };
    Some(ModelPrice {
        input: price.0,
        cached: price.1,
        output: price.2,
        fast_multiplier: price.3,
        long_context: price.4,
    })
}

fn day_key(date: &NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn clamp_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

fn round_money(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn utc_now(value: &str) -> DateTime<Local> {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&Local)
    }

    fn write_rollout(root: &Path, name: &str, lines: &[Value]) -> PathBuf {
        let directory = root.join("sessions/2026/08/25");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(name);
        let body = lines
            .iter()
            .map(|line| serde_json::to_string(line).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{body}\n")).unwrap();
        path
    }

    fn token_line(timestamp: &str, last: TokenUsage, total: TokenUsage) -> Value {
        serde_json::json!({
            "timestamp": timestamp,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "last_token_usage": {
                        "input_tokens": last.input_tokens,
                        "cached_input_tokens": last.cached_input_tokens,
                        "output_tokens": last.output_tokens,
                        "reasoning_output_tokens": last.reasoning_output_tokens,
                        "total_tokens": last.total_tokens,
                    },
                    "total_token_usage": {
                        "input_tokens": total.input_tokens,
                        "cached_input_tokens": total.cached_input_tokens,
                        "output_tokens": total.output_tokens,
                        "reasoning_output_tokens": total.reasoning_output_tokens,
                        "total_tokens": total.total_tokens,
                    },
                }
            }
        })
    }

    #[test]
    fn scanner_deduplicates_cumulative_and_copied_events() {
        // Repeated cumulative totals and copied rollout files must not change a completed day.
        let temp = TempDir::new().unwrap();
        let root = temp.path().join(".codex");
        let usage = TokenUsage {
            input_tokens: 1_000,
            cached_input_tokens: 400,
            output_tokens: 100,
            reasoning_output_tokens: 20,
            total_tokens: 1_100,
        };
        let lines = vec![
            serde_json::json!({"timestamp":"2026-08-24T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.4"}}),
            token_line("2026-08-24T10:00:01Z", usage, usage),
            token_line("2026-08-24T10:00:02Z", usage, usage),
        ];
        write_rollout(&root, "rollout-2026-08-24T10-00-00-a.jsonl", &lines);
        write_rollout(&root, "rollout-2026-08-24T10-00-00-b.jsonl", &lines);

        let files = discover_rollouts(
            &[root],
            NaiveDate::from_ymd_opt(2026, 8, 24).unwrap(),
            &Local,
        )
        .unwrap();
        let sessions = files
            .iter()
            .map(|path| parse_session(path).unwrap())
            .collect();
        let days = aggregate_events(
            deduplicated_events(sessions),
            &[NaiveDate::from_ymd_opt(2026, 8, 24).unwrap()],
        );
        let point = day_cost_point("2026-08-24", days.get("2026-08-24").unwrap());
        assert_eq!(point.total_tokens, 1_100);
        assert!((point.total_cost.unwrap() - 0.0031).abs() < 1e-9);
    }

    #[test]
    fn pricing_keeps_speed_and_context_buckets_separate() {
        let usage = TokenUsage {
            input_tokens: 300_000,
            cached_input_tokens: 100_000,
            output_tokens: 10_000,
            reasoning_output_tokens: 2_000,
            total_tokens: 310_000,
        };
        // 历史长上下文桶按当前规则计价，再叠加各模型的 Fast 倍率。
        for (model, standard_cost, fast_cost) in [
            ("gpt-6.2-astra", 2.04, 4.08),
            ("gpt-6.2-sol", 0.51, 1.02),
            ("gpt-6-astra", 2.6, 5.2),
            ("gpt-6-sol", 0.52, 1.04),
            ("gpt-6.1-sol", 0.51, 1.02),
            ("gpt-6.1-terra", 0.255, 0.51),
            ("gpt-6-luna", 0.026, 0.052),
            ("gpt-5.6-sol", 1.04, 2.08),
            ("gpt-5.6-terra", 1.02, 2.04),
            ("gpt-5.6-luna", 0.102, 0.204),
            ("gpt-5.5", 2.55, 6.375),
            ("gpt-5.4", 1.275, 2.55),
        ] {
            let standard = TokenBucket {
                display_model: model.to_string(),
                billing_model: model.to_string(),
                speed: SpeedTier::Standard,
                context: ContextTier::Long,
                usage,
            };
            let fast = TokenBucket {
                speed: SpeedTier::Fast,
                ..standard.clone()
            };
            assert!(
                (bucket_cost(&standard) - standard_cost).abs() < 1e-9,
                "{model}"
            );
            assert!((bucket_cost(&fast) - fast_cost).abs() < 1e-9, "{model}");
        }
    }

    #[test]
    fn astra_rollout_cost_has_no_long_context_surcharge() {
        // 从日志到每日统计，验证跨过 272K 后仍按基础价格且 Fast 按 2 倍计费。
        for (input, tier, expected) in [
            (272_000, "default", 2.32),
            (272_000, "priority", 4.64),
            (300_000, "default", 2.6),
            (300_000, "priority", 5.2),
        ] {
            let temp = TempDir::new().unwrap();
            let usage = TokenUsage {
                input_tokens: input,
                cached_input_tokens: 100_000,
                output_tokens: 10_000,
                reasoning_output_tokens: 2_000,
                total_tokens: input + 10_000,
            };
            let path = write_rollout(
                temp.path(),
                "rollout-2026-09-05T10-00-00-astra.jsonl",
                &[
                    serde_json::json!({"timestamp":"2026-09-05T10:00:00Z","type":"turn_context","payload":{"model":"gpt-6-astra"}}),
                    serde_json::json!({"timestamp":"2026-09-05T10:00:00Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":tier}}}),
                    token_line("2026-09-05T10:00:01Z", usage, usage),
                ],
            );
            let day = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
            let days = aggregate_events(
                deduplicated_events(vec![parse_session(&path).unwrap()]),
                &[day],
            );
            let point = day_cost_point("2026-09-05", days.get("2026-09-05").unwrap());
            assert_eq!(point.total_tokens, (input + 10_000) as i64);
            assert_eq!(point.model_breakdowns[0].model_name, "gpt-6-astra");
            assert!((point.total_cost.unwrap() - expected).abs() < 1e-9, "{input} {tier}");
        }
    }

    #[test]
    fn sol_rollout_cost_has_no_long_context_surcharge() {
        // 从日志到每日统计，验证跨过 272K 后仍按基础价格且 Fast 按 2 倍计费。
        for (input, tier, expected) in [
            (272_000, "default", 0.928),
            (272_000, "priority", 1.856),
            (300_000, "default", 1.04),
            (300_000, "priority", 2.08),
        ] {
            let temp = TempDir::new().unwrap();
            let usage = TokenUsage {
                input_tokens: input,
                cached_input_tokens: 100_000,
                output_tokens: 10_000,
                reasoning_output_tokens: 2_000,
                total_tokens: input + 10_000,
            };
            let path = write_rollout(
                temp.path(),
                "rollout-2026-09-05T10-00-00-sol.jsonl",
                &[
                    serde_json::json!({"timestamp":"2026-09-05T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.6-sol"}}),
                    serde_json::json!({"timestamp":"2026-09-05T10:00:00Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":tier}}}),
                    token_line("2026-09-05T10:00:01Z", usage, usage),
                ],
            );
            let day = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
            let days = aggregate_events(
                deduplicated_events(vec![parse_session(&path).unwrap()]),
                &[day],
            );
            let point = day_cost_point("2026-09-05", days.get("2026-09-05").unwrap());
            assert_eq!(point.total_tokens, (input + 10_000) as i64);
            assert_eq!(point.model_breakdowns[0].model_name, "gpt-5.6-sol");
            assert!((point.total_cost.unwrap() - expected).abs() < 1e-9, "{input} {tier}");
        }
    }

    #[test]
    fn ultrafast_rollouts_use_the_rate_at_each_event() {
        // 太平洋时间 3 月 1 日零点前后用量不同，切回标准档后不再加价。
        let before = "2027-03-01T07:59:59Z";
        let cutoff = "2027-03-01T08:00:00Z";
        let after = "2027-03-01T08:00:01Z";
        let input = |tokens| TokenUsage {
            input_tokens: tokens,
            total_tokens: tokens,
            ..TokenUsage::default()
        };
        for (model, expected_cost) in [
            ("gpt-6.2-astra", 128.0),
            ("gpt-6.2-sol", 32.0),
            ("gpt-6-astra", 190.0),
            ("gpt-6.1-sol", 38.0),
        ] {
            let temp = TempDir::new().unwrap();
            let path = write_rollout(
                temp.path(),
                "rollout-2027-03-01T07-59-59-ultrafast.jsonl",
                &[
                    serde_json::json!({"timestamp":before,"type":"turn_context","payload":{"model":model}}),
                    serde_json::json!({"timestamp":before,"type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"ultrafast"}}}),
                    token_line(before, input(1_000_000), input(1_000_000)),
                    token_line(cutoff, input(2_000_000), input(3_000_000)),
                    serde_json::json!({"timestamp":after,"type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"standard"}}}),
                    token_line(after, input(1_000_000), input(4_000_000)),
                ],
            );
            let days = aggregate_events(
                deduplicated_events(vec![parse_session(&path).unwrap()]),
                &[utc_now(before).date_naive(), utc_now(after).date_naive()],
            );
            let points: Vec<_> = days
                .iter()
                .map(|(day, usage)| day_cost_point(day, usage))
                .collect();
            assert_eq!(points.iter().map(|p| p.total_tokens).sum::<i64>(), 4_000_000);
            assert_eq!(
                points.iter().map(|p| p.total_cost.unwrap()).sum::<f64>(),
                expected_cost,
                "{model}"
            );
        }
    }

    #[test]
    fn auto_review_rollouts_use_date_based_pricing() {
        // 日期分界前保留 GPT-5.4，分界起按 Luna 计价，展示仍保留原模型名。
        for (date, expected) in [("2026-07-08", 0.2875), ("2026-07-09", 0.023)] {
            let temp = TempDir::new().unwrap();
            let usage = TokenUsage {
                input_tokens: 100_000,
                cached_input_tokens: 50_000,
                output_tokens: 10_000,
                reasoning_output_tokens: 0,
                total_tokens: 110_000,
            };
            let path = write_rollout(
                temp.path(),
                "review.jsonl",
                &[
                    serde_json::json!({"timestamp":format!("{date}T10:00:00Z"),"type":"turn_context","payload":{"model":"codex-auto-review"}}),
                    token_line(&format!("{date}T10:00:01Z"), usage, usage),
                ],
            );
            let day = NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap();
            let days = aggregate_events(
                deduplicated_events(vec![parse_session(&path).unwrap()]),
                &[day],
            );
            let point = day_cost_point(date, days.get(date).unwrap());
            assert_eq!(point.model_breakdowns[0].model_name, "codex-auto-review");
            assert!((point.total_cost.unwrap() - expected).abs() < 1e-9);
        }
    }

    #[test]
    fn sol_short_context_uses_current_static_price() {
        let bucket = TokenBucket {
            display_model: "gpt-5.6-sol".to_string(),
            billing_model: "gpt-5.6-sol".to_string(),
            speed: SpeedTier::Standard,
            context: ContextTier::Standard,
            usage: TokenUsage {
                input_tokens: 2_000_000,
                cached_input_tokens: 1_000_000,
                output_tokens: 1_000_000,
                reasoning_output_tokens: 0,
                total_tokens: 3_000_000,
            },
        };
        assert!((bucket_cost(&bucket) - 24.4).abs() < 1e-9);
    }

    #[test]
    fn completed_day_cache_is_not_rewritten_after_source_disappears() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join(".codex");
        let cache = temp.path().join("cache/codex.json");
        let usage = TokenUsage {
            input_tokens: 100,
            cached_input_tokens: 0,
            output_tokens: 10,
            reasoning_output_tokens: 0,
            total_tokens: 110,
        };
        let path = write_rollout(
            &root,
            "rollout-2026-08-24T10-00-00-a.jsonl",
            &[
                serde_json::json!({"timestamp":"2026-08-24T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5"}}),
                token_line("2026-08-24T10:00:01Z", usage, usage),
            ],
        );
        let first =
            build_snapshot(&[root.clone()], &cache, utc_now("2026-08-25T12:00:00Z")).unwrap();
        fs::remove_file(path).unwrap();
        let second = build_snapshot(&[root], &cache, utc_now("2026-08-25T12:05:00Z")).unwrap();
        assert_eq!(first.last30_days_tokens, second.last30_days_tokens);
        assert_eq!(first.last30_days_cost_usd, second.last30_days_cost_usd);
    }

    #[test]
    fn service_tier_state_applies_to_following_token_events() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join(".codex");
        let usage = TokenUsage {
            input_tokens: 1_000,
            cached_input_tokens: 0,
            output_tokens: 100,
            reasoning_output_tokens: 0,
            total_tokens: 1_100,
        };
        let path = write_rollout(
            &root,
            "rollout-2026-08-25T10-00-00-a.jsonl",
            &[
                serde_json::json!({"timestamp":"2026-08-25T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.6-sol"}}),
                serde_json::json!({"timestamp":"2026-08-25T10:00:00Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"priority"}}}),
                token_line("2026-08-25T10:00:01Z", usage, usage),
            ],
        );
        let parsed = parse_session(&path).unwrap();
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.events[0].speed, EventSpeed::Fast);
    }

    #[test]
    fn completed_day_cache_keeps_speed_and_context_dimensions() {
        // The public snapshot is summed, but the persisted token ledger must retain
        // both dimensions for a future UI that presents them separately.
        let temp = TempDir::new().unwrap();
        let root = temp.path().join(".codex");
        let cache_path = temp.path().join("cache/codex.json");
        let long_usage = TokenUsage {
            input_tokens: 300_000,
            cached_input_tokens: 100_000,
            output_tokens: 10_000,
            reasoning_output_tokens: 2_000,
            total_tokens: 310_000,
        };
        let short_usage = TokenUsage {
            input_tokens: 1_000,
            cached_input_tokens: 100,
            output_tokens: 100,
            reasoning_output_tokens: 10,
            total_tokens: 1_100,
        };
        let mut cumulative = long_usage;
        cumulative.add(short_usage);
        write_rollout(
            &root,
            "rollout-2026-08-24T10-00-00-a.jsonl",
            &[
                serde_json::json!({"timestamp":"2026-08-24T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.6-terra"}}),
                serde_json::json!({"timestamp":"2026-08-24T10:00:00Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"standard"}}}),
                token_line("2026-08-24T10:00:01Z", long_usage, long_usage),
                serde_json::json!({"timestamp":"2026-08-24T10:00:02Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"priority"}}}),
                token_line("2026-08-24T10:00:03Z", short_usage, cumulative),
            ],
        );

        build_snapshot(
            &[root.clone()],
            &cache_path,
            utc_now("2026-08-25T12:00:00Z"),
        )
        .unwrap();
        let cache = read_cache(&cache_path, &[root.to_string_lossy().into_owned()]);
        let buckets = &cache.days["2026-08-24"].buckets;
        assert_eq!(buckets.len(), 2);
        assert!(buckets.iter().any(|bucket| {
            bucket.speed == SpeedTier::Standard && bucket.context == ContextTier::Long
        }));
        assert!(buckets.iter().any(|bucket| {
            bucket.speed == SpeedTier::Fast && bucket.context == ContextTier::Standard
        }));
    }

    #[test]
    fn archived_turns_keep_own_usage_and_deduplicate_inherited_history() {
        // 真实归档会把继承历史和 fork 后数日的自身使用都压成同一外层时间。
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let usage = |tokens| TokenUsage {
            input_tokens: tokens,
            total_tokens: tokens,
            ..TokenUsage::default()
        };
        let turn = |id: &str, started: &str, outer: &str, tokens, total| {
            vec![
                serde_json::json!({"timestamp":outer,"type":"event_msg","payload":{"type":"task_started","turn_id":id,"started_at":utc_now(started).timestamp()}}),
                serde_json::json!({"timestamp":outer,"type":"turn_context","payload":{"turn_id":id,"model":"gpt-5.6-sol"}}),
                token_line(outer, usage(tokens), usage(total)),
            ]
        };
        let meta = |id: &str, parent: Option<&str>, at: &str| serde_json::json!({"timestamp":at,"type":"session_meta","payload":{"id":id,"forked_from_id":parent}});
        let mut parent = vec![meta("parent", None, "2026-08-23T09:00:00Z")];
        parent.extend(turn(
            "original-turn",
            "2026-08-23T10:00:00Z",
            "2026-08-23T10:01:00Z",
            100,
            100,
        ));
        let parent_path = write_rollout(root, "rollout-2026-08-23-parent.jsonl", &parent);

        let mut child = vec![meta("child", Some("parent"), "2026-08-24T10:00:00Z")];
        child.extend(turn(
            "original-turn",
            "2026-08-23T10:00:00Z",
            "2026-08-24T10:00:00Z",
            100,
            100,
        ));
        child[3]["timestamp"] = Value::from("2026-08-24T10:00:00.001Z");
        // 重建插入的 synthetic turn 不能覆盖真实 context。
        child.push(serde_json::json!({"timestamp":"2026-08-24T10:00:00Z","type":"event_msg","payload":{"type":"task_started","turn_id":"rollout-2","started_at":utc_now("2026-08-24T10:00:00Z").timestamp()}}));
        child.push(token_line("2026-08-24T10:00:00Z", usage(100), usage(100)));
        child.extend(turn(
            "child-turn",
            "2026-08-24T10:00:00Z",
            "2026-08-24T10:00:00Z",
            200,
            300,
        ));
        child.extend(turn(
            "later-child-turn",
            "2026-08-25T10:00:00Z",
            "2026-08-24T10:00:00Z",
            300,
            600,
        ));
        let child_path = write_rollout(root, "rollout-2026-08-24-child.jsonl", &child);

        let mut grandchild = child.clone();
        grandchild[0] = meta("grandchild", Some("child"), "2026-08-26T10:00:00Z");
        for line in &mut grandchild[1..] {
            line["timestamp"] = Value::from("2026-08-26T10:00:00Z");
        }
        grandchild.extend(turn(
            "grandchild-turn",
            "2026-08-26T10:00:00Z",
            "2026-08-26T10:00:00Z",
            400,
            1000,
        ));
        let grandchild_path =
            write_rollout(root, "rollout-2026-08-26-grandchild.jsonl", &grandchild);

        // 相同 session id 的恢复分段有独立 turn，不能只取最后一个文件。
        let mut resumed = vec![meta("parent", None, "2026-08-27T10:00:00Z")];
        resumed.extend(turn(
            "resumed-turn",
            "2026-08-27T10:00:00Z",
            "2026-08-27T10:00:01Z",
            500,
            500,
        ));
        let resumed_path = write_rollout(root, "rollout-2026-08-27-parent-resumed.jsonl", &resumed);
        for paths in [
            vec![&parent_path, &child_path, &grandchild_path, &resumed_path],
            vec![&grandchild_path, &resumed_path, &child_path, &parent_path],
            vec![&grandchild_path, &resumed_path],
        ] {
            let events = deduplicated_events(
                paths
                    .into_iter()
                    .map(|path| parse_session(path).unwrap())
                    .collect(),
            );
            assert_eq!(events.len(), 5);
            assert_eq!(
                events
                    .iter()
                    .map(|event| event.usage.total_tokens)
                    .sum::<u64>(),
                1500
            );
            let later = events
                .iter()
                .find(|event| event.turn_id.as_deref() == Some("later-child-turn"))
                .unwrap();
            assert_eq!(
                later.timestamp,
                utc_now("2026-08-25T10:00:00Z").with_timezone(&Utc)
            );
        }
        let events = deduplicated_events(vec![
            parse_session(&child_path).unwrap(),
            parse_session(&parent_path).unwrap(),
        ]);
        let original = events
            .iter()
            .find(|event| event.turn_id.as_deref() == Some("original-turn"))
            .unwrap();
        assert_eq!(
            original.timestamp,
            utc_now("2026-08-23T10:01:00Z").with_timezone(&Utc)
        );

        // 归档移动既不改变身份，也不改变缺失父文件时能恢复的使用。
        let archive = root.join("archived_sessions");
        fs::create_dir(&archive).unwrap();
        fs::rename(&child_path, archive.join(child_path.file_name().unwrap())).unwrap();
        let files = discover_rollouts(
            &[root.to_path_buf()],
            NaiveDate::from_ymd_opt(2026, 8, 23).unwrap(),
            &Local,
        )
        .unwrap();
        assert_eq!(
            deduplicated_events(
                files
                    .iter()
                    .map(|path| parse_session(path).unwrap())
                    .collect()
            )
            .len(),
            5
        );
    }

    #[test]
    fn legacy_parent_prefixes_are_immutable_and_dense_own_events_survive() {
        // 无 turn id 的旧日志使用已证明相同的父前缀；不能把密集自身调用当成重放。
        let temp = TempDir::new().unwrap();
        let mut paths = Vec::new();
        for (id, parent, tokens) in [
            ("a", None, vec![10]),
            ("b", Some("a"), vec![10, 20]),
            ("c", Some("b"), vec![10, 20, 30]),
        ] {
            let mut lines = vec![
                serde_json::json!({"timestamp":"2026-08-25T10:00:00Z","type":"session_meta","payload":{"id":id,"forked_from_id":parent}}),
            ];
            let mut total = 0;
            for count in tokens {
                total += count;
                lines.push(token_line(
                    "2026-08-25T10:00:00Z",
                    TokenUsage {
                        input_tokens: count,
                        total_tokens: count,
                        ..TokenUsage::default()
                    },
                    TokenUsage {
                        input_tokens: total,
                        total_tokens: total,
                        ..TokenUsage::default()
                    },
                ));
            }
            paths.push(write_rollout(
                temp.path(),
                &format!("rollout-2026-08-25-{id}.jsonl"),
                &lines,
            ));
        }
        for paths in [paths.clone(), paths.into_iter().rev().collect()] {
            let events = deduplicated_events(
                paths
                    .iter()
                    .map(|path| parse_session(path).unwrap())
                    .collect(),
            );
            assert_eq!(
                events
                    .iter()
                    .map(|event| event.usage.total_tokens)
                    .sum::<u64>(),
                60
            );
        }
    }

    #[test]
    fn configured_profiles_extend_default_and_environment_roots() {
        // XDG 配置由调用方定位；配置中的其他 provider 和空路径不进入 Codex 扫描。
        let temp = TempDir::new().unwrap();
        let config = temp.path().join("config.json");
        fs::write(
            &config,
            serde_json::json!({"providers":[
                {"id":"codex","codexProfileHomePaths":[" ~/.personal ","~/.codex","", "/extra"]},
                {"id":"claude","codexProfileHomePaths":["/unrelated"]}
            ]})
            .to_string(),
        )
        .unwrap();
        let home = Path::new("/user");
        assert_eq!(
            configured_codex_roots(home, " ~/.env, /extra ", &config),
            vec![
                PathBuf::from("/extra"),
                home.join(".codex"),
                home.join(".env"),
                home.join(".personal")
            ]
        );
        assert_eq!(
            configured_codex_roots(home, "", &temp.path().join("missing")),
            vec![home.join(".codex")]
        );
    }

    #[test]
    fn independent_turns_with_identical_counters_are_not_duplicates() {
        // 两个并发 turn 可以具有相同外层时间和 usage；只有同一真实 turn 的副本才可合并。
        let temp = TempDir::new().unwrap();
        let usage = TokenUsage {
            input_tokens: 100,
            total_tokens: 100,
            ..TokenUsage::default()
        };
        let mut sessions = Vec::new();
        for id in ["first", "second"] {
            let path = write_rollout(
                temp.path(),
                &format!("rollout-2026-08-25-{id}.jsonl"),
                &[
                    serde_json::json!({"timestamp":"2026-08-25T10:00:00Z","type":"turn_context","payload":{"turn_id":id,"model":"gpt-5"}}),
                    token_line("2026-08-25T10:00:01Z", usage, usage),
                ],
            );
            sessions.push(parse_session(&path).unwrap());
        }
        assert_eq!(
            deduplicated_events(sessions)
                .iter()
                .map(|event| event.usage.total_tokens)
                .sum::<u64>(),
            200
        );
    }

    #[test]
    fn changed_roots_and_old_algorithm_versions_rebuild_completed_days() {
        // 新 profile 与旧算法缓存都必须重扫，不能复用旧 completed-day 总数掩盖变化。
        let temp = TempDir::new().unwrap();
        let roots = [temp.path().join("default"), temp.path().join("personal")];
        for (index, root) in roots.iter().enumerate() {
            let tokens = (index as u64 + 1) * 100;
            let usage = TokenUsage {
                input_tokens: tokens,
                total_tokens: tokens,
                ..TokenUsage::default()
            };
            let path = write_rollout(
                root,
                "rollout-2026-08-24-usage.jsonl",
                &[token_line("2026-08-24T10:00:01Z", usage, usage)],
            );
            // 一个 profile 保留两种格式，另一个只剩压缩归档，重算时均应恰好计入一次。
            let compressed = zstd::encode_all(File::open(&path).unwrap(), 1).unwrap();
            fs::write(path.with_extension("jsonl.zst"), compressed).unwrap();
            if index == 1 {
                fs::remove_file(path).unwrap();
            }
        }
        let cache_path = temp.path().join("cache.json");
        let now = utc_now("2026-08-25T12:00:00Z");
        build_snapshot(&roots[..1], &cache_path, now).unwrap();
        build_snapshot(&roots, &cache_path, now).unwrap();
        let keys = roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let mut cache = read_cache(&cache_path, &keys);
        assert_eq!(
            cache.days["2026-08-24"]
                .buckets
                .iter()
                .map(|bucket| bucket.usage.total_tokens)
                .sum::<u64>(),
            300
        );
        cache.version = CACHE_VERSION - 1;
        cache.days.get_mut("2026-08-24").unwrap().buckets.clear();
        write_cache(&cache_path, &cache).unwrap();
        build_snapshot(&roots, &cache_path, now).unwrap();
        assert_eq!(
            read_cache(&cache_path, &keys).days["2026-08-24"]
                .buckets
                .iter()
                .map(|bucket| bucket.usage.total_tokens)
                .sum::<u64>(),
            300
        );
    }

    #[test]
    fn archived_counter_snapshot_before_turn_identity_is_not_usage() {
        // 真实归档开头快照的 last 仅有 total_tokens；四个计费分量为零，不是新增请求。
        let temp = TempDir::new().unwrap();
        let baseline = TokenUsage {
            input_tokens: 98_751_339,
            cached_input_tokens: 96_345_344,
            output_tokens: 199_064,
            reasoning_output_tokens: 75_667,
            total_tokens: 98_950_403,
        };
        let usage = TokenUsage {
            input_tokens: 98_277,
            output_tokens: 788,
            reasoning_output_tokens: 105,
            total_tokens: 99_065,
            ..TokenUsage::default()
        };
        let mut total = baseline;
        total.add(usage);
        let mut sessions = Vec::new();
        for index in 0..27 {
            let timestamp = format!("2026-08-21T10:{index:02}:00Z");
            let path = write_rollout(
                temp.path(),
                &format!("rollout-2026-08-21-child-{index}.jsonl"),
                &[
                    serde_json::json!({"timestamp":timestamp,"type":"session_meta","payload":{"id":format!("child-{index}"),"forked_from_id":"missing-parent"}}),
                    serde_json::json!({"timestamp":timestamp,"type":"compacted","payload":{"latest_token_usage_record":null}}),
                    token_line(
                        &timestamp,
                        TokenUsage {
                            total_tokens: 72_866,
                            ..TokenUsage::default()
                        },
                        baseline,
                    ),
                    serde_json::json!({"timestamp":timestamp,"type":"event_msg","payload":{"type":"task_started","turn_id":"rollout-2","started_at":utc_now(&timestamp).timestamp()}}),
                    serde_json::json!({"timestamp":timestamp,"type":"event_msg","payload":{"type":"task_complete","turn_id":"completed-turn","completed_at":utc_now("2026-08-20T16:39:29Z").timestamp()}}),
                    serde_json::json!({"timestamp":timestamp,"type":"event_msg","payload":{"type":"task_started","turn_id":"inherited-turn","started_at":utc_now("2026-08-20T16:45:01Z").timestamp()}}),
                    token_line(&timestamp, usage, total),
                ],
            );
            let session = parse_session(&path).unwrap();
            assert_eq!(session.events.len(), 1);
            assert_eq!(session.events[0].turn_id.as_deref(), Some("inherited-turn"));
            sessions.push(session);
        }
        let events = deduplicated_events(sessions);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].usage.total_tokens, 99_065);
    }
}
