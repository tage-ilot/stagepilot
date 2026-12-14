//! The habit engine: plain counting and rules over the journal. No model, no clock of its own (the
//! caller passes `now`), nothing random, nothing an AI wrote. The same rows always give the same
//! answer in the same order.

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::journal::{
    Bucket, Outcome, Preference, Row, ADD_SONGS, AUTO_PRESENTER, CHOOSE_SETLIST, HUMAN,
    RELOAD_PLAN, SELECT_PLAN, STEP_ORDER, UNKNOWN_TYPE, UPDATE_LENGTHS,
};
use crate::proposals::sha;

const DAY: i64 = 24 * 60 * 60;
/// Only the last 26 weeks count.
pub const WINDOW_DAYS: i64 = 26 * 7;
/// Every count loses half its weight every eight weeks.
pub const HALF_LIFE_DAYS: f64 = 56.0;
pub const MIN_CONFIRMED: f64 = 3.0;
pub const MIN_CONFIDENCE: f64 = 0.6;
/// Removed or rejected on this many separate days within `SUPPRESS_DAYS`: never suggested.
pub const SUPPRESS_AFTER: u32 = 2;
pub const SUPPRESS_DAYS: i64 = 8 * 7;
pub const MAX_CANDIDATES: usize = 3;
pub const MAX_HABIT_ROWS: usize = 100;
const EPS: f64 = 1e-9;

pub const THIN_HISTORY: &str =
    "Fewer than 3 past setups. Ask the user what they want, then propose it.";
pub const NOTHING_CLEAR: &str = "Nothing has been done the same way often enough to suggest. Ask the user what they want, then propose it.";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CtxKey {
    pub service_type: String,
    pub weekday: u8,
    pub bucket: Bucket,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Confirmed,
    Edited,
    Rejected,
    Neutral,
}

fn class_of(row: &Row) -> Class {
    match row.outcome {
        Outcome::Manual => Class::Confirmed,
        Outcome::Approved if row.edited => Class::Edited,
        Outcome::Approved => Class::Confirmed,
        Outcome::Undone => Class::Edited,
        Outcome::Removed | Outcome::Rejected => Class::Rejected,
        Outcome::Expired => Class::Neutral,
    }
}

fn decay(now: i64, ts: i64) -> f64 {
    let age_days = ((now - ts).max(0) as f64) / DAY as f64;
    0.5_f64.powf(age_days / HALF_LIFE_DAYS)
}

/// The shape and values of one step template, as the last row of it recorded them.
type Form<'a> = (&'a Vec<String>, &'a Map<String, Value>);

/// One thing a person tends to do in one kind of service.
#[derive(Clone, Debug)]
pub struct Habit {
    pub id: String,
    pub context: CtxKey,
    pub tool: String,
    pub tpl: String,
    pub shape: Vec<String>,
    pub values: Map<String, Value>,
    pub confirmed: u32,
    pub edited: u32,
    pub rejected: u32,
    pub opportunities: u32,
    pub decayed_confirmed: f64,
    pub decayed_opportunities: f64,
    pub confidence: f64,
    /// Day (since 1970-01-01) of the last service it was done as shown.
    pub last_done: Option<i64>,
    pub last_ts: i64,
    pub changed_last_time: bool,
    /// What the person changed it to last time (shape and values), when that is known.
    pub edited_form: Option<(Vec<String>, Map<String, Value>)>,
    pub recent_rejections: u32,
    pub suppressed: bool,
    pub qualifies: bool,
    /// The journal rows behind it, for "forget this".
    pub rows: Vec<i64>,
}

pub struct Analysis {
    pub habits: Vec<Habit>,
    /// Distinct (context, day) pairs in the window: how many past setups there are.
    pub setups: usize,
}

pub fn qualifies(decayed_confirmed: f64, decayed_opportunities: f64) -> bool {
    decayed_opportunities > 0.0
        && decayed_confirmed + EPS >= MIN_CONFIRMED
        && decayed_confirmed / decayed_opportunities + EPS >= MIN_CONFIDENCE
}

fn habit_id(context: &CtxKey, tpl: &str) -> String {
    sha(&format!(
        "{}|{}|{}|{}",
        context.service_type,
        context.weekday,
        context.bucket.as_str(),
        tpl
    ))[..24]
        .to_string()
}

/// Read the journal. `blocks` are habits a person forgot: rows from before that moment are ignored.
pub fn analyze(rows: &[Row], blocks: &[(String, i64)], now: i64) -> Analysis {
    let floor = now - WINDOW_DAYS * DAY;
    let rows: Vec<&Row> = rows.iter().filter(|r| r.ts > floor).collect();

    // A row with no known time of day joins the one time of day this (type, weekday) has, if there
    // is exactly one.
    let mut known: BTreeMap<(&str, u8), BTreeSet<Bucket>> = BTreeMap::new();
    for row in &rows {
        if row.bucket != Bucket::Unknown {
            known
                .entry((&row.service_type, row.weekday))
                .or_default()
                .insert(row.bucket);
        }
    }
    let keyed: Vec<(CtxKey, &Row)> = rows
        .iter()
        .map(|row| {
            let bucket = match (
                row.bucket,
                known.get(&(row.service_type.as_str(), row.weekday)),
            ) {
                (Bucket::Unknown, Some(set)) if set.len() == 1 => {
                    *set.iter().next().expect("one bucket")
                }
                (bucket, _) => bucket,
            };
            (
                CtxKey {
                    service_type: row.service_type.clone(),
                    weekday: row.weekday,
                    bucket,
                },
                *row,
            )
        })
        .collect();
    let blocked: BTreeMap<&str, i64> = blocks.iter().map(|(id, ts)| (id.as_str(), *ts)).collect();
    let keyed: Vec<(CtxKey, &Row)> = keyed
        .into_iter()
        .filter(|(ctx, row)| {
            blocked
                .get(habit_id(ctx, &row.tpl).as_str())
                .is_none_or(|at| row.ts > *at)
        })
        .collect();

    // The services (a context on a day) there is any evidence about.
    let mut days: BTreeMap<(&CtxKey, i64), i64> = BTreeMap::new();
    for (ctx, row) in &keyed {
        let latest = days.entry((ctx, row.day)).or_insert(row.ts);
        *latest = (*latest).max(row.ts);
    }
    let mut opportunities: BTreeMap<&CtxKey, (u32, f64)> = BTreeMap::new();
    for ((ctx, _), ts) in &days {
        let entry = opportunities.entry(ctx).or_insert((0, 0.0));
        entry.0 += 1;
        entry.1 += decay(now, *ts);
    }

    // The last confirmed row per (context, day, tool): anything confirmed before it, in another
    // form, was changed afterwards.
    let mut last_confirmed: BTreeMap<(&CtxKey, i64, &str), (i64, i64, &str)> = BTreeMap::new();
    for (ctx, row) in &keyed {
        if class_of(row) == Class::Confirmed {
            let entry = last_confirmed
                .entry((ctx, row.day, row.tool.as_str()))
                .or_insert((row.ts, row.id, row.tpl.as_str()));
            if (row.ts, row.id) > (entry.0, entry.1) {
                *entry = (row.ts, row.id, row.tpl.as_str());
            }
        }
    }

    let mut groups: BTreeMap<(&CtxKey, &str, &str), Vec<&Row>> = BTreeMap::new();
    for (ctx, row) in &keyed {
        groups
            .entry((ctx, row.tool.as_str(), row.tpl.as_str()))
            .or_default()
            .push(row);
    }
    let forms: BTreeMap<(&CtxKey, &str, &str), Form<'_>> = groups
        .iter()
        .map(|(key, rows)| {
            let last = rows.iter().max_by_key(|r| (r.ts, r.id)).expect("non-empty");
            (*key, (&last.shape, &last.values))
        })
        .collect();

    let mut habits = Vec::new();
    for ((ctx, tool, tpl), group) in &groups {
        let mut by_day: BTreeMap<i64, Vec<&Row>> = BTreeMap::new();
        for row in group {
            by_day.entry(row.day).or_default().push(row);
        }
        let (mut confirmed, mut edited, mut rejected) = (0u32, 0u32, 0u32);
        let (mut d_confirmed, mut recent_rejections) = (0.0, 0u32);
        let mut last_done: Option<i64> = None;
        let mut latest_day: Option<(i64, i64, Class, Option<&str>)> = None;
        for (day, day_rows) in &by_day {
            let last = day_rows
                .iter()
                .max_by_key(|r| (r.ts, r.id))
                .expect("non-empty");
            let mut class = class_of(last);
            let mut superseder = None;
            if class == Class::Confirmed {
                if let Some((ts, id, other)) = last_confirmed.get(&(*ctx, *day, *tool)) {
                    if *other != *tpl && (*ts, *id) > (last.ts, last.id) {
                        class = Class::Edited;
                        superseder = Some(*other);
                    }
                }
            }
            match class {
                Class::Confirmed => {
                    confirmed += 1;
                    d_confirmed += decay(now, last.ts);
                    last_done = Some(last_done.map_or(*day, |d| d.max(*day)));
                }
                Class::Edited => edited += 1,
                Class::Rejected => {
                    rejected += 1;
                    if last.ts >= now - SUPPRESS_DAYS * DAY {
                        recent_rejections += 1;
                    }
                }
                Class::Neutral => {}
            }
            if latest_day.is_none_or(|(d, ts, ..)| (*day, last.ts) > (d, ts)) {
                latest_day = Some((*day, last.ts, class, superseder));
            }
        }
        let (opps, d_opps) = opportunities.get(ctx).copied().unwrap_or((0, 0.0));
        let confidence = if d_opps > 0.0 {
            d_confirmed / d_opps
        } else {
            0.0
        };
        let suppressed = recent_rejections >= SUPPRESS_AFTER;
        let (changed_last_time, edited_form) = match latest_day {
            Some((_, _, Class::Edited, other)) => (
                true,
                other
                    .and_then(|o| forms.get(&(*ctx, *tool, o)))
                    .map(|(shape, values)| ((*shape).clone(), (*values).clone())),
            ),
            _ => (false, None),
        };
        let first = group[0];
        habits.push(Habit {
            id: habit_id(ctx, tpl),
            context: (*ctx).clone(),
            tool: (*tool).to_string(),
            tpl: (*tpl).to_string(),
            shape: first.shape.clone(),
            values: first.values.clone(),
            confirmed,
            edited,
            rejected,
            opportunities: opps,
            decayed_confirmed: d_confirmed,
            decayed_opportunities: d_opps,
            confidence,
            last_done,
            last_ts: group.iter().map(|r| r.ts).max().unwrap_or(0),
            changed_last_time,
            edited_form,
            recent_rejections,
            suppressed,
            qualifies: !suppressed && qualifies(d_confirmed, d_opps),
            rows: group.iter().map(|r| r.id).collect(),
        });
        // The shape and values of the most recent row describe the habit.
        if let Some((shape, values)) = forms.get(&(*ctx, *tool, *tpl)) {
            let last = habits.last_mut().expect("just pushed");
            last.shape = (*shape).clone();
            last.values = (*values).clone();
        }
    }
    habits.sort_by(|a, b| {
        (&a.context, order(&a.tool), &a.tpl).cmp(&(&b.context, order(&b.tool), &b.tpl))
    });
    Analysis {
        habits,
        setups: days.len(),
    }
}

fn order(tool: &str) -> usize {
    STEP_ORDER
        .iter()
        .position(|t| *t == tool)
        .unwrap_or(STEP_ORDER.len())
}

// ---- words ---------------------------------------------------------------------------------------------

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

pub fn weekday_name(weekday: u8) -> &'static str {
    WEEKDAYS[usize::from(weekday.min(6))]
}

pub fn context_words(ctx: &CtxKey) -> String {
    match ctx.bucket {
        Bucket::Unknown => format!("{}s", weekday_name(ctx.weekday)),
        bucket => format!("{}s, {}", weekday_name(ctx.weekday), bucket.as_str()),
    }
}

pub fn step_words(tool: &str, shape: &[String], values: &Map<String, Value>) -> String {
    let text = |k: &str| values.get(k).and_then(Value::as_str);
    match tool {
        SELECT_PLAN => "choose the service plan".into(),
        RELOAD_PLAN => "reload the service plan".into(),
        AUTO_PRESENTER => match values.get("enabled").and_then(Value::as_bool) {
            Some(true) => "turn Auto-Presenter on".into(),
            Some(false) => "turn Auto-Presenter off".into(),
            None => "change Auto-Presenter".into(),
        },
        CHOOSE_SETLIST => match values.get("setlist_id") {
            Some(Value::Number(n)) => format!("use Playback setlist number {n}"),
            Some(Value::Null) => "go back to the Playback setlist on the plan's date".into(),
            _ => "choose a Playback setlist".into(),
        },
        ADD_SONGS => match (text("after_header"), values.get("place")) {
            (Some(header), _) => format!("add the songs after {header}"),
            (None, Some(_)) => "add the songs at the end of the playlist".into(),
            _ if shape.iter().any(|s| s == "after_header") => "add the songs under a header".into(),
            _ => "add the songs to the playlist".into(),
        },
        UPDATE_LENGTHS => "update the song lengths in Planning Center".into(),
        _ => "set something up".into(),
    }
}

fn plural(weekday: u8) -> String {
    format!("{}s", weekday_name(weekday))
}

fn evidence_text(h: &Habit) -> String {
    let what = if h.opportunities == 1 {
        plural(h.context.weekday).trim_end_matches('s').to_string()
    } else {
        plural(h.context.weekday)
    };
    let last = if h.opportunities == 1 {
        format!("the last {what}")
    } else {
        format!("the last {} {what}", h.opportunities)
    };
    let mut text = format!("done as shown on {} of {last}", h.confirmed);
    if h.edited > 0 {
        text.push_str(&format!(", changed afterwards {} time(s)", h.edited));
    }
    text
}

/// Days since 1970-01-01 to `YYYY-MM-DD`.
pub fn iso_date(day: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", y + i64::from(m <= 2), m, d)
}

// ---- what the person sees ------------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct HabitView {
    pub id: String,
    pub step: String,
    pub context: String,
    pub service_type_id: String,
    pub evidence: String,
    pub confirmed: u32,
    pub opportunities: u32,
    pub edited: u32,
    pub rejected: u32,
    pub last_done: Option<String>,
    /// `suggested`, `learning` or `stopped`.
    pub status: &'static str,
}

/// Habits as plain rows. Only things done as shown at least once, and anything a person turned down
/// often enough that it stopped being suggested.
pub fn habit_views(analysis: &Analysis) -> Vec<HabitView> {
    let mut shown: Vec<&Habit> = analysis
        .habits
        .iter()
        .filter(|h| h.confirmed > 0 || h.suppressed)
        .collect();
    shown.sort_by(|a, b| {
        b.qualifies
            .cmp(&a.qualifies)
            .then(b.confidence.total_cmp(&a.confidence))
            .then_with(|| {
                (&a.context, order(&a.tool), &a.tpl).cmp(&(&b.context, order(&b.tool), &b.tpl))
            })
    });
    shown
        .into_iter()
        .take(MAX_HABIT_ROWS)
        .map(|h| HabitView {
            id: h.id.clone(),
            step: step_words(&h.tool, &h.shape, &h.values),
            context: context_words(&h.context),
            service_type_id: h.context.service_type.clone(),
            evidence: evidence_text(h),
            confirmed: h.confirmed,
            opportunities: h.opportunities,
            edited: h.edited,
            rejected: h.rejected,
            last_done: h.last_done.map(iso_date),
            status: if h.suppressed {
                "stopped"
            } else if h.qualifies {
                "suggested"
            } else {
                "learning"
            },
        })
        .collect()
}

// ---- suggestions ---------------------------------------------------------------------------------------

/// What `suggest_setup` was asked about. `None` fields match anything.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub service_type: Option<String>,
    pub weekday: Option<u8>,
    pub plan_id: Option<String>,
    pub date: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Evidence {
    pub confirmed: u32,
    pub opportunities: u32,
    pub edited: u32,
    pub last_done: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct StepSuggestion {
    pub tool: String,
    pub args: Map<String, Value>,
    pub why: String,
    pub evidence: Evidence,
    pub confidence: f64,
    pub changed_last_time: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CandidateContext {
    pub service_type_id: String,
    pub weekday: &'static str,
    pub time_of_day: &'static str,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Candidate {
    pub summary: String,
    pub context: CandidateContext,
    pub confidence: f64,
    pub steps: Vec<StepSuggestion>,
}

fn human<'a>(prefs: &'a [Preference], key: &str) -> Option<&'a Value> {
    prefs
        .iter()
        .find(|p| p.key == key && p.source == HUMAN)
        .map(|p| &p.value)
}

fn fill(name: &str) -> Value {
    json!({ "fill": name })
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn step_args(
    tool: &str,
    shape: &[String],
    values: &Map<String, Value>,
    target: &Target,
    prefs: &[Preference],
) -> Map<String, Value> {
    let mut args = Map::new();
    let has = |k: &str| shape.iter().any(|s| s == k);
    match tool {
        SELECT_PLAN => {
            if let Some(id) = &target.plan_id {
                args.insert("plan_id".into(), json!(id));
            } else if let Some(date) = &target.date {
                args.insert("date".into(), json!(date));
            } else {
                args.insert("plan_id".into(), fill("plan_id"));
            }
            if let Some(t) = values.get("service_type_id") {
                args.insert("service_type_id".into(), t.clone());
            }
        }
        AUTO_PRESENTER => {
            args.insert(
                "enabled".into(),
                values
                    .get("enabled")
                    .cloned()
                    .or_else(|| human(prefs, "auto_presenter.default").cloned())
                    .unwrap_or_else(|| fill("enabled")),
            );
        }
        CHOOSE_SETLIST => {
            args.insert(
                "setlist_id".into(),
                values
                    .get("setlist_id")
                    .cloned()
                    .unwrap_or_else(|| fill("setlist_id")),
            );
        }
        ADD_SONGS => {
            if has("playlist_id") || values.contains_key("playlist_id") {
                args.insert(
                    "playlist_id".into(),
                    values
                        .get("playlist_id")
                        .cloned()
                        .or_else(|| human(prefs, "songs.playlist").cloned())
                        .unwrap_or_else(|| fill("playlist_id")),
                );
            }
            if has("after_header") {
                args.insert(
                    "after_header".into(),
                    values
                        .get("after_header")
                        .cloned()
                        .or_else(|| human(prefs, "songs.after_header").cloned())
                        .unwrap_or_else(|| fill("after_header")),
                );
            } else if values.contains_key("place") {
                args.insert("place".into(), json!("end"));
            }
            args.insert("titles".into(), fill("titles_from_plan"));
        }
        UPDATE_LENGTHS if has("category_id") => {
            args.insert(
                "category_id".into(),
                values
                    .get("category_id")
                    .cloned()
                    .unwrap_or_else(|| fill("category_id")),
            );
        }
        _ => {}
    }
    args
}

fn better(a: &Habit, b: &Habit) -> std::cmp::Ordering {
    ((b.confidence * 1e6).round() as i64)
        .cmp(&((a.confidence * 1e6).round() as i64))
        .then(b.last_ts.cmp(&a.last_ts))
        .then(a.tpl.cmp(&b.tpl))
}

/// Whole-setup candidates, best first. A preference may fill a value or break a tie, never create a
/// candidate, raise a confidence or skip a step.
pub fn suggest(analysis: &Analysis, target: &Target, prefs: &[Preference]) -> Vec<Candidate> {
    let mut by_context: BTreeMap<&CtxKey, Vec<&Habit>> = BTreeMap::new();
    for habit in analysis.habits.iter().filter(|h| h.qualifies) {
        // A habit filed under no known service type (the plan had none) fits any service.
        if target.service_type.as_ref().is_some_and(|t| {
            *t != habit.context.service_type && habit.context.service_type != UNKNOWN_TYPE
        }) || target.weekday.is_some_and(|w| w != habit.context.weekday)
        {
            continue;
        }
        by_context.entry(&habit.context).or_default().push(habit);
    }
    let default_type = human(prefs, "service.default_type").and_then(Value::as_str);
    let mut out: Vec<(i64, bool, usize, &CtxKey, Candidate)> = Vec::new();
    for (ctx, habits) in by_context {
        let mut chosen: BTreeMap<&str, &Habit> = BTreeMap::new();
        for tool in STEP_ORDER {
            if let Some(best) = habits
                .iter()
                .filter(|h| h.tool == tool)
                .min_by(|a, b| better(a, b))
            {
                chosen.insert(tool, best);
            }
        }
        // The songs come from the plan: adding them is only suggested together with choosing it.
        if !chosen.contains_key(SELECT_PLAN) {
            chosen.remove(ADD_SONGS);
        }
        let steps: Vec<StepSuggestion> = STEP_ORDER
            .iter()
            .filter_map(|tool| chosen.get(tool).map(|h| (tool, *h)))
            .map(|(tool, h)| {
                let (shape, values) = match (&h.changed_last_time, &h.edited_form) {
                    (true, Some((shape, values))) => (shape, values),
                    _ => (&h.shape, &h.values),
                };
                let words = step_words(tool, shape, values);
                let mut why = format!("Usually: {words}; {}.", evidence_text(h));
                if h.changed_last_time {
                    why.push_str(" You changed this last time.");
                }
                StepSuggestion {
                    tool: (*tool).to_string(),
                    args: step_args(tool, shape, values, target, prefs),
                    why,
                    evidence: Evidence {
                        confirmed: h.confirmed,
                        opportunities: h.opportunities,
                        edited: h.edited,
                        last_done: h.last_done.map(iso_date),
                    },
                    confidence: round2(h.confidence.min(1.0)),
                    changed_last_time: h.changed_last_time,
                }
            })
            .collect();
        if steps.is_empty() {
            continue;
        }
        let weakest = chosen
            .values()
            .map(|h| h.confidence)
            .fold(f64::INFINITY, f64::min);
        let summary = format!(
            "{}: {}.",
            context_words(ctx),
            steps
                .iter()
                .map(|s| {
                    let h = chosen[s.tool.as_str()];
                    step_words(&s.tool, &h.shape, &h.values)
                })
                .collect::<Vec<_>>()
                .join(", ")
        );
        out.push((
            (weakest * 1e6).round() as i64,
            default_type == Some(ctx.service_type.as_str()),
            steps.len(),
            ctx,
            Candidate {
                summary,
                context: CandidateContext {
                    service_type_id: ctx.service_type.clone(),
                    weekday: weekday_name(ctx.weekday),
                    time_of_day: ctx.bucket.as_str(),
                },
                confidence: round2(weakest.min(1.0)),
                steps,
            },
        ));
    }
    out.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then(b.2.cmp(&a.2))
            .then(a.3.cmp(b.3))
    });
    out.into_iter()
        .take(MAX_CANDIDATES)
        .map(|(.., c)| c)
        .collect()
}

/// A normal answer when there is nothing to suggest (never an error).
pub fn not_enough_history(analysis: &Analysis, candidates: &[Candidate]) -> Option<&'static str> {
    if !candidates.is_empty() {
        None
    } else if analysis.setups < 3 {
        Some(THIN_HISTORY)
    } else {
        Some(NOTHING_CLEAR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 20_800 * DAY + 20 * 3600;

    struct Rows(Vec<Row>);

    fn pref(key: &str, value: Value, source: &str) -> Preference {
        Preference {
            key: key.into(),
            value,
            source: source.into(),
            updated_at: 1,
        }
    }

    impl Rows {
        fn new() -> Self {
            Rows(Vec::new())
        }

        /// One row for service number `week` (0 = this Sunday, 1 = last Sunday ...), recorded `age_weeks` ago.
        fn add(
            &mut self,
            week: i64,
            age_weeks: f64,
            tool: &str,
            outcome: Outcome,
            edited: bool,
            values: Value,
        ) -> &mut Self {
            let values = values.as_object().cloned().unwrap();
            let shape: Vec<String> = values.keys().cloned().collect();
            let tpl = format!("{tool}:{}", Value::Object(values.clone()));
            let id = self.0.len() as i64 + 1;
            self.0.push(Row {
                id,
                ts: NOW - (age_weeks * 7.0 * DAY as f64) as i64 + id,
                day: 20_800 - 7 * week,
                source: "dashboard".into(),
                tool: tool.into(),
                shape,
                values,
                tpl,
                outcome,
                edited,
                service_type: "T1".into(),
                weekday: 6,
                bucket: Bucket::Evening,
            });
            self
        }

        fn manual(&mut self, week: i64, tool: &str, values: Value) -> &mut Self {
            self.add(week, 0.0, tool, Outcome::Manual, false, values)
        }

        fn habits(&self) -> Analysis {
            analyze(&self.0, &[], NOW)
        }
    }

    fn songs() -> Value {
        json!({"playlist_id":"pl","after_header":"Worship"})
    }

    /// `n` of `of` services have the add-songs step; every service also did something else, so it
    /// counts as an opportunity.
    fn history(confirmed: i64, of: i64) -> Rows {
        let mut rows = Rows::new();
        for week in 0..of {
            rows.manual(week, SELECT_PLAN, json!({"service_type_id":"T1"}));
            if week < confirmed {
                rows.manual(week, ADD_SONGS, songs());
            }
        }
        rows
    }

    fn songs_habit(analysis: &Analysis) -> &Habit {
        analysis
            .habits
            .iter()
            .find(|h| h.tool == ADD_SONGS)
            .unwrap()
    }

    #[test]
    fn three_confirmations_is_the_least_and_two_is_not_enough() {
        assert!(songs_habit(&history(3, 3).habits()).qualifies);
        assert!(!songs_habit(&history(2, 2).habits()).qualifies);
        assert!(qualifies(3.0, 3.0));
        assert!(!qualifies(2.999, 2.999));
    }

    #[test]
    fn confidence_is_a_candidate_from_exactly_point_six() {
        // 3 of 5 services is exactly 0.6; 3 of 6 is 0.5.
        let at = history(3, 5).habits();
        assert!((songs_habit(&at).confidence - 0.6).abs() < 1e-12);
        assert!(songs_habit(&at).qualifies);
        assert!(!songs_habit(&history(3, 6).habits()).qualifies);
        assert!(qualifies(3.0, 5.0));
        assert!(!qualifies(3.0, 5.08), "0.59 is below the line");
        assert!(qualifies(3.0, 5.0 - 1e-12));
    }

    #[test]
    fn counts_lose_half_their_weight_every_eight_weeks_on_a_fake_clock() {
        assert!((decay(NOW, NOW) - 1.0).abs() < 1e-12);
        assert!((decay(NOW, NOW - 56 * DAY) - 0.5).abs() < 1e-12);
        assert!((decay(NOW, NOW - 112 * DAY) - 0.25).abs() < 1e-12);
        // Four confirmations a half-life ago weigh 2.0: not enough. Six weigh 3.0: enough.
        let mut old = Rows::new();
        for week in 0..4 {
            old.add(week, 8.0, SELECT_PLAN, Outcome::Manual, false, json!({}));
        }
        let h = old.habits();
        assert!((h.habits[0].decayed_confirmed - 2.0).abs() < 0.01);
        assert!(!h.habits[0].qualifies);
        let mut more = Rows::new();
        for week in 0..6 {
            more.add(week, 8.0, SELECT_PLAN, Outcome::Manual, false, json!({}));
        }
        assert!(more.habits().habits[0].qualifies);
        // Rows older than 26 weeks do not count at all.
        let mut ancient = Rows::new();
        for week in 0..6 {
            ancient.add(week, 27.0, SELECT_PLAN, Outcome::Manual, false, json!({}));
        }
        assert!(ancient.habits().habits.is_empty());
    }

    #[test]
    fn weekly_use_needs_four_sundays_before_anything_is_suggested() {
        // The numbers behind the PR text: services 1..8 weeks in, evaluated each Sunday.
        let mut shown = Vec::new();
        for weeks in 1..=8i64 {
            let mut rows = Rows::new();
            for week in 0..weeks {
                // service `week` weeks ago was recorded `week` weeks ago
                rows.add(
                    week,
                    week as f64,
                    SELECT_PLAN,
                    Outcome::Manual,
                    false,
                    json!({"service_type_id":"T1"}),
                );
                rows.add(
                    week,
                    week as f64,
                    ADD_SONGS,
                    Outcome::Manual,
                    false,
                    songs(),
                );
            }
            let a = rows.habits();
            let h = songs_habit(&a);
            shown.push((
                weeks,
                h.confirmed,
                round2(h.decayed_confirmed),
                round2(h.confidence),
                h.qualifies,
            ));
        }
        assert_eq!(shown[0], (1, 1, 1.0, 1.0, false));
        assert!(!shown[2].4, "three Sundays: {:?}", shown[2]);
        assert!(shown[3].4, "four Sundays: {:?}", shown[3]);
        assert!(shown[7].4);
        eprintln!("weekly: {shown:?}");
    }

    #[test]
    fn a_step_turned_down_twice_in_eight_weeks_is_never_suggested_until_it_ages_out() {
        let mut rows = history(6, 6);
        assert!(songs_habit(&rows.habits()).qualifies);
        // Rejected on two services, recently.
        rows.add(0, 0.0, ADD_SONGS, Outcome::Removed, true, songs());
        rows.add(1, 0.0, ADD_SONGS, Outcome::Rejected, false, songs());
        let a = rows.habits();
        assert!(songs_habit(&a).suppressed);
        assert!(!songs_habit(&a).qualifies);
        assert!(suggest(&a, &Target::default(), &[])
            .iter()
            .all(|c| c.steps.iter().all(|s| s.tool != ADD_SONGS)));
        // One rejection only: still suggested.
        let mut once = history(6, 6);
        once.add(0, 0.0, ADD_SONGS, Outcome::Rejected, false, songs());
        assert!(songs_habit(&once.habits()).qualifies);
        // Two rejections that are more than eight weeks old no longer suppress.
        let mut old = history(6, 6);
        old.add(9, 9.0, ADD_SONGS, Outcome::Rejected, false, songs());
        old.add(10, 10.0, ADD_SONGS, Outcome::Rejected, false, songs());
        assert!(!songs_habit(&old.habits()).suppressed);
    }

    #[test]
    fn a_step_changed_last_time_is_suggested_in_its_edited_form_and_says_so() {
        let usual = json!({"playlist_id":"pl","after_header":"Worship"});
        let changed = json!({"playlist_id":"pl","after_header":"Praise"});
        let mut rows = Rows::new();
        for week in 1..6 {
            rows.manual(week, SELECT_PLAN, json!({"service_type_id":"T1"}));
            rows.manual(week, ADD_SONGS, usual.clone());
        }
        // Last service: the AI's usual form was approved, then the person redid it differently.
        rows.manual(0, SELECT_PLAN, json!({"service_type_id":"T1"}));
        rows.add(0, 0.0, ADD_SONGS, Outcome::Approved, false, usual.clone());
        rows.manual(0, ADD_SONGS, changed.clone());
        let a = rows.habits();
        let usual_habit = a
            .habits
            .iter()
            .find(|h| h.tool == ADD_SONGS && h.values["after_header"] == "Worship")
            .unwrap();
        assert!(usual_habit.changed_last_time);
        assert_eq!(usual_habit.edited, 1);
        assert_eq!(usual_habit.confirmed, 5);
        let candidates = suggest(&a, &Target::default(), &[]);
        let step = candidates[0]
            .steps
            .iter()
            .find(|s| s.tool == ADD_SONGS)
            .unwrap();
        assert_eq!(step.args["after_header"], "Praise");
        assert!(step.changed_last_time);
        assert!(
            step.why.contains("You changed this last time."),
            "{}",
            step.why
        );
    }

    #[test]
    fn adding_songs_is_only_suggested_with_choosing_the_plan_and_order_is_fixed() {
        let mut rows = Rows::new();
        for week in 0..4 {
            rows.manual(week, UPDATE_LENGTHS, json!({}));
            rows.manual(week, ADD_SONGS, songs());
            rows.manual(week, AUTO_PRESENTER, json!({"enabled":true}));
            rows.manual(week, RELOAD_PLAN, json!({}));
        }
        let none = suggest(&rows.habits(), &Target::default(), &[]);
        let tools: Vec<_> = none[0].steps.iter().map(|s| s.tool.as_str()).collect();
        assert_eq!(
            tools,
            [RELOAD_PLAN, AUTO_PRESENTER, UPDATE_LENGTHS],
            "no plan choice, no songs"
        );
        for week in 0..4 {
            rows.manual(week, SELECT_PLAN, json!({"service_type_id":"T1"}));
            rows.manual(week, CHOOSE_SETLIST, json!({"setlist_id":7}));
        }
        let all = suggest(&rows.habits(), &Target::default(), &[]);
        let tools: Vec<_> = all[0].steps.iter().map(|s| s.tool.as_str()).collect();
        assert_eq!(
            tools,
            [
                SELECT_PLAN,
                RELOAD_PLAN,
                CHOOSE_SETLIST,
                AUTO_PRESENTER,
                ADD_SONGS,
                UPDATE_LENGTHS
            ]
        );
        assert_eq!(all[0].steps[0].args["plan_id"], json!({"fill":"plan_id"}));
        assert_eq!(
            all[0].steps[4].args["titles"],
            json!({"fill":"titles_from_plan"})
        );
        // A plan the AI already knows fills the marker; a date does too.
        let known = suggest(
            &rows.habits(),
            &Target {
                plan_id: Some("123".into()),
                ..Default::default()
            },
            &[],
        );
        assert_eq!(known[0].steps[0].args["plan_id"], "123");
        let dated = suggest(
            &rows.habits(),
            &Target {
                date: Some("2026-12-20".into()),
                ..Default::default()
            },
            &[],
        );
        assert_eq!(dated[0].steps[0].args["date"], "2026-12-20");
    }

    #[test]
    fn empty_and_thin_history_are_normal_answers_with_a_plain_reason() {
        let none = Rows::new().habits();
        assert!(suggest(&none, &Target::default(), &[]).is_empty());
        assert_eq!(not_enough_history(&none, &[]), Some(THIN_HISTORY));
        let two = history(2, 2).habits();
        assert_eq!(
            not_enough_history(&two, &suggest(&two, &Target::default(), &[])),
            Some(THIN_HISTORY)
        );
        // Plenty of services, but nothing repeated often enough.
        let mut scattered = Rows::new();
        for week in 0..6 {
            scattered.manual(week, ADD_SONGS, json!({"playlist_id": format!("p{week}")}));
        }
        let a = scattered.habits();
        assert_eq!(
            not_enough_history(&a, &suggest(&a, &Target::default(), &[])),
            Some(NOTHING_CLEAR)
        );
    }

    #[test]
    fn output_is_deterministic_bounded_and_ordered_by_confidence() {
        let mut rows = Rows::new();
        // Five contexts (service types), all clear habits, in a scrambled insertion order.
        for (n, ty) in ["T5", "T2", "T4", "T1", "T3"].iter().enumerate() {
            for week in 0..(4 + n as i64) {
                let mut r = Rows::new();
                r.manual(week, RELOAD_PLAN, json!({}));
                let mut row = r.0.remove(0);
                row.service_type = (*ty).into();
                row.id = rows.0.len() as i64 + 1;
                row.tpl = "reload".into();
                rows.0.push(row);
            }
        }
        let a = suggest(&rows.habits(), &Target::default(), &[]);
        assert_eq!(a.len(), MAX_CANDIDATES);
        let again = suggest(&rows.habits(), &Target::default(), &[]);
        assert_eq!(a, again);
        // Equal confidence everywhere: the order is the context order, not insertion order.
        let types: Vec<_> = a
            .iter()
            .map(|c| c.context.service_type_id.as_str())
            .collect();
        assert_eq!(types, ["T1", "T2", "T3"]);
        let only = suggest(
            &rows.habits(),
            &Target {
                service_type: Some("T4".into()),
                ..Default::default()
            },
            &[],
        );
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].context.service_type_id, "T4");
        // Habits filed under no known service type fit a service of any type.
        let mut unknown = Rows::new();
        for week in 0..4 {
            unknown.manual(week, RELOAD_PLAN, json!({}));
            unknown.0.last_mut().unwrap().service_type = UNKNOWN_TYPE.into();
        }
        let any = suggest(
            &unknown.habits(),
            &Target {
                service_type: Some("T9".into()),
                ..Default::default()
            },
            &[],
        );
        assert_eq!(any.len(), 1);
    }

    #[test]
    fn a_person_s_preference_fills_a_value_or_breaks_a_tie_and_nothing_else() {
        let mut rows = Rows::new();
        for week in 0..4 {
            rows.manual(week, SELECT_PLAN, json!({"service_type_id":"T1"}));
            // Songs were added with the header but the playlist id was not kept as an id.
            rows.manual(week, ADD_SONGS, json!({"after_header":"Worship"}));
        }
        let mut shape_only = rows.habits();
        for h in &mut shape_only.habits {
            if h.tool == ADD_SONGS {
                h.shape = vec!["playlist_id".into(), "after_header".into(), "songs".into()];
            }
        }
        let bare = suggest(&shape_only, &Target::default(), &[]);
        assert_eq!(
            bare[0].steps[1].args["playlist_id"],
            json!({"fill":"playlist_id"})
        );
        let filled = suggest(
            &shape_only,
            &Target::default(),
            &[pref("songs.playlist", json!("main"), HUMAN)],
        );
        assert_eq!(filled[0].steps[1].args["playlist_id"], "main");
        // A value from an AI is never used.
        let ai = suggest(
            &shape_only,
            &Target::default(),
            &[pref("songs.playlist", json!("main"), "ai:Claude")],
        );
        assert_eq!(
            ai[0].steps[1].args["playlist_id"],
            json!({"fill":"playlist_id"})
        );
        // A preference never creates a candidate or raises a confidence.
        let nothing = Rows::new().habits();
        assert!(suggest(
            &nothing,
            &Target::default(),
            &[
                pref("songs.playlist", json!("main"), HUMAN),
                pref("auto_presenter.default", json!(true), HUMAN)
            ]
        )
        .is_empty());
        assert_eq!(filled[0].confidence, bare[0].confidence);
        // Tie: two services that are equally clear; the person's usual service type goes first.
        let mut tie = Rows::new();
        for (n, ty) in ["T1", "T2"].iter().enumerate() {
            for week in 0..4 {
                tie.manual(week, RELOAD_PLAN, json!({}));
                let last = tie.0.last_mut().unwrap();
                last.service_type = (*ty).into();
                last.id = (n as i64) * 10 + week + 1;
            }
        }
        let a = tie.habits();
        let first = |prefs: &[Preference]| {
            suggest(&a, &Target::default(), prefs)[0]
                .context
                .service_type_id
                .clone()
        };
        assert_eq!(first(&[]), "T1");
        assert_eq!(
            first(&[pref("service.default_type", json!("T2"), HUMAN)]),
            "T2"
        );
        assert_eq!(
            first(&[pref("service.default_type", json!("T2"), "ai:Claude")]),
            "T1"
        );
        // A value the journal did not keep is filled from the preference.
        let mut bare_auto = Rows::new();
        for week in 0..4 {
            bare_auto.manual(week, AUTO_PRESENTER, json!({"enabled":true}));
        }
        let mut b = bare_auto.habits();
        b.habits[0].values.clear();
        let step = |prefs: &[Preference]| {
            suggest(&b, &Target::default(), prefs)[0].steps[0].args["enabled"].clone()
        };
        assert_eq!(step(&[]), json!({"fill":"enabled"}));
        assert_eq!(
            step(&[pref("auto_presenter.default", json!(false), HUMAN)]),
            json!(false)
        );
    }

    #[test]
    fn a_row_with_no_time_of_day_joins_the_only_time_of_day_that_weekday_has() {
        let mut rows = history(4, 4);
        for row in &mut rows.0 {
            if row.id % 2 == 0 {
                row.bucket = Bucket::Unknown;
            }
        }
        let a = rows.habits();
        assert!(songs_habit(&a).qualifies, "{:?}", songs_habit(&a));
        assert!(a.habits.iter().all(|h| h.context.bucket == Bucket::Evening));
    }

    #[test]
    fn a_forgotten_habit_ignores_rows_from_before_it_was_forgotten() {
        let rows = history(5, 5);
        let a = analyze(&rows.0, &[], NOW);
        let habit = songs_habit(&a).clone();
        let blocked = analyze(&rows.0, &[(habit.id.clone(), NOW + 1000)], NOW + 1000);
        assert!(blocked.habits.iter().all(|h| h.tool != ADD_SONGS));
        // New evidence after the block counts again, but must reach the thresholds on its own.
        let mut more = history(5, 5);
        for row in &mut more.0 {
            row.ts -= 100 * DAY;
        }
        more.manual(10, ADD_SONGS, songs());
        more.manual(11, ADD_SONGS, songs());
        let later = analyze(&more.0, &[(habit.id, NOW - 50 * DAY)], NOW);
        assert_eq!(songs_habit(&later).confirmed, 2);
        assert!(!songs_habit(&later).qualifies);
    }

    #[test]
    fn rows_are_plain_words_with_dates_and_status() {
        let a = history(6, 7).habits();
        let views = habit_views(&a);
        let songs = views
            .iter()
            .find(|v| v.step.starts_with("add the songs"))
            .unwrap();
        assert_eq!(songs.step, "add the songs after Worship");
        assert_eq!(songs.context, "Sundays, evening");
        assert_eq!(songs.evidence, "done as shown on 6 of the last 7 Sundays");
        assert_eq!(songs.status, "suggested");
        assert_eq!(songs.last_done.as_deref(), Some("2026-12-13"));
        assert_eq!(iso_date(0), "1970-01-01");
        assert_eq!(iso_date(20_800), "2026-12-13");
    }
}
