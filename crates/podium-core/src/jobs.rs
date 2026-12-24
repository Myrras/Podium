//! Jobs: every request, from the user or from a colleague, with its own
//! thread shared by the user, the agent and whoever asked.
//!
//! One workspace-wide list, persisted as one JSON file in the app data dir so
//! jobs outlive a restart. Writes are atomic (temp file + rename); a missing
//! or corrupt file is an empty list. Until [`JobStore::set_path`] is called
//! the list is in-memory only.
//!
//! What agents and colleagues write is untrusted: it is stripped of control
//! characters and clipped on its way in, here, so no caller can forget to.
//! See `docs/architecture/jobs.md`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CoreError, CoreResult};
use crate::events::{EventBus, PodiumEvent};
use crate::ids::{JobId, ProcessId, ProjectId};

const LOCK_POISONED: &str = "job store lock poisoned";

/// Most jobs kept, oldest `done` dropped first. A soft cap: a job that is not
/// done is never dropped, since that would lose a request someone waits on.
pub const MAX_JOBS: usize = 200;
/// Most entries kept per thread, so a chatty agent cannot grow the file
/// without bound. The first one, the request itself, always stays.
pub const MAX_THREAD_ENTRIES: usize = 200;
/// Largest one entry may be: the file is rewritten on every change, and a
/// long result belongs in a file or a scratchpad.
pub const MAX_ENTRY_BYTES: usize = 16 * 1024;
/// A title is one line on a card.
pub const MAX_TITLE_CHARS: usize = 80;
/// Options are buttons on a card: more, or longer, does not fit one.
pub const MAX_OPTIONS: usize = 6;
pub const MAX_OPTION_CHARS: usize = 80;
/// A question is read on a card, not in a document.
pub const MAX_QUESTION_CHARS: usize = 2000;
/// Other one-line texts an agent or colleague supplies (status line, names):
/// they ride along in every snapshot.
const MAX_LINE_CHARS: usize = 200;

/// Where a job stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobState {
    /// Stored, no agent yet.
    Starting,
    Working,
    /// The open question is the user's to answer.
    NeedsYou,
    /// A result waits for the user.
    Ready,
    /// Finished and seen.
    Done,
}

/// Who asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JobOrigin {
    You,
    Colleague {
        name: String,
        /// The app it came through, e.g. `Slack`.
        source: String,
        conversation: String,
        thread: String,
        trusted: bool,
    },
}

/// Who has to answer a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionTo {
    You,
    Colleague,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobQuestion {
    pub text: String,
    pub options: Vec<String>,
    /// Index into `options`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<usize>,
    pub to: QuestionTo,
}

/// The agent on a job. Without a `process_id` it is not running;
/// `session_id` is what it can be resumed by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobAgent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_id: Option<ProcessId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Who wrote a thread entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadFrom {
    You,
    Agent,
    Dispatcher,
    Colleague,
    Podium,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadEntry {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub from: ThreadFrom,
    pub text: String,
}

/// A job without its thread: what the list and `jobs:changed` carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSummary {
    pub id: JobId,
    pub title: String,
    pub state: JobState,
    pub origin: JobOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<JobAgent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<JobQuestion>,
    pub status_line: String,
    /// Names only; the files themselves go to the dispatcher.
    pub attachments: Vec<String>,
    pub linked: Vec<JobId>,
    /// Whether the user has seen the latest question or result.
    pub seen: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    #[serde(flatten)]
    pub summary: JobSummary,
    pub thread: Vec<ThreadEntry>,
}

struct Inner {
    path: Option<PathBuf>,
    /// Newest update first.
    jobs: Vec<Job>,
}

/// Thread-safe job store shared by the orchestrator.
///
/// Every change is published while the lock is still held, so snapshots and
/// entries arrive in the order the changes happened.
pub(crate) struct JobStore {
    inner: Mutex<Inner>,
    events: EventBus,
}

impl JobStore {
    pub fn new(events: EventBus) -> Self {
        Self {
            inner: Mutex::new(Inner {
                path: None,
                jobs: Vec::new(),
            }),
            events,
        }
    }

    /// Point the store at its backing file and load whatever is there.
    pub fn set_path(&self, path: PathBuf) {
        let jobs = load(&path);
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.path = Some(path);
        inner.jobs = jobs;
    }

    /// Every job, newest update first.
    pub fn list(&self) -> Vec<JobSummary> {
        summaries(&self.inner.lock().expect(LOCK_POISONED).jobs)
    }

    pub fn get(&self, id: JobId) -> CoreResult<Job> {
        self.inner
            .lock()
            .expect(LOCK_POISONED)
            .jobs
            .iter()
            .find(|j| j.summary.id == id)
            .cloned()
            .ok_or(CoreError::JobNotFound)
    }

    /// The job the agent in this process works on.
    pub fn by_process(&self, process: ProcessId) -> Option<JobId> {
        self.inner
            .lock()
            .expect(LOCK_POISONED)
            .jobs
            .iter()
            .map(|j| &j.summary)
            .find(|j| j.agent.as_ref().and_then(|a| a.process_id) == Some(process))
            .map(|j| j.id)
    }

    /// Store a new job as `starting`, with `text` as its first entry.
    pub fn create(
        &self,
        text: &str,
        project_id: Option<ProjectId>,
        origin: JobOrigin,
        attachments: Vec<String>,
    ) -> CoreResult<JobId> {
        let from = match origin {
            JobOrigin::You => ThreadFrom::You,
            JobOrigin::Colleague { .. } => ThreadFrom::Colleague,
        };
        let origin = match origin {
            JobOrigin::You => JobOrigin::You,
            JobOrigin::Colleague {
                name,
                source,
                conversation,
                thread,
                trusted,
            } => JobOrigin::Colleague {
                name: one_line(&name, MAX_LINE_CHARS),
                source: one_line(&source, MAX_LINE_CHARS),
                // Addresses to reply to: never clipped.
                conversation: clean(&conversation),
                thread: clean(&thread),
                trusted,
            },
        };
        let entry = new_entry(from, text)?;
        let id = JobId::new();
        let job = Job {
            summary: JobSummary {
                id,
                title: title(text),
                state: JobState::Starting,
                origin,
                project_id,
                agent: None,
                question: None,
                status_line: String::new(),
                attachments: attachments
                    .iter()
                    .map(|name| one_line(name, MAX_LINE_CHARS))
                    .collect(),
                linked: Vec::new(),
                seen: false,
                created_at: entry.at,
                updated_at: entry.at,
            },
            thread: vec![entry.clone()],
        };
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut jobs = inner.jobs.clone();
        jobs.insert(0, job);
        while jobs.len() > MAX_JOBS {
            let Some(oldest_done) = jobs.iter().rposition(|j| j.summary.state == JobState::Done)
            else {
                break;
            };
            jobs.remove(oldest_done);
        }
        self.commit(&mut inner, jobs, Some((id, entry)))?;
        Ok(id)
    }

    /// A message from the user. Reopens a finished job, and takes the place
    /// of an answer to a question that was open for them.
    pub fn send(&self, id: JobId, text: &str) -> CoreResult<()> {
        let entry = new_entry(ThreadFrom::You, text)?;
        self.update(id, |job| {
            if job.summary.state != JobState::Starting {
                transition(&mut job.summary, JobState::Working)?;
            }
            Ok(Some(entry))
        })
    }

    /// The user's answer to the open question. Refused without one, so a
    /// double click cannot answer twice.
    pub fn answer(&self, id: JobId, answer: &str) -> CoreResult<()> {
        let entry = new_entry(ThreadFrom::You, answer)?;
        self.update(id, |job| {
            if job.summary.question.as_ref().map(|q| q.to) != Some(QuestionTo::You) {
                return Err(CoreError::InvalidInput(
                    "this job has no open question for you: it was already answered".to_string(),
                ));
            }
            // Clears the question.
            transition(&mut job.summary, JobState::Working)?;
            Ok(Some(entry))
        })
    }

    /// The user looked at the job. Not an update: it keeps its place in the
    /// list.
    pub fn seen(&self, id: JobId) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let mut jobs = inner.jobs.clone();
        let job = &mut jobs[at].summary;
        if job.state == JobState::Ready {
            transition(job, JobState::Done)?;
        }
        job.seen = true;
        if jobs[at] == inner.jobs[at] {
            return Ok(());
        }
        self.commit(&mut inner, jobs, None)
    }

    pub fn reopen(&self, id: JobId) -> CoreResult<()> {
        self.update(id, |job| {
            if !matches!(job.summary.state, JobState::Ready | JobState::Done) {
                return Err(CoreError::InvalidInput(
                    "only a finished job can be reopened".to_string(),
                ));
            }
            transition(&mut job.summary, JobState::Working)?;
            Ok(None)
        })
    }

    /// Put an agent on the job; a `starting` job is `working` from then on.
    pub fn set_agent(&self, id: JobId, agent: JobAgent) -> CoreResult<()> {
        self.update(id, |job| {
            if job.summary.state == JobState::Starting {
                transition(&mut job.summary, JobState::Working)?;
            }
            job.summary.agent = Some(JobAgent {
                name: one_line(&agent.name, MAX_LINE_CHARS),
                ..agent
            });
            Ok(None)
        })
    }

    pub fn add_entry(&self, id: JobId, from: ThreadFrom, text: &str) -> CoreResult<()> {
        let entry = new_entry(from, text)?;
        self.update(id, |_| Ok(Some(entry)))
    }

    pub fn set_status_line(&self, id: JobId, line: &str) -> CoreResult<()> {
        self.update(id, |job| {
            job.summary.status_line = one_line(line, MAX_LINE_CHARS);
            Ok(None)
        })
    }

    /// Open a question, replacing the one that was open. Only one for the
    /// user makes the job wait.
    pub fn ask(&self, id: JobId, question: JobQuestion) -> CoreResult<()> {
        let options: Vec<String> = question
            .options
            .iter()
            .take(MAX_OPTIONS)
            .map(|o| one_line(o, MAX_OPTION_CHARS))
            .collect();
        let text: String = clean(&question.text)
            .chars()
            .take(MAX_QUESTION_CHARS)
            .collect();
        if text.trim().is_empty() || options.iter().any(String::is_empty) {
            return Err(CoreError::InvalidInput(
                "a question and its options must not be blank".to_string(),
            ));
        }
        let question = JobQuestion {
            recommended: question.recommended.filter(|i| *i < options.len()),
            text,
            options,
            to: question.to,
        };
        self.update(id, |job| {
            let state = match question.to {
                QuestionTo::You => JobState::NeedsYou,
                QuestionTo::Colleague => JobState::Working,
            };
            transition(&mut job.summary, state)?;
            job.summary.question = Some(question);
            Ok(None)
        })
    }

    /// The agent's result: the job is ready for the user.
    pub fn finish(&self, id: JobId, result: &str) -> CoreResult<()> {
        let entry = new_entry(ThreadFrom::Agent, result)?;
        self.update(id, |job| {
            transition(&mut job.summary, JobState::Ready)?;
            job.summary.question = None;
            Ok(Some(entry))
        })
    }

    /// Apply `change` to one job and add the entry it returns. A change that
    /// changes nothing is not written or published.
    fn update(
        &self,
        id: JobId,
        change: impl FnOnce(&mut Job) -> CoreResult<Option<ThreadEntry>>,
    ) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let mut job = inner.jobs[at].clone();
        let entry = change(&mut job)?;
        if let Some(entry) = &entry {
            job.thread.push(entry.clone());
            if job.thread.len() > MAX_THREAD_ENTRIES {
                job.thread.remove(1);
            }
        }
        if job == inner.jobs[at] {
            return Ok(());
        }
        job.summary.updated_at = Utc::now();
        let mut jobs = inner.jobs.clone();
        jobs.remove(at);
        jobs.insert(0, job);
        self.commit(&mut inner, jobs, entry.map(|e| (id, e)))
    }

    /// Save `jobs` and only then make them the list and publish them: a
    /// failed write leaves memory matching the file, and nothing published.
    // shortcut: every change rewrites the whole file, split the threads into
    // a file per job when that gets slow.
    fn commit(
        &self,
        inner: &mut Inner,
        jobs: Vec<Job>,
        entry: Option<(JobId, ThreadEntry)>,
    ) -> CoreResult<()> {
        save(inner.path.as_deref(), &jobs)?;
        inner.jobs = jobs;
        self.events.publish(PodiumEvent::JobsChanged {
            jobs: summaries(&inner.jobs),
        });
        if let Some((job_id, entry)) = entry {
            self.events
                .publish(PodiumEvent::JobEntryAdded { job_id, entry });
        }
        Ok(())
    }
}

/// The one place a job changes state. Only a job with a result can be done,
/// and nothing goes back to `starting`; an agent that carries on after its
/// result may ask or finish again. Keeps two things true: a question for the
/// user is open only in `needsYou`, and a new question or result is unseen.
fn transition(job: &mut JobSummary, to: JobState) -> CoreResult<()> {
    use JobState::*;
    let allowed = match job.state {
        Starting => matches!(to, Working | NeedsYou | Ready),
        Working | NeedsYou => matches!(to, Working | NeedsYou | Ready),
        Ready | Done => matches!(to, Working | NeedsYou | Ready | Done),
    };
    if !allowed {
        return Err(CoreError::InvalidInput(format!(
            "a job cannot go from {:?} to {to:?}",
            job.state
        )));
    }
    if to != NeedsYou {
        job.question.take_if(|q| q.to == QuestionTo::You);
    }
    match to {
        NeedsYou | Ready => job.seen = false,
        Done => job.seen = true,
        Starting | Working => {}
    }
    job.state = to;
    Ok(())
}

fn position(inner: &Inner, id: JobId) -> CoreResult<usize> {
    inner
        .jobs
        .iter()
        .position(|j| j.summary.id == id)
        .ok_or(CoreError::JobNotFound)
}

fn summaries(jobs: &[Job]) -> Vec<JobSummary> {
    jobs.iter().map(|j| j.summary.clone()).collect()
}

/// An entry as stored. What the user typed is kept as is; everyone else's
/// text is cleaned.
fn new_entry(from: ThreadFrom, text: &str) -> CoreResult<ThreadEntry> {
    let cleaned = clean(text);
    if cleaned.trim().is_empty() {
        return Err(CoreError::InvalidInput(
            "the text must not be blank".to_string(),
        ));
    }
    let mut text = match from {
        ThreadFrom::You => text.to_string(),
        _ => cleaned,
    };
    let mut end = MAX_ENTRY_BYTES.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    Ok(ThreadEntry {
        id: Uuid::new_v4(),
        at: Utc::now(),
        from,
        text,
    })
}

/// First non-empty line of the request.
fn title(text: &str) -> String {
    clean(text)
        .lines()
        .map(|line| one_line(line, MAX_TITLE_CHARS))
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// Drop control characters (escape sequences included) except newline and tab.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// `text` on one line of at most `max` characters.
fn one_line(text: &str, max: usize) -> String {
    clean(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

fn load(path: &Path) -> Vec<Job> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut jobs: Vec<Job> = serde_json::from_str(&raw).unwrap_or_else(|e| {
        tracing::warn!("jobs file is corrupt, starting fresh: {e}");
        Vec::new()
    });
    // Process ids are new every run.
    for agent in jobs.iter_mut().filter_map(|j| j.summary.agent.as_mut()) {
        agent.process_id = None;
    }
    jobs
}

fn save(path: Option<&Path>, jobs: &[Job]) -> CoreResult<()> {
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(jobs)
        .map_err(|e| CoreError::InvalidInput(format!("failed to encode jobs: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> JobStore {
        JobStore::new(EventBus::new())
    }

    fn create(store: &JobStore, text: &str) -> JobId {
        store.create(text, None, JobOrigin::You, vec![]).unwrap()
    }

    fn colleague(name: &str) -> JobOrigin {
        JobOrigin::Colleague {
            name: name.to_string(),
            source: "Slack".to_string(),
            conversation: "C1".to_string(),
            thread: "1700000000.1".to_string(),
            trusted: false,
        }
    }

    fn agent(process_id: Option<ProcessId>) -> JobAgent {
        JobAgent {
            process_id,
            session_id: Some("session-1".to_string()),
            name: "checkout-fix".to_string(),
            color: None,
        }
    }

    fn question(to: QuestionTo) -> JobQuestion {
        JobQuestion {
            text: "Merge now?".to_string(),
            options: vec!["Yes".to_string(), "No".to_string()],
            recommended: Some(0),
            to,
        }
    }

    fn state(store: &JobStore, id: JobId) -> JobState {
        store.get(id).unwrap().summary.state
    }

    #[test]
    fn a_job_round_trips_through_its_file_without_its_process_id() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jobs.json");
        let store = store();
        store.set_path(file.clone());
        let id = store
            .create(
                "Fix the login redirect",
                Some(ProjectId::new()),
                colleague("Alice"),
                vec!["screenshot.png".to_string()],
            )
            .unwrap();
        let process = ProcessId::new();
        store.set_agent(id, agent(Some(process))).unwrap();
        store.ask(id, question(QuestionTo::You)).unwrap();
        assert_eq!(store.by_process(process), Some(id));
        let mut expected = store.get(id).unwrap();
        expected.summary.agent = Some(agent(None));

        let reopened = JobStore::new(EventBus::new());
        reopened.set_path(file);
        assert_eq!(reopened.get(id).unwrap(), expected);
        assert_eq!(reopened.by_process(process), None);
    }

    #[test]
    fn a_missing_or_corrupt_file_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = store();
        store.set_path(dir.path().join("missing.json"));
        assert!(store.list().is_empty());
        let file = dir.path().join("jobs.json");
        std::fs::write(&file, "[{ not json").unwrap();
        store.set_path(file);
        assert!(store.list().is_empty());
        create(&store, "Still works");
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn the_wire_shape_is_flat_camel_case_and_leaves_out_what_is_not_set() {
        let store = store();
        let id = store
            .create("Hi", None, colleague("Alice"), vec![])
            .unwrap();
        let json = serde_json::to_value(store.get(id).unwrap()).unwrap();
        assert_eq!(json["state"], "starting");
        assert_eq!(json["statusLine"], "");
        assert_eq!(json["origin"]["type"], "colleague");
        assert_eq!(json["thread"][0]["from"], "colleague");
        assert!(json.get("projectId").is_none());
        assert!(json.get("question").is_none());
        store.ask(id, question(QuestionTo::You)).unwrap();
        let json = serde_json::to_value(store.list()).unwrap();
        assert_eq!(json[0]["state"], "needsYou");
        assert_eq!(json[0]["question"]["to"], "you");
        assert_eq!(json[0]["question"]["recommended"], 0);
        assert!(json[0].get("thread").is_none());
    }

    #[test]
    fn the_title_is_the_first_non_empty_line_on_80_chars() {
        assert_eq!(title("\n  \n  Fix   the\tlogin \nmore"), "Fix the login");
        assert_eq!(title(&"é".repeat(100)), "é".repeat(MAX_TITLE_CHARS));
    }

    #[test]
    fn the_job_cap_drops_the_oldest_done_job_and_nothing_else() {
        let store = store();
        let open = create(&store, "open, oldest");
        let done: Vec<JobId> = (0..2)
            .map(|i| {
                let id = create(&store, &format!("done {i}"));
                store.finish(id, "ready").unwrap();
                store.seen(id).unwrap();
                id
            })
            .collect();
        for i in 3..MAX_JOBS {
            create(&store, &format!("job {i}"));
        }
        assert_eq!(store.list().len(), MAX_JOBS);
        create(&store, "one more");
        assert_eq!(store.list().len(), MAX_JOBS);
        assert!(matches!(store.get(done[0]), Err(CoreError::JobNotFound)));
        assert!(store.get(done[1]).is_ok());
        // Nothing done left to drop: the list grows past the cap.
        create(&store, "and one more");
        create(&store, "and another");
        assert_eq!(store.list().len(), MAX_JOBS + 1);
        assert!(store.get(open).is_ok());
    }

    #[test]
    fn the_thread_cap_keeps_the_request() {
        let store = store();
        let id = create(&store, "the request");
        for i in 0..MAX_THREAD_ENTRIES + 4 {
            store
                .add_entry(id, ThreadFrom::Agent, &format!("step {i}"))
                .unwrap();
        }
        let thread = store.get(id).unwrap().thread;
        assert_eq!(thread.len(), MAX_THREAD_ENTRIES);
        assert_eq!(thread[0].text, "the request");
        assert_eq!(thread[1].text, "step 5");
    }

    #[test]
    fn an_entry_is_clipped_on_a_char_boundary() {
        let store = store();
        // Three bytes each, so the cap falls inside one.
        let id = create(&store, &"€".repeat(MAX_ENTRY_BYTES));
        let text = store.get(id).unwrap().thread.remove(0).text;
        assert_eq!(text, "€".repeat(MAX_ENTRY_BYTES / 3));
    }

    #[test]
    fn untrusted_text_loses_its_control_characters_and_the_user_s_does_not() {
        let store = store();
        let id = store
            .create(
                "\u{1b}[31mdeploy\r\n\tplease\u{7}",
                None,
                colleague("Al\u{1b}ice\nB"),
                vec![],
            )
            .unwrap();
        let job = store.get(id).unwrap();
        assert_eq!(job.thread[0].text, "[31mdeploy\n\tplease");
        assert_eq!(job.summary.title, "[31mdeploy");
        assert_eq!(job.summary.origin, colleague("Alice B"));
        store.set_status_line(id, "run\u{1b}ning\ntests").unwrap();
        store.finish(id, "do\u{0}ne").unwrap();
        let job = store.get(id).unwrap();
        assert_eq!(job.summary.status_line, "running tests");
        assert_eq!(job.thread[1].text, "done");

        let exact = "  keep\r\nthis \u{1b} ";
        let id = create(&store, exact);
        assert_eq!(store.get(id).unwrap().thread[0].text, exact);

        assert!(store
            .create(" \u{1b}\n", None, colleague("Alice"), vec![])
            .is_err());
    }

    #[test]
    fn a_question_is_clipped_and_a_blank_one_refused() {
        let store = store();
        let id = create(&store, "x");
        let ask = |text: String, options: Vec<String>, recommended| {
            store.ask(
                id,
                JobQuestion {
                    text,
                    options,
                    recommended,
                    to: QuestionTo::You,
                },
            )
        };
        ask(
            "\u{1b}é".repeat(MAX_QUESTION_CHARS + 1),
            vec!["o".repeat(MAX_OPTION_CHARS + 1); MAX_OPTIONS + 1],
            Some(MAX_OPTIONS),
        )
        .unwrap();
        let q = store.get(id).unwrap().summary.question.unwrap();
        assert_eq!(q.text, "é".repeat(MAX_QUESTION_CHARS));
        assert_eq!(q.options, vec!["o".repeat(MAX_OPTION_CHARS); MAX_OPTIONS]);
        assert_eq!(q.recommended, None, "it pointed at a dropped option");
        assert!(ask(" ".to_string(), vec![], None).is_err());
        assert!(ask("Which?".to_string(), vec!["\n".to_string()], None).is_err());
    }

    #[test]
    fn only_the_allowed_transitions_go_through() {
        use JobState::*;
        let allowed = [
            (Starting, vec![Working, NeedsYou, Ready]),
            (Working, vec![Working, NeedsYou, Ready]),
            (NeedsYou, vec![Working, NeedsYou, Ready]),
            (Ready, vec![Working, NeedsYou, Ready, Done]),
            (Done, vec![Working, NeedsYou, Ready, Done]),
        ];
        let store = store();
        let base = store.get(create(&store, "x")).unwrap().summary;
        for (from, targets) in allowed {
            for to in [Starting, Working, NeedsYou, Ready, Done] {
                let mut job = JobSummary {
                    state: from,
                    ..base.clone()
                };
                let result = transition(&mut job, to);
                assert_eq!(result.is_ok(), targets.contains(&to), "{from:?} -> {to:?}");
                assert_eq!(job.state, if result.is_ok() { to } else { from });
            }
        }
    }

    #[test]
    fn each_operation_ends_in_its_state() {
        use JobState::*;
        type Op = fn(&JobStore, JobId) -> CoreResult<()>;
        let to: [(JobState, Op); 5] = [
            (Starting, |_, _| Ok(())),
            (Working, |s, id| s.set_agent(id, agent(None))),
            (NeedsYou, |s, id| s.ask(id, question(QuestionTo::You))),
            (Ready, |s, id| s.finish(id, "done")),
            (Done, |s, id| {
                s.finish(id, "done")?;
                s.seen(id)
            }),
        ];
        // From each state above: what `send`, `answer`, `seen`, `reopen`,
        // `set_agent`, `ask` a colleague and `finish` make of it. `None`: refused.
        let ops: [(&str, Op, [Option<JobState>; 5]); 7] = [
            (
                "send",
                |s, id| s.send(id, "go on"),
                [
                    Some(Starting),
                    Some(Working),
                    Some(Working),
                    Some(Working),
                    Some(Working),
                ],
            ),
            (
                "answer",
                |s, id| s.answer(id, "Yes"),
                [None, None, Some(Working), None, None],
            ),
            (
                "seen",
                |s, id| s.seen(id),
                [
                    Some(Starting),
                    Some(Working),
                    Some(NeedsYou),
                    Some(Done),
                    Some(Done),
                ],
            ),
            (
                "reopen",
                |s, id| s.reopen(id),
                [None, None, None, Some(Working), Some(Working)],
            ),
            (
                "set_agent",
                |s, id| s.set_agent(id, agent(None)),
                [
                    Some(Working),
                    Some(Working),
                    Some(NeedsYou),
                    Some(Ready),
                    Some(Done),
                ],
            ),
            (
                "ask a colleague",
                |s, id| s.ask(id, question(QuestionTo::Colleague)),
                [Some(Working); 5],
            ),
            ("finish", |s, id| s.finish(id, "done"), [Some(Ready); 5]),
        ];
        for (name, op, expected) in ops {
            for ((from, setup), expected) in to.iter().zip(expected) {
                let store = store();
                let id = create(&store, "x");
                setup(&store, id).unwrap();
                assert_eq!(state(&store, id), *from);
                let result = op(&store, id);
                assert_eq!(result.is_ok(), expected.is_some(), "{name} on {from:?}");
                assert_eq!(state(&store, id), expected.unwrap_or(*from), "{name}");
            }
        }
    }

    #[test]
    fn a_second_answer_is_refused() {
        let store = store();
        let id = create(&store, "x");
        store.ask(id, question(QuestionTo::You)).unwrap();
        store.answer(id, "Yes").unwrap();
        assert!(matches!(
            store.answer(id, "Yes"),
            Err(CoreError::InvalidInput(_))
        ));
        let job = store.get(id).unwrap();
        assert_eq!(job.thread.len(), 2);
        assert_eq!(job.thread[1].from, ThreadFrom::You);
        assert_eq!(job.summary.question, None);
    }

    #[test]
    fn a_question_for_a_colleague_is_not_the_user_s_to_answer() {
        let store = store();
        let id = create(&store, "x");
        store.ask(id, question(QuestionTo::Colleague)).unwrap();
        assert!(store.answer(id, "Yes").is_err());
        // A message from the user does not answer it either.
        store.send(id, "any news?").unwrap();
        assert!(store.get(id).unwrap().summary.question.is_some());
        store.finish(id, "done").unwrap();
        assert!(store.get(id).unwrap().summary.question.is_none());
    }

    #[test]
    fn a_new_question_or_result_is_unseen() {
        let store = store();
        let id = create(&store, "x");
        let seen = || store.get(id).unwrap().summary.seen;
        store.seen(id).unwrap();
        assert!(seen());
        store.ask(id, question(QuestionTo::You)).unwrap();
        assert!(!seen());
        store.seen(id).unwrap();
        store.finish(id, "done").unwrap();
        assert!(!seen());
        store.seen(id).unwrap();
        assert!(seen());
    }

    #[test]
    fn an_update_moves_a_job_to_the_top_and_seeing_it_does_not() {
        let store = store();
        let (a, b) = (create(&store, "a"), create(&store, "b"));
        let order = || store.list().iter().map(|j| j.id).collect::<Vec<_>>();
        assert_eq!(order(), vec![b, a]);
        store.seen(a).unwrap();
        assert_eq!(order(), vec![b, a]);
        store.set_status_line(a, "busy").unwrap();
        assert_eq!(order(), vec![a, b]);
        // The same line again is not an update.
        store.set_status_line(b, "").unwrap();
        assert_eq!(order(), vec![a, b]);
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store();
        // A directory in the file's place: the rename fails.
        store.set_path(dir.path().to_path_buf());
        let mut events = store.events.subscribe();
        assert!(store.create("x", None, JobOrigin::You, vec![]).is_err());
        assert!(store.list().is_empty());
        assert!(events.try_recv().is_err());
    }
}
