//! Local Antigravity token + API-equivalent cost history from conversation SQLite DBs.
//!
//! Reads `~/.gemini/antigravity/conversations/*.db` (including live `-wal` files),
//! `~/.gemini/antigravity-cli/conversations/*.db`, and `~/.gemini/antigravity-cache/sessions/*.db`.
//! Also reads each T3 Code instance's `antigravity-acp/conversations/*.db`.
//!
//! Unlike upstream `codexbar`'s per-file `(session, responseId)` deduplication, this
//! scanner deduplicates globally by `response_id` (falling back to `request_id` or
//! `(origin_cascade_id, row_idx)`). That prevents `/btw` side-branches and forked
//! conversations — which copy the parent's historical `gen_metadata` and `steps` rows
//! into a new `.db` file — from double-counting previous days' usage.

use crate::local_cost::{CostCoverage, CostSnapshot, DailyCostPoint, ModelCostPoint};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, UNIX_EPOCH};

const HISTORY_DAYS: i64 = 30;
const MTIME_SAFETY_MARGIN_DAYS: i64 = 2;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;
const MIN_VALID_EPOCH_SECS: i64 = 1_500_000_000;
const MAX_VALID_EPOCH_SECS: i64 = 2_500_000_000;

/// Explicit pricing aliases matching the plasmoid's alias table plus upstream CodexBar.
const PRICING_ALIASES: &[(&str, &str)] = &[
    ("gemini-3.8-flash-h", "gemini-3.8-flash"),
    ("gemini-3.8-flash-n", "gemini-3.8-flash"),
    ("gemini-3.8-flash-q", "gemini-3.8-flash"),
    ("gemini-3.7-flash-safety-le", "gemini-3.7-flash"),
    ("gemini-3.7-flash-control", "gemini-3.7-flash"),
    ("gemini-4-argon-trial", "gemini-4-argon"),
    ("gemini-pro-orchestrator-g1-pro", "gemini-4-argon"),
    ("gemini-flash-worker-agy", "gemini-4-hydrogen"),
    ("claude-opus-5-5-medium", "claude-opus-5-5"),
    ("gpt-oss-120b-medium", "openai/gpt-oss-120b-maas"),
    ("gemini-pro-default", "gemini-3.1-pro-preview"),
    ("gemini-pro-agent", "gemini-3.1-pro-preview"),
    ("gemini-3.1-pro-high", "gemini-3.1-pro-preview"),
    ("gemini-3.1-pro-low", "gemini-3.1-pro-preview"),
];

const VARIANT_SUFFIXES: &[&str] = &["-tiered", "-high", "-low", "-medium", "-thinking"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum EventIdentity {
    ResponseId(String),
    RequestId(String),
    OriginRow { cascade_id: String, row_idx: i64 },
}

#[derive(Debug, Clone)]
struct UsageEvent {
    ts_ms: i64,
    model: String,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    cache_read_tokens: u64,
}

impl UsageEvent {
    fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.reasoning_tokens)
            .saturating_add(self.cache_read_tokens)
    }
}

#[derive(Debug, Clone, Copy)]
struct RateCard {
    input_per_m: f64,
    output_per_m: f64,
    cache_read_per_m: f64,
}

#[derive(Debug, Clone)]
struct ContextTierRate {
    threshold: u64,
    rates: RateCard,
}

#[derive(Debug, Clone)]
struct ModelRates {
    base: RateCard,
    tiers: Vec<ContextTierRate>,
}

impl ModelRates {
    fn cost_usd(&self, event: &UsageEvent) -> f64 {
        let context_tokens = event.input_tokens.saturating_add(event.cache_read_tokens);
        let mut active = self.base;
        let mut best_threshold = 0_u64;
        for tier in &self.tiers {
            if context_tokens > tier.threshold && tier.threshold >= best_threshold {
                active = tier.rates;
                best_threshold = tier.threshold;
            }
        }
        let billable_output = event.output_tokens.saturating_add(event.reasoning_tokens) as f64;
        (event.input_tokens as f64 * active.input_per_m
            + billable_output * active.output_per_m
            + event.cache_read_tokens as f64 * active.cache_read_per_m)
            / 1_000_000.0
    }
}

#[derive(Debug, Default)]
struct PricingCatalog {
    models: HashMap<String, (u8, ModelRates)>,
}

impl PricingCatalog {
    fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::from_json_str(&raw)
    }

    fn from_json_str(raw: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return Self::default();
        };
        let Some(providers) = value
            .pointer("/catalog/providers")
            .and_then(|v| v.as_object())
        else {
            return Self::default();
        };

        let mut catalog = Self::default();
        for (provider_id, provider_val) in providers {
            let rank = provider_priority(provider_id);
            let Some(models) = provider_val.get("models").and_then(|v| v.as_object()) else {
                continue;
            };
            for (model_id, model_val) in models {
                let Some(cost_val) = model_val.get("cost") else {
                    continue;
                };
                let Some(rates) = parse_model_rates(cost_val) else {
                    continue;
                };
                let key = model_id.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                match catalog.models.get(&key) {
                    Some((existing_rank, _)) if *existing_rank <= rank => {}
                    _ => {
                        catalog.models.insert(key, (rank, rates));
                    }
                }
            }
        }
        catalog
    }

    fn lookup(&self, model_name: &str) -> Option<&ModelRates> {
        let normalized = model_name.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return None;
        }
        if let Some(rates) = self.lookup_direct_or_alias(&normalized) {
            return Some(rates);
        }
        let mut candidate = normalized.as_str();
        for _ in 0..4 {
            let mut stripped = None;
            for suffix in VARIANT_SUFFIXES {
                if let Some(prefix) = candidate.strip_suffix(suffix) {
                    if !prefix.is_empty() {
                        stripped = Some(prefix);
                        break;
                    }
                }
            }
            let Some(next) = stripped else {
                break;
            };
            if let Some(rates) = self.lookup_direct_or_alias(next) {
                return Some(rates);
            }
            candidate = next;
        }
        None
    }

    fn lookup_direct_or_alias(&self, name: &str) -> Option<&ModelRates> {
        if let Some((_, rates)) = self.models.get(name) {
            return Some(rates);
        }
        for (alias, target) in PRICING_ALIASES {
            if *alias == name {
                if let Some((_, rates)) = self.models.get(*target) {
                    return Some(rates);
                }
            }
        }
        None
    }
}

fn provider_priority(provider_id: &str) -> u8 {
    match provider_id {
        "google" => 0,
        "anthropic" => 1,
        "openai" => 2,
        _ => 3,
    }
}

fn parse_rate_card(cost: &Value, fallback: Option<RateCard>) -> Option<RateCard> {
    let input = json_nonneg_f64(cost.get("input")).or_else(|| fallback.map(|f| f.input_per_m))?;
    let output =
        json_nonneg_f64(cost.get("output")).or_else(|| fallback.map(|f| f.output_per_m))?;
    let cache_read = json_nonneg_f64(cost.get("cache_read"))
        .or_else(|| json_nonneg_f64(cost.get("cacheRead")))
        .or_else(|| fallback.map(|f| f.cache_read_per_m))
        .unwrap_or(0.0);
    Some(RateCard {
        input_per_m: input,
        output_per_m: output,
        cache_read_per_m: cache_read,
    })
}

fn parse_model_rates(cost: &Value) -> Option<ModelRates> {
    let base = parse_rate_card(cost, None)?;
    let mut tiers = Vec::new();
    if let Some(over_200k) = cost.get("context_over_200k") {
        if let Some(rates) = parse_rate_card(over_200k, Some(base)) {
            tiers.push(ContextTierRate {
                threshold: 200_000,
                rates,
            });
        }
    }
    if let Some(arr) = cost.get("tiers").and_then(|v| v.as_array()) {
        for entry in arr {
            let is_context = entry
                .pointer("/tier/type")
                .and_then(|v| v.as_str())
                .map(|s| s == "context")
                .unwrap_or(false);
            if !is_context {
                continue;
            }
            let Some(size) = entry.pointer("/tier/size").and_then(|v| v.as_u64()) else {
                continue;
            };
            if let Some(rates) = parse_rate_card(entry, Some(base)) {
                tiers.push(ContextTierRate {
                    threshold: size,
                    rates,
                });
            }
        }
    }
    Some(ModelRates { base, tiers })
}

fn json_nonneg_f64(value: Option<&Value>) -> Option<f64> {
    let number = value?.as_f64()?;
    if number.is_finite() && number >= 0.0 {
        Some(number)
    } else {
        None
    }
}

/// Public entry point matching `codex_cost::fetch_codex_cost`.
pub fn fetch_antigravity_cost(home: &Path) -> Result<CostSnapshot> {
    let roots = antigravity_database_roots(home);
    let pricing_path = pricing_catalog_path(home);
    build_snapshot(&roots, &pricing_path, Local::now())
}

fn antigravity_database_roots(home: &Path) -> Vec<PathBuf> {
    let gemini = home.join(".gemini");
    let mut roots = vec![
        gemini.join("antigravity").join("conversations"),
        gemini.join("antigravity-cli").join("conversations"),
        gemini.join("antigravity-cache").join("sessions"),
    ];
    if let Ok(instances) = fs::read_dir(home.join(".t3/userdata/providers/antigravity")) {
        for instance in instances.flatten() {
            roots.push(instance.path().join("antigravity-acp/conversations"));
        }
    }
    roots
}

fn pricing_catalog_path(home: &Path) -> PathBuf {
    let cache_home = env::var("XDG_CACHE_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"));
    cache_home
        .join("CodexBar")
        .join("model-pricing")
        .join("models-dev-v1.json")
}

fn build_snapshot(
    roots: &[PathBuf],
    pricing_path: &Path,
    now: DateTime<Local>,
) -> Result<CostSnapshot> {
    let existing_roots: Vec<&PathBuf> = roots.iter().filter(|root| root.is_dir()).collect();
    if existing_roots.is_empty() {
        return Err(anyhow!(
            "No Antigravity conversation directories found under ~/.gemini/ or ~/.t3/."
        ));
    }

    let today = now.date_naive();
    let window_start = today - Duration::days(HISTORY_DAYS - 1);
    let mtime_cutoff_secs = now
        .timestamp()
        .saturating_sub((HISTORY_DAYS + MTIME_SAFETY_MARGIN_DAYS) * 86_400);

    let db_files = discover_databases(&existing_roots, mtime_cutoff_secs);
    let mut deduped: HashMap<EventIdentity, UsageEvent> = HashMap::new();
    let mut had_read_error = false;

    for db_path in &db_files {
        match read_database_events(db_path) {
            Ok(events) => {
                for (identity, event) in events {
                    merge_deduped(&mut deduped, identity, event);
                }
            }
            Err(_) => {
                had_read_error = true;
            }
        }
    }

    let catalog = PricingCatalog::load(pricing_path);
    let history_established = !had_read_error;

    Ok(aggregate_snapshot(
        deduped.into_values(),
        &catalog,
        window_start,
        today,
        now,
        history_established,
    ))
}

fn discover_databases(roots: &[&PathBuf], mtime_cutoff_secs: i64) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("db") {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            if effective_mtime_secs(&path).is_some_and(|mt| mt < mtime_cutoff_secs) {
                continue;
            }
            files.push(path);
        }
    }
    files.sort();
    files
}

fn effective_mtime_secs(db_path: &Path) -> Option<i64> {
    let db_mt = file_mtime_secs(db_path);
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_mt = file_mtime_secs(Path::new(&wal_os));
    match (db_mt, wal_mt) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn file_mtime_secs(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(duration.as_secs() as i64)
}

fn merge_deduped(
    deduped: &mut HashMap<EventIdentity, UsageEvent>,
    identity: EventIdentity,
    candidate: UsageEvent,
) {
    match deduped.get_mut(&identity) {
        None => {
            deduped.insert(identity, candidate);
        }
        Some(existing) => {
            let candidate_has_model = !candidate.model.is_empty();
            let existing_has_model = !existing.model.is_empty();
            let replace = (candidate_has_model && !existing_has_model)
                || (candidate_has_model == existing_has_model
                    && (candidate.total_tokens() > existing.total_tokens()
                        || (candidate.total_tokens() == existing.total_tokens()
                            && candidate.ts_ms < existing.ts_ms)));
            if replace {
                *existing = candidate;
            }
        }
    }
}

fn read_database_events(db_path: &Path) -> Result<Vec<(EventIdentity, UsageEvent)>> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.busy_timeout(StdDuration::from_millis(SQLITE_BUSY_TIMEOUT_MS));

    let has_gen = has_table(&conn, "gen_metadata")?;
    let has_steps = has_table(&conn, "steps")?;
    if !has_gen || !has_steps {
        return Ok(Vec::new());
    }

    let (step_ts_by_idx, step_ts_by_bot) = read_step_timestamps(&conn)?;
    let db_stem = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let mut stmt = conn.prepare(
        "SELECT idx, data FROM main.gen_metadata WHERE typeof(data) = 'blob' ORDER BY idx",
    )?;
    let rows = stmt.query_map([], |row| {
        let idx: i64 = row.get(0)?;
        let blob: Vec<u8> = row.get(1)?;
        Ok((idx, blob))
    })?;

    let mut bot_cursors: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for row in rows {
        let Ok((row_idx, blob)) = row else {
            continue;
        };
        let Some(parsed) = parse_gen_metadata(&blob) else {
            continue;
        };
        let output_tokens = parsed.output_tokens.unwrap_or_else(|| {
            parsed
                .combined_output_tokens
                .saturating_sub(parsed.reasoning_tokens)
        });
        let total = parsed
            .input_tokens
            .saturating_add(output_tokens)
            .saturating_add(parsed.reasoning_tokens)
            .saturating_add(parsed.cache_read_tokens);
        if total == 0 {
            continue;
        }

        let ts_ms = resolve_row_timestamp(
            parsed.last_step_index,
            parsed.bot_id.as_deref(),
            &step_ts_by_idx,
            &step_ts_by_bot,
            &mut bot_cursors,
        );
        let Some(ts_ms) = ts_ms else {
            continue;
        };

        let identity = if let Some(response_id) = parsed.response_id {
            EventIdentity::ResponseId(response_id)
        } else if let Some(request_id) = parsed.request_id {
            EventIdentity::RequestId(request_id)
        } else {
            EventIdentity::OriginRow {
                cascade_id: parsed.cascade_id.unwrap_or_else(|| db_stem.clone()),
                row_idx,
            }
        };

        out.push((
            identity,
            UsageEvent {
                ts_ms,
                model: parsed.model.unwrap_or_default(),
                input_tokens: parsed.input_tokens,
                output_tokens,
                reasoning_tokens: parsed.reasoning_tokens,
                cache_read_tokens: parsed.cache_read_tokens,
            },
        ));
    }

    Ok(out)
}

fn has_table(conn: &Connection, table: &str) -> Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            [table],
            |row| row.get(0),
        )
        .ok();
    Ok(exists.is_some())
}

fn read_step_timestamps(
    conn: &Connection,
) -> Result<(HashMap<i64, i64>, HashMap<String, Vec<(i64, i64)>>)> {
    let mut stmt = conn.prepare(
        "SELECT idx, metadata FROM main.steps WHERE typeof(metadata) = 'blob' ORDER BY idx",
    )?;
    let rows = stmt.query_map([], |row| {
        let idx: i64 = row.get(0)?;
        let blob: Vec<u8> = row.get(1)?;
        Ok((idx, blob))
    })?;

    let mut by_idx = HashMap::new();
    let mut by_bot: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    for row in rows {
        let Ok((idx, blob)) = row else {
            continue;
        };
        let (ts_ms, bot_id) = parse_step_metadata(&blob);
        if let Some(ts_ms) = ts_ms {
            by_idx.insert(idx, ts_ms);
            if let Some(bot_id) = bot_id {
                by_bot.entry(bot_id).or_default().push((idx, ts_ms));
            }
        }
    }
    Ok((by_idx, by_bot))
}

fn resolve_row_timestamp(
    last_step_index: Option<i64>,
    bot_id: Option<&str>,
    step_ts_by_idx: &HashMap<i64, i64>,
    step_ts_by_bot: &HashMap<String, Vec<(i64, i64)>>,
    bot_cursors: &mut HashMap<String, usize>,
) -> Option<i64> {
    if let Some(lsi) = last_step_index {
        if let Some(&ts_ms) = step_ts_by_idx.get(&lsi) {
            return Some(ts_ms);
        }
    }
    let bot = bot_id?;
    let occurrences = step_ts_by_bot.get(bot)?;
    if occurrences.is_empty() {
        return None;
    }
    let cursor = bot_cursors.entry(bot.to_string()).or_insert(0);
    let idx = (*cursor).min(occurrences.len() - 1);
    *cursor += 1;
    Some(occurrences[idx].1)
}

#[derive(Default)]
struct DayAccumulator {
    total_tokens: u64,
    priced_cost: f64,
    estimated_count: u64,
    unpriced_count: u64,
    // model_name -> (tokens, Option<cost_sum>)
    models: BTreeMap<String, (u64, Option<f64>)>,
}

fn aggregate_snapshot<I>(
    events: I,
    catalog: &PricingCatalog,
    window_start: NaiveDate,
    today: NaiveDate,
    now: DateTime<Local>,
    history_established: bool,
) -> CostSnapshot
where
    I: IntoIterator<Item = UsageEvent>,
{
    let tz = *now.offset();
    let mut by_day: BTreeMap<String, DayAccumulator> = BTreeMap::new();
    let mut total_estimated: u64 = 0;
    let mut total_unpriced: u64 = 0;
    let mut last30_tokens: u64 = 0;
    let mut last30_cost: f64 = 0.0;

    for event in events {
        let Some(local_dt) = tz.timestamp_millis_opt(event.ts_ms).single() else {
            continue;
        };
        let date = local_dt.date_naive();
        if date < window_start || date > today {
            continue;
        }
        let day_key = date.format("%Y-%m-%d").to_string();
        let tokens = event.total_tokens();
        let model_name = if event.model.trim().is_empty() {
            "unknown".to_string()
        } else {
            event.model.trim().to_string()
        };
        let event_cost = catalog.lookup(&model_name).map(|rates| rates.cost_usd(&event));

        let day = by_day.entry(day_key).or_default();
        day.total_tokens = day.total_tokens.saturating_add(tokens);
        last30_tokens = last30_tokens.saturating_add(tokens);

        let model_entry = day.models.entry(model_name).or_insert((0, None));
        model_entry.0 = model_entry.0.saturating_add(tokens);

        if let Some(cost) = event_cost {
            day.priced_cost += cost;
            day.estimated_count += 1;
            total_estimated += 1;
            last30_cost += cost;
            model_entry.1 = Some(model_entry.1.unwrap_or(0.0) + cost);
        } else {
            day.unpriced_count += 1;
            total_unpriced += 1;
        }
    }

    let today_key = today.format("%Y-%m-%d").to_string();
    let mut session_tokens: i64 = 0;
    let mut session_cost_usd: Option<f64> = if history_established {
        Some(0.0)
    } else {
        None
    };

    let daily: Vec<DailyCostPoint> = by_day
        .into_iter()
        .map(|(date, acc)| {
            let mut model_breakdowns: Vec<ModelCostPoint> = acc
                .models
                .into_iter()
                .map(|(model_name, (tokens, cost))| ModelCostPoint {
                    model_name,
                    cost: cost.map(round_money),
                    total_tokens: clamp_i64(tokens),
                })
                .collect();
            model_breakdowns.sort_by(|a, b| {
                b.cost
                    .unwrap_or(-1.0)
                    .partial_cmp(&a.cost.unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.total_tokens.cmp(&a.total_tokens))
                    .then_with(|| a.model_name.cmp(&b.model_name))
            });
            let day_cost = if acc.estimated_count > 0 {
                Some(round_money(acc.priced_cost))
            } else {
                None
            };
            let day_tokens = clamp_i64(acc.total_tokens);
            if date == today_key {
                session_tokens = day_tokens;
                session_cost_usd = day_cost;
            }
            DailyCostPoint {
                date,
                total_cost: day_cost,
                total_tokens: day_tokens,
                coverage: Some(CostCoverage {
                    priced: 0,
                    estimated: acc.estimated_count,
                    unpriced: acc.unpriced_count,
                    unmetered: 0,
                }),
                model_breakdowns,
            }
        })
        .collect();

    let last30_days_cost_usd = if total_estimated > 0 {
        Some(round_money(last30_cost))
    } else if last30_tokens == 0 && history_established {
        Some(0.0)
    } else {
        None
    };

    CostSnapshot {
        provider: "antigravity".to_string(),
        source: "local".to_string(),
        session_cost_usd,
        session_tokens,
        last30_days_cost_usd,
        last30_days_tokens: clamp_i64(last30_tokens),
        currency_code: "USD".to_string(),
        session_label: "Today".to_string(),
        last30_days_label: "30d".to_string(),
        updated_at: now.with_timezone(&Utc),
        history_coverage_is_established: Some(history_established),
        coverage: Some(CostCoverage {
            priced: 0,
            estimated: total_estimated,
            unpriced: total_unpriced,
            unmetered: 0,
        }),
        daily,
    }
}

fn round_money(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn clamp_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

// --- Minimal protobuf wire decoder -------------------------------------------

enum WireValue<'a> {
    Varint(u64),
    Fixed64,
    Bytes(&'a [u8]),
    Fixed32,
}

struct ProtoIter<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ProtoIter<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_varint(&mut self) -> Option<u64> {
        let mut result = 0_u64;
        let mut shift = 0_u32;
        while self.pos < self.buf.len() {
            let byte = self.buf[self.pos];
            self.pos += 1;
            if shift < 64 {
                result |= ((byte & 0x7f) as u64) << shift;
            }
            if byte & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
            if shift > 70 {
                return None;
            }
        }
        None
    }
}

impl<'a> Iterator for ProtoIter<'a> {
    type Item = (u32, WireValue<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.buf.len() {
            return None;
        }
        let tag = self.read_varint()?;
        let field_number = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        if field_number == 0 {
            return None;
        }
        match wire_type {
            0 => Some((field_number, WireValue::Varint(self.read_varint()?))),
            1 => {
                if self.pos + 8 > self.buf.len() {
                    return None;
                }
                self.pos += 8;
                Some((field_number, WireValue::Fixed64))
            }
            2 => {
                let len = self.read_varint()? as usize;
                let end = self.pos.checked_add(len)?;
                if end > self.buf.len() {
                    return None;
                }
                let slice = &self.buf[self.pos..end];
                self.pos = end;
                Some((field_number, WireValue::Bytes(slice)))
            }
            5 => {
                if self.pos + 4 > self.buf.len() {
                    return None;
                }
                self.pos += 4;
                Some((field_number, WireValue::Fixed32))
            }
            _ => None,
        }
    }
}

fn non_empty_str(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn parse_timestamp_ms(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || bytes.len() > 24 {
        return None;
    }
    let mut seconds: Option<i64> = None;
    let mut nanos: i64 = 0;
    for (field, value) in ProtoIter::new(bytes) {
        if let WireValue::Varint(v) = value {
            match field {
                1 => seconds = Some(v as i64),
                2 => nanos = (v as i64).clamp(0, 999_999_999),
                _ => {}
            }
        }
    }
    let sec = seconds?;
    if !(MIN_VALID_EPOCH_SECS..=MAX_VALID_EPOCH_SECS).contains(&sec) {
        return None;
    }
    sec.checked_mul(1000)?.checked_add(nanos / 1_000_000)
}

fn parse_step_metadata(blob: &[u8]) -> (Option<i64>, Option<String>) {
    let mut ts_ms = None;
    let mut bot_id = None;
    for (field, value) in ProtoIter::new(blob) {
        if let WireValue::Bytes(bytes) = value {
            match field {
                1 if ts_ms.is_none() => ts_ms = parse_timestamp_ms(bytes),
                12 if bot_id.is_none() => bot_id = non_empty_str(bytes),
                _ => {}
            }
        }
    }
    (ts_ms, bot_id)
}

#[derive(Default)]
struct RawGenRow {
    bot_id: Option<String>,
    model: Option<String>,
    input_tokens: u64,
    output_tokens: Option<u64>,
    combined_output_tokens: u64,
    reasoning_tokens: u64,
    cache_read_tokens: u64,
    response_id: Option<String>,
    request_id: Option<String>,
    cascade_id: Option<String>,
    last_step_index: Option<i64>,
}

fn parse_usage_fields(bytes: &[u8], out: &mut RawGenRow) {
    let mut alt_resp_11 = None;
    let mut alt_resp_12 = None;
    for (field, value) in ProtoIter::new(bytes) {
        match (field, value) {
            (2, WireValue::Varint(v)) => out.input_tokens = v,
            (3, WireValue::Varint(v)) => out.combined_output_tokens = v,
            (5, WireValue::Varint(v)) => out.cache_read_tokens = v,
            (7, WireValue::Bytes(b)) => {
                if out.response_id.is_none() {
                    out.response_id = non_empty_str(b);
                }
            }
            (9, WireValue::Varint(v)) => out.reasoning_tokens = v,
            (10, WireValue::Varint(v)) => out.output_tokens = Some(v),
            (11, WireValue::Bytes(b)) => alt_resp_11 = non_empty_str(b),
            (12, WireValue::Bytes(b)) => alt_resp_12 = non_empty_str(b),
            _ => {}
        }
    }
    if out.response_id.is_none() {
        out.response_id = alt_resp_11.or(alt_resp_12);
    }
}

fn parse_gen_metadata(blob: &[u8]) -> Option<RawGenRow> {
    let mut row = RawGenRow::default();
    let mut saw_chat_info = false;
    let mut fallback_f17_usage: Option<&[u8]> = None;

    for (field, value) in ProtoIter::new(blob) {
        match (field, value) {
            (4, WireValue::Bytes(b)) => row.bot_id = non_empty_str(b),
            (1, WireValue::Bytes(chat_bytes)) => {
                saw_chat_info = true;
                for (f2, v2) in ProtoIter::new(chat_bytes) {
                    match (f2, v2) {
                        (4, WireValue::Bytes(usage_bytes)) => {
                            parse_usage_fields(usage_bytes, &mut row);
                        }
                        (17, WireValue::Bytes(gen_bytes)) => {
                            for (f3, v3) in ProtoIter::new(gen_bytes) {
                                if f3 == 2 {
                                    if let WireValue::Bytes(u_bytes) = v3 {
                                        fallback_f17_usage = Some(u_bytes);
                                    }
                                }
                            }
                        }
                        (19, WireValue::Bytes(model_bytes)) => {
                            row.model = non_empty_str(model_bytes);
                        }
                        (20, WireValue::Bytes(kv_bytes)) => {
                            let mut key = None;
                            let mut val = None;
                            for (f3, v3) in ProtoIter::new(kv_bytes) {
                                if let WireValue::Bytes(s) = v3 {
                                    match f3 {
                                        1 => key = non_empty_str(s),
                                        2 => val = non_empty_str(s),
                                        _ => {}
                                    }
                                }
                            }
                            if let (Some(k), Some(v)) = (key.as_deref(), val) {
                                match k {
                                    "last_step_index" => row.last_step_index = v.parse::<i64>().ok(),
                                    "request_id" => row.request_id = Some(v),
                                    "cascade_id" => row.cascade_id = Some(v),
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_chat_info {
        return None;
    }

    let primary_empty = row.input_tokens == 0
        && row.combined_output_tokens == 0
        && row.cache_read_tokens == 0
        && row.reasoning_tokens == 0
        && row.output_tokens.unwrap_or(0) == 0;
    if primary_empty {
        if let Some(u_bytes) = fallback_f17_usage {
            parse_usage_fields(u_bytes, &mut row);
        }
    }

    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_tag(field: u32, wire_type: u8, out: &mut Vec<u8>) {
        encode_varint(((field as u64) << 3) | (wire_type as u64), out);
    }

    fn encode_varint_field(field: u32, value: u64, out: &mut Vec<u8>) {
        encode_tag(field, 0, out);
        encode_varint(value, out);
    }

    fn encode_bytes_field(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
        encode_tag(field, 2, out);
        encode_varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn encode_timestamp(epoch_secs: i64) -> Vec<u8> {
        let mut buf = Vec::new();
        encode_varint_field(1, epoch_secs as u64, &mut buf);
        buf
    }

    fn encode_step_metadata(epoch_secs: i64, bot_id: Option<&str>) -> Vec<u8> {
        let mut buf = Vec::new();
        let ts = encode_timestamp(epoch_secs);
        encode_bytes_field(1, &ts, &mut buf);
        if let Some(bot) = bot_id {
            encode_bytes_field(12, bot.as_bytes(), &mut buf);
        }
        buf
    }

    struct TestGen<'a> {
        bot_id: Option<&'a str>,
        model: &'a str,
        input: u64,
        output: u64,
        reasoning: u64,
        cache_read: u64,
        response_id: Option<&'a str>,
        request_id: Option<&'a str>,
        cascade_id: Option<&'a str>,
        last_step_index: Option<i64>,
    }

    fn encode_gen_metadata(spec: &TestGen<'_>) -> Vec<u8> {
        let mut usage = Vec::new();
        encode_varint_field(2, spec.input, &mut usage);
        encode_varint_field(3, spec.output + spec.reasoning, &mut usage);
        if spec.cache_read > 0 {
            encode_varint_field(5, spec.cache_read, &mut usage);
        }
        if let Some(resp) = spec.response_id {
            encode_bytes_field(7, resp.as_bytes(), &mut usage);
        }
        if spec.reasoning > 0 {
            encode_varint_field(9, spec.reasoning, &mut usage);
        }
        encode_varint_field(10, spec.output, &mut usage);

        let mut chat = Vec::new();
        encode_bytes_field(4, &usage, &mut chat);
        encode_bytes_field(19, spec.model.as_bytes(), &mut chat);
        for (k, v) in [
            ("request_id", spec.request_id.map(str::to_string)),
            ("cascade_id", spec.cascade_id.map(str::to_string)),
            ("last_step_index", spec.last_step_index.map(|i| i.to_string())),
        ] {
            if let Some(val) = v {
                let mut kv = Vec::new();
                encode_bytes_field(1, k.as_bytes(), &mut kv);
                encode_bytes_field(2, val.as_bytes(), &mut kv);
                encode_bytes_field(20, &kv, &mut chat);
            }
        }

        let mut root = Vec::new();
        if let Some(bot) = spec.bot_id {
            encode_bytes_field(4, bot.as_bytes(), &mut root);
        }
        encode_bytes_field(1, &chat, &mut root);
        root
    }

    fn create_conversation_db(
        path: &Path,
        steps: &[(i64, i64, Option<&str>)],
        gens: &[(i64, TestGen<'_>)],
        wal_mode: bool,
    ) {
        let conn = Connection::open(path).unwrap();
        if wal_mode {
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();
        for (idx, ts, bot) in steps {
            conn.execute(
                "INSERT INTO steps (idx, metadata) VALUES (?1, ?2)",
                rusqlite::params![idx, encode_step_metadata(*ts, *bot)],
            )
            .unwrap();
        }
        for (idx, gen) in gens {
            conn.execute(
                "INSERT INTO gen_metadata (idx, data) VALUES (?1, ?2)",
                rusqlite::params![idx, encode_gen_metadata(gen)],
            )
            .unwrap();
        }
    }

    fn write_test_pricing(dir: &Path) -> PathBuf {
        let path = dir.join("models-dev-v1.json");
        fs::write(
            &path,
            r#"{
                "version": 1,
                "catalog": {
                    "providers": {
                        "google": {
                            "models": {
                                "gemini-4-neon": { "cost": { "input": 3.0, "output": 15.0, "cache_read": 0.15 } },
                                "gemini-4-hydrogen": { "cost": { "input": 1.5, "output": 7.5, "cache_read": 0.075 } },
                                "gemini-4-argon": { "cost": { "input": 4.0, "output": 20.0, "cache_read": 0.2 } },
                                "gemini-3.8-flash": { "cost": { "input": 0.75, "output": 3.75, "cache_read": 0.075 } }
                            }
                        },
                        "anthropic": {
                            "models": {
                                "claude-opus-5-5": { "cost": { "input": 4.0, "output": 20.0, "cache_read": 0.2 } }
                            }
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        path
    }

    fn local_epoch_secs(year: i32, month: u32, day: u32, hour: u32) -> i64 {
        Local
            .with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn splits_cross_day_conversation_and_deduplicates_btw_branches_globally() {
        let tmp = TempDir::new().unwrap();
        let conv_dir = tmp.path().join(".gemini/antigravity/conversations");
        fs::create_dir_all(&conv_dir).unwrap();
        let pricing = write_test_pricing(tmp.path());

        let day1_ts = local_epoch_secs(2026, 12, 2, 15);
        let day2_ts = local_epoch_secs(2026, 12, 3, 11);

        // Parent conversation spans Dec 2 and Dec 3.
        create_conversation_db(
            &conv_dir.join("parent-uuid.db"),
            &[(0, day1_ts, Some("bot-1")), (1, day2_ts, Some("bot-2"))],
            &[
                (
                    0,
                    TestGen {
                        bot_id: Some("bot-1"),
                        model: "gemini-4-neon",
                        input: 1_000_000,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: Some("resp-day1"),
                        request_id: Some("req-day1"),
                        cascade_id: Some("parent-uuid"),
                        last_step_index: Some(0),
                    },
                ),
                (
                    1,
                    TestGen {
                        bot_id: Some("bot-2"),
                        model: "gemini-4-neon",
                        input: 1_000_000,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: Some("resp-day2-parent"),
                        request_id: Some("req-day2-parent"),
                        cascade_id: Some("parent-uuid"),
                        last_step_index: Some(1),
                    },
                ),
            ],
            false,
        );

        // Two /btw branches created on Dec 3 copy Dec 2's history (resp-day1) into new DB files.
        for branch_idx in 1..=2 {
            let branch_name = format!("btw-branch-{branch_idx}");
            // Each T3 instance has its own copy of the parent history plus a unique request.
            let branch_dir = tmp.path().join(format!(
                ".t3/userdata/providers/antigravity/{branch_idx}/antigravity-acp/conversations"
            ));
            fs::create_dir_all(&branch_dir).unwrap();
            let resp_new = format!("resp-day2-branch-{branch_idx}");
            let req_new = format!("req-day2-branch-{branch_idx}");
            create_conversation_db(
                &branch_dir.join(format!("{branch_name}.db")),
                &[(0, day1_ts, Some("bot-1")), (1, day2_ts, Some("bot-b"))],
                &[
                    (
                        0,
                        TestGen {
                            bot_id: Some("bot-1"),
                            model: "gemini-4-neon",
                            input: 1_000_000,
                            output: 0,
                            reasoning: 0,
                            cache_read: 0,
                            response_id: Some("resp-day1"),
                            request_id: Some("req-day1"),
                            cascade_id: Some("parent-uuid"),
                            last_step_index: Some(0),
                        },
                    ),
                    (
                        1,
                        TestGen {
                            bot_id: Some("bot-b"),
                            model: "gemini-4-neon",
                            input: 500_000,
                            output: 0,
                            reasoning: 0,
                            cache_read: 0,
                            response_id: Some(&resp_new),
                            request_id: Some(&req_new),
                            cascade_id: Some(&branch_name),
                            last_step_index: Some(1),
                        },
                    ),
                ],
                false,
            );
        }

        let now = Local.with_ymd_and_hms(2026, 12, 3, 22, 0, 0).single().unwrap();
        let snapshot = build_snapshot(&antigravity_database_roots(tmp.path()), &pricing, now).unwrap();

        assert_eq!(snapshot.daily.len(), 2);
        // Dec 2 must only be counted ONCE ($3.00), not 3x ($9.00)!
        assert_eq!(snapshot.daily[0].date, "2026-12-02");
        assert_eq!(snapshot.daily[0].total_tokens, 1_000_000);
        assert_eq!(snapshot.daily[0].total_cost, Some(3.0));
        // Dec 3 includes parent (1M = $3.00) + 2 branches (2 * 0.5M = $3.00) = $6.00.
        assert_eq!(snapshot.daily[1].date, "2026-12-03");
        assert_eq!(snapshot.daily[1].total_tokens, 2_000_000);
        assert_eq!(snapshot.daily[1].total_cost, Some(6.0));
        assert_eq!(snapshot.session_cost_usd, Some(6.0));
        assert_eq!(snapshot.session_tokens, 2_000_000);
        assert_eq!(snapshot.last30_days_cost_usd, Some(9.0));
        assert_eq!(snapshot.last30_days_tokens, 3_000_000);
    }

    #[test]
    fn resolves_aliases_suffixes_unpriced_models_and_bot_id_fallback() {
        let tmp = TempDir::new().unwrap();
        let conv_dir = tmp.path().join("conversations");
        fs::create_dir_all(&conv_dir).unwrap();
        let pricing = write_test_pricing(tmp.path());

        let today_ts = local_epoch_secs(2026, 12, 3, 14);
        create_conversation_db(
            &conv_dir.join("aliases.db"),
            &[
                (0, today_ts, Some("bot-a")),
                (1, today_ts, Some("bot-b")),
                (2, today_ts, Some("bot-c")),
            ],
            &[
                // Alias + bot_id fallback (no last_step_index)
                (
                    0,
                    TestGen {
                        bot_id: Some("bot-a"),
                        model: "gemini-4-argon-trial",
                        input: 1_000_000,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: Some("r1"),
                        request_id: None,
                        cascade_id: None,
                        last_step_index: None,
                    },
                ),
                // Chained variant suffix: -tiered-high -> gemini-4-hydrogen ($1.50/M)
                (
                    1,
                    TestGen {
                        bot_id: Some("bot-b"),
                        model: "gemini-4-hydrogen-tiered-high",
                        input: 1_000_000,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: Some("r2"),
                        request_id: None,
                        cascade_id: None,
                        last_step_index: Some(1),
                    },
                ),
                // Unpriced model -> cost: None, coverage.unpriced: 1
                (
                    2,
                    TestGen {
                        bot_id: Some("bot-c"),
                        model: "mystery-model-x",
                        input: 250_000,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: Some("r3"),
                        request_id: None,
                        cascade_id: None,
                        last_step_index: Some(2),
                    },
                ),
                // Zero-token failed request must be ignored
                (
                    3,
                    TestGen {
                        bot_id: Some("bot-c"),
                        model: "mystery-model-x",
                        input: 0,
                        output: 0,
                        reasoning: 0,
                        cache_read: 0,
                        response_id: None,
                        request_id: None,
                        cascade_id: None,
                        last_step_index: Some(2),
                    },
                ),
            ],
            true,
        );

        let now = Local.with_ymd_and_hms(2026, 12, 3, 22, 0, 0).single().unwrap();
        let snapshot = build_snapshot(&[conv_dir], &pricing, now).unwrap();

        assert_eq!(snapshot.session_cost_usd, Some(5.5));
        assert_eq!(snapshot.session_tokens, 2_250_000);
        assert_eq!(snapshot.coverage.as_ref().unwrap().estimated, 2);
        assert_eq!(snapshot.coverage.as_ref().unwrap().unpriced, 1);

        let day = &snapshot.daily[0];
        let mystery = day
            .model_breakdowns
            .iter()
            .find(|m| m.model_name == "mystery-model-x")
            .unwrap();
        assert_eq!(mystery.cost, None);
        assert_eq!(mystery.total_tokens, 250_000);
    }

    #[test]
    fn reads_uncheckpointed_wal_entries() {
        let tmp = TempDir::new().unwrap();
        let conv_dir = tmp.path().join("conversations");
        fs::create_dir_all(&conv_dir).unwrap();
        let pricing = write_test_pricing(tmp.path());
        let db_path = conv_dir.join("live-wal.db");

        let today_ts = local_epoch_secs(2026, 12, 3, 18);
        // Keep writer connection open in WAL mode with autocheckpoint disabled so writes stay in -wal.
        let writer = Connection::open(&db_path).unwrap();
        writer.pragma_update(None, "journal_mode", "WAL").unwrap();
        writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
                 CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
            )
            .unwrap();
        writer
            .execute(
                "INSERT INTO steps (idx, metadata) VALUES (0, ?1)",
                [encode_step_metadata(today_ts, Some("bot-wal"))],
            )
            .unwrap();
        writer
            .execute(
                "INSERT INTO gen_metadata (idx, data) VALUES (0, ?1)",
                [encode_gen_metadata(&TestGen {
                    bot_id: Some("bot-wal"),
                    model: "gemini-4-neon",
                    input: 200_000,
                    output: 100_000,
                    reasoning: 0,
                    cache_read: 0,
                    response_id: Some("resp-wal"),
                    request_id: None,
                    cascade_id: None,
                    last_step_index: Some(0),
                })],
            )
            .unwrap();

        let now = Local.with_ymd_and_hms(2026, 12, 3, 22, 0, 0).single().unwrap();
        let snapshot = build_snapshot(&[conv_dir], &pricing, now).unwrap();
        // 0.2M * $3 + 0.1M * $15 = $0.6 + $1.5 = $2.1
        assert_eq!(snapshot.session_cost_usd, Some(2.1));
        assert_eq!(snapshot.session_tokens, 300_000);
        drop(writer);
    }
}
