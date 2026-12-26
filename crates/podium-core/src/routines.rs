//! Routines: a prompt of the user's that becomes a job at set times or when
//! they press Run now, in a fixed place and with the tools they chose.
//!
//! Here are the types, the checks on every field, when the next run is due and
//! the file. The runs are in `orchestrator/routines.rs`. See
//! `docs/architecture/routines.md`.
//!
//! Only the user changes a routine: nothing over MCP or in a `podium.yml` does.
//! An agent on their own job can propose it ([`RoutineDraft`]), and then it is
//! their button that does.

use std::path::{Path, PathBuf};

use chrono::{
    DateTime, Datelike, Days, LocalResult, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc,
};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::ids::{JobId, ProjectId, RoutineId};
use crate::inventory::InventoryTool;
use crate::jobs::{clean, MAX_ENTRY_BYTES};
use crate::tool_grant::{FileAccess, ToolGrant};

pub const MAX_ROUTINES: usize = 50;
const MAX_NAME_CHARS: usize = 60;
const MAX_MINUTES: u32 = 24 * 60;
const MAX_TIMES: usize = 24;
/// Runs kept per routine, the newest first.
pub const MAX_RUNS: usize = 20;

/// A set time that is this little late is on time, also when midnight made
/// another day of it.
const ON_TIME: TimeDelta = TimeDelta::minutes(10);

/// Where a routine runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RoutinePlace {
    Project {
        /// Only while the project is open: ids are new each time it opens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<ProjectId>,
        /// Canonical root, by which it is found again.
        root: String,
        name: String,
    },
    /// No project: the Front office.
    Office,
}

impl RoutinePlace {
    pub(crate) fn root(&self) -> Option<&str> {
        match self {
            RoutinePlace::Project { root, .. } => Some(root),
            RoutinePlace::Office => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    fn of(date: NaiveDate) -> Self {
        match date.weekday() {
            chrono::Weekday::Mon => Weekday::Mon,
            chrono::Weekday::Tue => Weekday::Tue,
            chrono::Weekday::Wed => Weekday::Wed,
            chrono::Weekday::Thu => Weekday::Thu,
            chrono::Weekday::Fri => Weekday::Fri,
            chrono::Weekday::Sat => Weekday::Sat,
            chrono::Weekday::Sun => Weekday::Sun,
        }
    }
}

/// When a routine runs by itself, in local wall time (`HH:MM`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RoutineSchedule {
    /// Only with Run now.
    Hand,
    Every {
        minutes: u32,
        /// Empty is every day. With hours past midnight, the day they begin.
        days: Vec<Weekday>,
        /// The hours, both or neither: `from` counts, `to` does not. A `to`
        /// before `from` is on the next day.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    At {
        times: Vec<String>,
        days: Vec<Weekday>,
    },
}

/// The tools the user chose; [`ToolGrant`] is what a run makes of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineTools {
    /// Exact names: `mcp__selene__run_query`.
    pub mcp: Vec<String>,
    pub files: FileAccess,
    pub shell: bool,
    pub subagents: bool,
}

impl RoutineTools {
    pub(crate) fn grant(&self) -> ToolGrant {
        ToolGrant {
            mcp: self.mcp.clone(),
            files: self.files,
            shell: self.shell,
            subagents: self.subagents,
            ..ToolGrant::default()
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoutineModel {
    Haiku,
    #[default]
    Sonnet,
    Opus,
    Fable,
}

impl RoutineModel {
    /// As the CLI's `--model` takes it.
    pub(crate) fn arg(self) -> &'static str {
        match self {
            RoutineModel::Haiku => "haiku",
            RoutineModel::Sonnet => "sonnet",
            RoutineModel::Opus => "opus",
            RoutineModel::Fable => "fable",
        }
    }
}

/// What the user fills in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineFields {
    pub name: String,
    /// The first message of every run; may start with a skill.
    pub prompt: String,
    pub place: RoutinePlace,
    pub schedule: RoutineSchedule,
    pub tools: RoutineTools,
    #[serde(default)]
    pub model: RoutineModel,
}

/// What became of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoutineOutcome {
    /// It has a result.
    Done,
    /// It found nothing: its job is gone.
    Quiet,
    /// It waits for the user, and the next run for that.
    NeedsYou,
    Running,
    /// It ended without a result, or could not start.
    Failed,
    /// It was not started, and cost nothing.
    Skipped,
}

impl RoutineOutcome {
    /// Whether the next run waits for this one.
    pub(crate) fn goes_on(self) -> bool {
        matches!(self, RoutineOutcome::Running | RoutineOutcome::NeedsYou)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRun {
    /// When it started; of the same trouble in a row, the first time.
    pub at: DateTime<Utc>,
    pub outcome: RoutineOutcome,
    /// While that job is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    /// In Podium's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A routine as the UI has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: RoutineId,
    #[serde(flatten)]
    pub fields: RoutineFields,
    /// Whether the schedule runs. Never for one that only runs by hand.
    pub on: bool,
    /// It is on, but the assistant is off: only Run now starts it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Of one that is on and not `paused`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run: Option<DateTime<Utc>>,
    /// Newest first, at most [`MAX_RUNS`].
    pub runs: Vec<RoutineRun>,
}

/// The routine a job is a run of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRoutine {
    pub id: RoutineId,
    /// As it was called then.
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DraftAction {
    Create,
    Change,
    Remove,
    On,
    Off,
}

/// What an agent proposes to do with a routine: nothing until the user presses
/// the button under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineDraft {
    /// New for every draft. The routine that is made of it gets this id too, so
    /// it cannot be made twice.
    pub id: RoutineId,
    pub action: DraftAction,
    /// For all but `create`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<JobRoutine>,
    /// For `create` and `change`: all of them, word for word as they are stored
    /// when the user agrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<RoutineFields>,
    /// For all but `create`: as the routine was when this was drafted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<RoutineFields>,
    /// The chosen MCP tools with their marks at that moment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<InventoryTool>>,
    /// The agent's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// How the last run that finished ended, for the next one to know what is new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastRun {
    /// When it started: it cannot have seen what came after that.
    pub at: DateTime<Utc>,
    /// The start of its result, as its agent wrote it; `None` when it found
    /// nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
}

/// What a job has to know about the run that it is, on every start of its
/// agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Run {
    pub routine: JobRoutine,
    pub model: RoutineModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<LastRun>,
}

/// A routine as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Kept {
    pub id: RoutineId,
    #[serde(flatten)]
    pub fields: RoutineFields,
    pub on: bool,
    /// From when the next run counts: the last time the schedule had its turn,
    /// or when it was set or switched on. Stored before a run starts, so what
    /// was due once is never started twice.
    pub since: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<LastRun>,
    pub runs: Vec<RoutineRun>,
}

fn refused(why: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(why.into())
}

/// `HH:MM`, and nothing that only looks like it.
fn clock(text: &str) -> CoreResult<NaiveTime> {
    NaiveTime::parse_from_str(text, "%H:%M")
        .ok()
        .filter(|time| time.format("%H:%M").to_string() == text)
        .ok_or_else(|| refused(format!("{text:?} is not a time such as 08:30")))
}

impl RoutineFields {
    /// Whether these are the same, also when the project of their place was
    /// opened again or renamed meanwhile.
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.place.root() == other.place.root()
            && *self
                == Self {
                    place: self.place.clone(),
                    ..other.clone()
                }
    }

    /// The fields as they are stored, or why they cannot be. The place is the
    /// caller's to check.
    pub(crate) fn checked(mut self) -> CoreResult<Self> {
        self.name = self.name.trim().to_string();
        if self.name.is_empty() {
            return Err(refused("a routine needs a name"));
        }
        if self.name.chars().count() > MAX_NAME_CHARS {
            return Err(refused(format!(
                "a name is at most {MAX_NAME_CHARS} characters"
            )));
        }
        if self.name.contains(char::is_control) {
            return Err(refused("a name is one line"));
        }
        // Without space in front: a skill is only one at the very start.
        self.prompt = clean(&self.prompt).trim().to_string();
        if self.prompt.is_empty() {
            return Err(refused("a routine needs to know what it has to do"));
        }
        // Typed in Claude Code that is a command of the user's, which no lock
        // sees. As a launch argument 2.1.358 takes it for text; not to rely on.
        if self.prompt.starts_with('!') {
            return Err(refused(
                "a task cannot start with \"!\": that is a shell command in Claude Code",
            ));
        }
        // It would be cut off in the job's thread.
        if self.prompt.len() > MAX_ENTRY_BYTES {
            return Err(refused(format!(
                "the task is at most {} kB",
                MAX_ENTRY_BYTES / 1024
            )));
        }
        self.schedule.check()?;
        let mut seen = std::collections::HashSet::new();
        self.tools.mcp.retain(|tool| seen.insert(tool.clone()));
        self.tools.grant().check()?;
        Ok(self)
    }
}

impl RoutineSchedule {
    fn check(&mut self) -> CoreResult<()> {
        match self {
            RoutineSchedule::Hand => {}
            RoutineSchedule::Every {
                minutes, from, to, ..
            } => {
                if !(1..=MAX_MINUTES).contains(minutes) {
                    return Err(refused(format!("the minutes are 1 to {MAX_MINUTES}")));
                }
                match (from, to) {
                    (None, None) => {}
                    (Some(from), Some(to)) => {
                        if clock(from)? == clock(to)? {
                            return Err(refused("the hours begin and end at the same time"));
                        }
                    }
                    _ => return Err(refused("give both hours, or neither")),
                }
            }
            RoutineSchedule::At { times, .. } => {
                times.sort();
                times.dedup();
                if !(1..=MAX_TIMES).contains(&times.len()) {
                    return Err(refused(format!("give 1 to {MAX_TIMES} times")));
                }
                for time in times {
                    clock(time)?;
                }
            }
        }
        Ok(())
    }

    /// When the next run is, counted from `since`; one that is not after `now`
    /// is due. `None` for one that only runs by hand.
    ///
    /// Whatever was missed while the laptop slept or Podium was closed is one
    /// run, and only on a day and in the hours of the schedule.
    pub(crate) fn next<Tz: TimeZone>(
        &self,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
        tz: &Tz,
    ) -> Option<DateTime<Utc>> {
        match self {
            RoutineSchedule::Hand => None,
            RoutineSchedule::Every {
                minutes,
                days,
                from,
                to,
            } => {
                let hours = match (from, to) {
                    (Some(from), Some(to)) => Some((clock(from).ok()?, clock(to).ok()?)),
                    _ => None,
                };
                let window = Window { days, hours };
                let planned = since + TimeDelta::minutes((*minutes).into());
                let at = planned.max(now);
                match window.holds(at, tz) {
                    true => Some(planned),
                    false => window.opens_after(at, tz),
                }
            }
            RoutineSchedule::At { times, days } => {
                let times: Vec<NaiveTime> = times
                    .iter()
                    .map(|t| clock(t))
                    .collect::<Result<_, _>>()
                    .ok()?;
                let slot = |after: DateTime<Utc>| {
                    let slots = week(after, tz).filter(|day| on_day(days, *day));
                    slots
                        .flat_map(|day| times.iter().filter_map(move |t| at_wall(day, *t, tz)))
                        .filter(|at| *at > after)
                        .min()
                };
                // Or one from before days off comes as soon as those are over.
                let next = slot(since.max(now - TimeDelta::days(1)))?;
                let today = now.with_timezone(tz).date_naive();
                match next > now || on_day(days, today) || now - next < ON_TIME {
                    true => Some(next),
                    false => slot(now),
                }
            }
        }
    }
}

fn on_day(days: &[Weekday], day: NaiveDate) -> bool {
    days.is_empty() || days.contains(&Weekday::of(day))
}

/// The local days from that of `from` on, enough to meet every weekday.
fn week<Tz: TimeZone>(from: DateTime<Utc>, tz: &Tz) -> impl Iterator<Item = NaiveDate> {
    let first = from.with_timezone(tz).date_naive();
    (0..9).filter_map(move |n| first.checked_add_days(Days::new(n)))
}

/// The moment the wall clock says `time` on `day`. A time that comes by twice
/// (winter time begins) is the first one, one that is skipped (summer time
/// begins) the first moment after it.
fn at_wall<Tz: TimeZone>(day: NaiveDate, time: NaiveTime, tz: &Tz) -> Option<DateTime<Utc>> {
    let wall = day.and_time(time);
    (0..=24 * 60).find_map(|minutes| {
        match tz.from_local_datetime(&(wall + TimeDelta::minutes(minutes))) {
            LocalResult::Single(at) => Some(at.to_utc()),
            LocalResult::Ambiguous(first, second) => Some(first.to_utc().min(second.to_utc())),
            LocalResult::None => None,
        }
    })
}

/// The days and hours in which a routine runs.
struct Window<'a> {
    days: &'a [Weekday],
    hours: Option<(NaiveTime, NaiveTime)>,
}

impl Window<'_> {
    fn holds<Tz: TimeZone>(&self, at: DateTime<Utc>, tz: &Tz) -> bool {
        let wall = at.with_timezone(tz).naive_local();
        let (day, time) = (wall.date(), wall.time());
        let today = on_day(self.days, day);
        match self.hours {
            None => today,
            Some((from, to)) if from < to => today && from <= time && time < to,
            Some((from, to)) => {
                let yesterday = || day.pred_opt().is_some_and(|day| on_day(self.days, day));
                (time >= from && today) || (time < to && yesterday())
            }
        }
    }

    fn opens_after<Tz: TimeZone>(&self, after: DateTime<Utc>, tz: &Tz) -> Option<DateTime<Utc>> {
        let from = self.hours.map_or(NaiveTime::MIN, |(from, _)| from);
        week(after, tz)
            .filter(|day| on_day(self.days, *day))
            .filter_map(|day| at_wall(day, from, tz))
            .find(|at| *at > after && self.holds(*at, tz))
    }
}

impl Kept {
    pub fn new(id: RoutineId, fields: RoutineFields, on: bool, now: DateTime<Utc>) -> Self {
        Self {
            id,
            on: on && fields.schedule != RoutineSchedule::Hand,
            fields,
            since: now,
            last: None,
            runs: Vec::new(),
        }
    }

    /// The user's change. Its schedule starts anew when that is another one or
    /// was off: what it missed meanwhile is not caught up.
    pub fn change(&mut self, fields: RoutineFields, on: bool, now: DateTime<Utc>) {
        let new = Self::new(self.id, fields, on, now);
        if new.fields.schedule == self.fields.schedule && self.on {
            self.on = new.on;
            self.fields = new.fields;
            return;
        }
        *self = Self {
            runs: std::mem::take(&mut self.runs),
            last: self.last.take(),
            ..new
        };
    }

    /// The clock was set back, and what was counted from is still to come:
    /// nothing would run until then. A set time does not come by twice for
    /// that, unless the clock was far ahead.
    pub fn heed_clock(&mut self, now: DateTime<Utc>) {
        let ahead = match self.fields.schedule {
            RoutineSchedule::At { .. } => TimeDelta::days(1),
            _ => TimeDelta::zero(),
        };
        if self.since > now + ahead {
            self.since = now;
        }
    }

    pub fn next_run<Tz: TimeZone>(&self, now: DateTime<Utc>, tz: &Tz) -> Option<DateTime<Utc>> {
        let next = || self.fields.schedule.next(self.since, now, tz);
        self.on.then(next).flatten()
    }

    /// Add a run. One that never came to a job, for the same reason as the one
    /// before it, is no news.
    pub fn add(&mut self, run: RoutineRun) {
        self.runs.insert(0, run);
        self.settle();
    }

    /// Take a run off the top that says the same as the one below it, and those
    /// over the cap.
    pub fn settle(&mut self) {
        if let [new, before, ..] = self.runs.as_slice() {
            let trouble = matches!(
                new.outcome,
                RoutineOutcome::Skipped | RoutineOutcome::Failed
            );
            let same = (new.outcome, &new.why) == (before.outcome, &before.why);
            if trouble && same && new.job.is_none() && before.job.is_none() {
                self.runs.remove(0);
            }
        }
        // What still goes on stays: its end has to be written there.
        while self.runs.len() > MAX_RUNS {
            let over = self.runs.iter().rposition(|run| !run.outcome.goes_on());
            self.runs.remove(over.unwrap_or(MAX_RUNS));
        }
    }
}

/// The routines in `path`, none when there is no such file, or why it cannot
/// be read, without quoting it.
pub(crate) fn load(path: &Path) -> Result<Vec<Kept>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.kind().to_string()),
    };
    let mut kept: Vec<Kept> = serde_json::from_str(&raw)
        .map_err(|e| format!("{:?} error at line {}", e.classify(), e.line()))?;
    for routine in &mut kept {
        // Someone may have been in the file, and these end up on a command
        // line.
        let checked = routine.fields.clone().checked();
        routine.fields = checked.map_err(|_| "a field that is not allowed".to_string())?;
    }
    Ok(kept)
}

/// Written atomically and for the user only, as the jobs are.
pub(crate) fn save(path: Option<&PathBuf>, kept: &[Kept]) -> CoreResult<()> {
    let Some(path) = path else {
        return Ok(());
    };
    let json = serde_json::to_string_pretty(kept)
        .map_err(|e| refused(format!("failed to encode the routines: {e}")))?;
    crate::assistant::write_atomically(path, json.as_bytes())
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveDateTime};
    use serde_json::json;

    use super::*;

    /// The Netherlands in 2026: summer time from 29 March to 25 October, both
    /// at 01:00 UTC.
    #[derive(Clone, Copy)]
    struct Dutch;

    impl TimeZone for Dutch {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Dutch
        }

        fn offset_from_local_date(&self, _: &NaiveDate) -> LocalResult<FixedOffset> {
            unreachable!()
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let hours = |hours: i32| FixedOffset::east_opt(hours * 3600).unwrap();
            // Summer first: of a time that comes by twice that is the first.
            let fit: Vec<_> = [hours(2), hours(1)]
                .into_iter()
                .filter(|offset| self.offset_from_utc_datetime(&(*local - *offset)) == *offset)
                .collect();
            match fit[..] {
                [] => LocalResult::None,
                [only] => LocalResult::Single(only),
                [first, second, ..] => LocalResult::Ambiguous(first, second),
            }
        }

        fn offset_from_utc_date(&self, _: &NaiveDate) -> FixedOffset {
            unreachable!()
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let at = |text: &str| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
            let summer = *utc >= at("2026-03-29 01:00") && *utc < at("2026-10-25 01:00");
            FixedOffset::east_opt(if summer { 7200 } else { 3600 }).unwrap()
        }
    }

    /// In 2026, by the Dutch clock: "06-10 08:00". 10 June is a Wednesday.
    fn at(text: &str) -> DateTime<Utc> {
        let wall = NaiveDateTime::parse_from_str(&format!("2026-{text}"), "%Y-%m-%d %H:%M");
        let local = Dutch.from_local_datetime(&wall.unwrap());
        local.earliest().unwrap().to_utc()
    }

    fn wall(at: DateTime<Utc>) -> String {
        at.with_timezone(&Dutch).format("%m-%d %H:%M").to_string()
    }

    fn every(minutes: u32, days: &[Weekday], hours: Option<(&str, &str)>) -> RoutineSchedule {
        RoutineSchedule::Every {
            minutes,
            days: days.to_vec(),
            from: hours.map(|(from, _)| from.to_string()),
            to: hours.map(|(_, to)| to.to_string()),
        }
    }

    fn times(times: &[&str], days: &[Weekday]) -> RoutineSchedule {
        RoutineSchedule::At {
            times: times.iter().map(|time| time.to_string()).collect(),
            days: days.to_vec(),
        }
    }

    const WORKDAYS: [Weekday; 5] = [
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
    ];

    fn next(schedule: &RoutineSchedule, since: &str, now: &str) -> String {
        wall(schedule.next(at(since), at(now), &Dutch).unwrap())
    }

    /// Every run between two moments with a look every minute, as the clock
    /// does it.
    fn runs(schedule: &RoutineSchedule, from: &str, to: &str) -> Vec<String> {
        let (mut now, mut since, mut runs) = (at(from), at(from), Vec::new());
        while now <= at(to) {
            if schedule
                .next(since, now, &Dutch)
                .is_some_and(|due| due <= now)
            {
                runs.push(wall(now));
                since = now;
            }
            now += TimeDelta::minutes(1);
        }
        runs
    }

    #[test]
    fn every_so_often_stays_in_its_days_and_hours() {
        let office = every(60, &WORKDAYS, Some(("08:00", "10:30")));
        // Friday, over the weekend.
        assert_eq!(
            runs(&office, "06-12 07:00", "06-15 11:00"),
            [
                "06-12 08:00",
                "06-12 09:00",
                "06-12 10:00",
                "06-15 08:00",
                "06-15 09:00",
                "06-15 10:00"
            ]
        );
        assert_eq!(next(&office, "06-12 10:00", "06-12 10:01"), "06-15 08:00");
        let whole_day = every(1440, &[Weekday::Sun], None);
        assert_eq!(
            runs(&whole_day, "06-10 12:00", "06-22 12:00"),
            ["06-14 00:00", "06-21 00:00"]
        );
        let always = every(3, &[], None);
        assert_eq!(next(&always, "06-10 23:59", "06-10 23:59"), "06-11 00:02");
    }

    #[test]
    fn hours_past_midnight_belong_to_the_day_they_begin_on() {
        let night = every(120, &[Weekday::Fri], Some(("22:00", "03:00")));
        assert_eq!(
            runs(&night, "06-11 12:00", "06-14 12:00"),
            ["06-12 22:00", "06-13 00:00", "06-13 02:00"]
        );
        // Saturday morning is Friday's night, Friday morning is Thursday's.
        let window = Window {
            days: &[Weekday::Fri],
            hours: Some((clock("22:00").unwrap(), clock("03:00").unwrap())),
        };
        assert!(window.holds(at("06-13 02:59"), &Dutch));
        assert!(!window.holds(at("06-13 03:00"), &Dutch));
        assert!(!window.holds(at("06-12 02:00"), &Dutch));
        assert!(!window.holds(at("06-13 22:00"), &Dutch));
    }

    #[test]
    fn a_set_time_runs_once_on_its_days() {
        let twice = times(&["17:30", "09:00"], &WORKDAYS);
        assert_eq!(
            runs(&twice, "06-12 08:00", "06-15 23:00"),
            ["06-12 09:00", "06-12 17:30", "06-15 09:00", "06-15 17:30"]
        );
        // Set at the very minute: that one is gone.
        assert_eq!(next(&twice, "06-12 09:00", "06-12 09:00"), "06-12 17:30");
    }

    #[test]
    fn what_was_missed_is_one_run_and_only_when_it_may() {
        // The laptop slept from Friday 09:10 to Monday 09:20.
        let office = every(3, &WORKDAYS, Some(("08:00", "18:00")));
        let due = |schedule: &RoutineSchedule, since, now| {
            schedule.next(at(since), at(now), &Dutch).unwrap() <= at(now)
        };
        assert!(due(&office, "06-12 09:10", "06-15 09:20"));
        assert!(!due(&office, "06-15 09:20", "06-15 09:22"));
        // Not at night, nor in the weekend.
        assert!(!due(&office, "06-12 09:10", "06-13 09:20"));
        assert!(!due(&office, "06-12 09:10", "06-15 07:59"));
        assert!(!due(&office, "06-12 09:10", "06-15 18:00"));

        let morning = times(&["09:00"], &WORKDAYS);
        assert!(due(&morning, "06-11 09:00", "06-12 15:00"));
        assert!(!due(&morning, "06-12 15:00", "06-12 15:01"));
        assert!(!due(&morning, "06-11 09:00", "06-13 09:30"));
        assert_eq!(next(&morning, "06-11 09:00", "06-13 09:30"), "06-15 09:00");
        // Friday's does not come on Monday, a night's does the next morning.
        assert_eq!(next(&morning, "06-11 09:00", "06-15 00:00"), "06-15 09:00");
        assert!(due(&times(&["23:00"], &[]), "06-10 23:00", "06-12 08:00"));
        // Looked at a little late, on another day.
        let late = times(&["23:59"], &[Weekday::Fri]);
        assert!(due(&late, "06-12 12:00", "06-13 00:03"));
        assert!(!due(&late, "06-12 12:00", "06-13 08:00"));
    }

    #[test]
    fn summer_and_winter_time_skip_and_double_nothing() {
        let night = times(&["02:30"], &[]);
        // 02:30 is skipped on 29 March, and comes by twice on 25 October.
        assert_eq!(
            runs(&night, "03-27 12:00", "03-30 12:00"),
            ["03-28 02:30", "03-29 03:00", "03-30 02:30"]
        );
        assert_eq!(
            runs(&night, "10-24 00:00", "10-26 12:00"),
            ["10-24 02:30", "10-25 02:30", "10-26 02:30"]
        );
        // By the clock on the wall, whatever the offset is.
        let morning = times(&["09:00"], &[]);
        assert_eq!(next(&morning, "03-28 09:00", "03-28 10:00"), "03-29 09:00");
        assert_eq!(next(&morning, "10-24 09:00", "10-24 10:00"), "10-25 09:00");
        // The hour that is there twice goes on, also at its end.
        let hours = every(30, &[], Some(("02:00", "03:00")));
        assert_eq!(runs(&hours, "10-25 00:00", "10-25 12:00").len(), 4);
        // Hours that begin at a time that is not there.
        let skipped = every(30, &[], Some(("02:30", "04:00")));
        assert_eq!(
            runs(&skipped, "03-29 00:00", "03-29 12:00"),
            ["03-29 03:00", "03-29 03:30"]
        );
    }

    fn fields(schedule: RoutineSchedule) -> RoutineFields {
        RoutineFields {
            name: "Shop questions".to_string(),
            prompt: "/shop-questions".to_string(),
            place: RoutinePlace::Office,
            schedule,
            tools: RoutineTools::default(),
            model: RoutineModel::default(),
        }
    }

    fn kept(schedule: RoutineSchedule, now: &str) -> Kept {
        Kept::new(RoutineId::new(), fields(schedule), true, at(now))
    }

    #[test]
    fn a_clock_that_is_set_back_stops_nothing_and_repeats_nothing() {
        let mut often = kept(every(5, &[], None), "06-10 12:00");
        often.heed_clock(at("06-10 09:00"));
        assert_eq!(
            wall(often.next_run(at("06-10 09:01"), &Dutch).unwrap()),
            "06-10 09:05"
        );
        // Its 12:00 has been, also when that comes by again.
        let mut daily = kept(times(&["12:00"], &[]), "06-10 12:00");
        daily.heed_clock(at("06-10 11:59"));
        assert_eq!(
            wall(daily.next_run(at("06-10 12:01"), &Dutch).unwrap()),
            "06-11 12:00"
        );
        // A clock that was a year ahead.
        let mut daily = kept(times(&["12:00"], &[]), "12-10 12:00");
        daily.heed_clock(at("06-10 09:00"));
        assert_eq!(
            wall(daily.next_run(at("06-10 09:00"), &Dutch).unwrap()),
            "06-10 12:00"
        );
    }

    #[test]
    fn a_change_starts_the_schedule_anew_only_when_that_changed() {
        let mut routine = kept(every(60, &[], None), "06-10 08:00");
        let mut other = fields(every(60, &[], None));
        other.prompt = "Something else".to_string();
        routine.change(other.clone(), true, at("06-10 08:30"));
        assert_eq!(routine.fields, other);
        assert_eq!(routine.since, at("06-10 08:00"));
        // Off for a day: what it missed is not caught up.
        routine.change(other.clone(), false, at("06-10 08:40"));
        assert_eq!(routine.next_run(at("06-11 08:40"), &Dutch), None);
        routine.last = Some(LastRun {
            at: at("06-10 08:00"),
            found: None,
        });
        routine.change(other.clone(), true, at("06-11 08:40"));
        assert_eq!(routine.since, at("06-11 08:40"));
        assert!(routine.last.is_some());
        other.schedule = every(10, &[], None);
        routine.change(other.clone(), true, at("06-11 09:00"));
        assert_eq!(routine.since, at("06-11 09:00"));
        // By hand only: nothing to switch on.
        other.schedule = RoutineSchedule::Hand;
        routine.change(other, true, at("06-11 09:00"));
        assert!(!routine.on);
    }

    #[test]
    fn the_same_trouble_in_a_row_is_one_run() {
        let mut routine = kept(every(3, &[], None), "06-10 08:00");
        let run = |minute: i64, outcome, why: Option<&str>, job| RoutineRun {
            at: at("06-10 08:00") + TimeDelta::minutes(minute),
            outcome,
            job,
            why: why.map(str::to_string),
        };
        use RoutineOutcome::*;
        for minute in 0..500 {
            routine.add(run(minute, Skipped, Some("Shop is not open."), None));
        }
        assert_eq!(routine.runs.len(), 1);
        assert_eq!(routine.runs[0].at, at("06-10 08:00"));
        routine.add(run(501, Skipped, Some("Mail is down."), None));
        routine.add(run(504, Failed, Some("Mail is down."), None));
        // Those have a job to look at.
        routine.add(run(507, Failed, Some("It crashed."), Some(JobId::new())));
        routine.add(run(510, Failed, Some("It crashed."), Some(JobId::new())));
        routine.add(run(513, Quiet, None, None));
        routine.add(run(516, Quiet, None, None));
        assert_eq!(routine.runs.len(), 7);

        // One that goes on is not pushed off.
        let job = Some(JobId::new());
        routine.add(run(519, Running, None, job));
        for minute in 520..600 {
            routine.add(run(minute, Quiet, None, None));
        }
        assert_eq!(routine.runs.len(), MAX_RUNS);
        assert_eq!(routine.runs.last().unwrap().job, job);
    }

    #[test]
    fn only_what_can_run_is_stored() {
        let passes = |change: &dyn Fn(&mut RoutineFields)| {
            let mut fields = fields(every(5, &[], None));
            change(&mut fields);
            fields.checked()
        };
        let good = passes(&|f| {
            f.name = "  Shop  ".to_string();
            f.prompt = "\n /shop-questions\nfor today\u{1b}[2J ".to_string();
            f.schedule = times(&["17:30", "09:00", "17:30"], &[]);
            f.tools.mcp = ["mcp__a__b", "mcp__a__c", "mcp__a__b"]
                .map(String::from)
                .to_vec();
        })
        .unwrap();
        assert_eq!(good.name, "Shop");
        assert_eq!(good.prompt, "/shop-questions\nfor today[2J");
        assert_eq!(good.schedule, times(&["09:00", "17:30"], &[]));
        assert_eq!(good.tools.mcp, ["mcp__a__b", "mcp__a__c"]);
        assert!(passes(&|f| f.name = "\u{e9}".repeat(60)).is_ok());
        assert!(passes(&|f| f.schedule = every(1440, &[], Some(("22:00", "03:00")))).is_ok());

        let named = |name: &str| passes(&|f| f.name = name.to_string());
        for bad in ["", "  ", "a\nb", "a\tb", &"x".repeat(61)] {
            assert!(named(bad).is_err(), "{bad:?}");
        }
        for bad in [
            "",
            " \n",
            "!ls",
            " \u{1b}!ls",
            &"x".repeat(MAX_ENTRY_BYTES + 1),
        ] {
            assert!(passes(&|f| f.prompt = bad.to_string()).is_err());
        }
        let hours = |from: Option<&str>, to: Option<&str>| RoutineSchedule::Every {
            minutes: 5,
            days: Vec::new(),
            from: from.map(str::to_string),
            to: to.map(str::to_string),
        };
        let many: Vec<String> = (0..25).map(|minute| format!("08:{minute:02}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        for bad in [
            every(0, &[], None),
            every(1441, &[], None),
            hours(Some("08:00"), None),
            hours(None, Some("08:00")),
            hours(Some("08:00"), Some("08:00")),
            hours(Some("8:00"), Some("18:00")),
            hours(Some("08:00"), Some("24:00")),
            times(&[], &[]),
            times(&["08:00", "08:60"], &[]),
            times(&["08:00 "], &[]),
            times(&["+8:00"], &[]),
            times(&many, &[]),
        ] {
            assert!(passes(&|f| f.schedule = bad.clone()).is_err(), "{bad:?}");
        }
        for bad in [
            "Bash",
            "mcp__a__*",
            "mcp__a__b|c",
            "mcp__podium__job_done",
            "",
        ] {
            let tools = passes(&|f| f.tools.mcp = vec![bad.to_string()]);
            assert!(tools.is_err(), "{bad:?}");
        }
    }

    #[test]
    fn on_the_wire_it_is_as_the_contract_says() {
        let wire = json!({
            "name": "Shop questions",
            "prompt": "/shop-questions",
            "place": { "type": "project", "root": "/sample/shop", "name": "Shop" },
            "schedule": {
                "type": "every", "minutes": 3, "days": ["mon", "sun"],
                "from": "08:00", "to": "18:00",
            },
            "tools": {
                "mcp": ["mcp__shop__look"], "files": "read", "shell": false, "subagents": true,
            },
            "model": "haiku",
        });
        let fields: RoutineFields = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&fields).unwrap(), wire);
        let mut routine = json!({
            "id": RoutineId::new(), "on": true, "nextRun": "2026-06-10T06:00:00Z",
            "runs": [{
                "at": "2026-06-10T05:57:00Z", "outcome": "needsYou", "job": JobId::new(),
            }],
        });
        routine
            .as_object_mut()
            .unwrap()
            .extend(wire.as_object().unwrap().clone());
        let kept = |key: &str| routine[key].clone();
        let made = Routine {
            id: serde_json::from_value(kept("id")).unwrap(),
            fields,
            on: true,
            paused: false,
            next_run: serde_json::from_value(kept("nextRun")).unwrap(),
            runs: serde_json::from_value(kept("runs")).unwrap(),
        };
        assert_eq!(serde_json::to_value(&made).unwrap(), routine);
        for schedule in [
            json!({ "type": "hand" }),
            json!({ "type": "at", "times": [], "days": [] }),
        ] {
            let read: RoutineSchedule = serde_json::from_value(schedule.clone()).unwrap();
            assert_eq!(serde_json::to_value(read).unwrap(), schedule);
        }
        let office: RoutinePlace = serde_json::from_value(json!({ "type": "office" })).unwrap();
        assert_eq!(office, RoutinePlace::Office);
        // Without a model it is the usual one.
        let mut wire = wire;
        wire.as_object_mut().unwrap().remove("model");
        let fields: RoutineFields = serde_json::from_value(wire).unwrap();
        assert_eq!(fields.model, RoutineModel::Sonnet);
    }

    #[test]
    fn the_file_is_the_users_only_and_checked_when_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routines.json");
        assert_eq!(load(&path), Ok(Vec::new()));
        let mut routine = kept(times(&["09:00"], &WORKDAYS), "06-10 08:00");
        routine.add(RoutineRun {
            at: at("06-10 09:00"),
            outcome: RoutineOutcome::Quiet,
            job: None,
            why: None,
        });
        save(Some(&path), std::slice::from_ref(&routine)).unwrap();
        assert_eq!(load(&path), Ok(vec![routine.clone()]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        routine.fields.tools.mcp = vec!["mcp__a__b'; true '".to_string()];
        save(Some(&path), &[routine]).unwrap();
        assert!(load(&path).is_err());
        std::fs::write(&path, "[{").unwrap();
        assert!(!load(&path).unwrap_err().contains("[{"));
    }
}
