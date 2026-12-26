//! Jobs: every request, from the user or from a colleague, with its own
//! thread shared by the user, the agent and whoever asked.
//!
//! One workspace-wide list, persisted as one JSON file in the app data dir so
//! jobs outlive a restart. Writes are atomic (temp file + rename) and only the
//! user can read the file. Until [`JobStore::set_path`] is called the list is
//! in-memory only.
//!
//! A file that cannot be
//! read (corrupt, or from a newer version) is moved aside rather than
//! overwritten by the next change: a job is the user's own request.
//!
//! What agents and colleagues write is untrusted: it is stripped of control
//! characters and clipped on its way in, here, so no caller can forget to.
//! See `docs/architecture/jobs.md`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CoreError, CoreResult};
use crate::events::{EventBus, PodiumEvent};
use crate::ids::{JobId, OutgoingId, ProcessId, ProjectId, QuestionId, RoutineId};
use crate::routines::{JobRoutine, RoutineDraft, Run};
use crate::subagent::SubagentKind;
use crate::tool_grant::ToolGrant;
use crate::trust::{self, Colleague};

const LOCK_POISONED: &str = "job store lock poisoned";

/// Most jobs kept, oldest `done` dropped first. A soft cap: a job that is not
/// done is never dropped, since that would lose a request someone waits on.
pub const MAX_JOBS: usize = 200;
/// Most jobs of routines kept, beside [`MAX_JOBS`]: one that runs every few
/// minutes would push the user's own off the list in a day. Of these a result
/// that nobody looked at goes as well, after the ones that were seen; the
/// routine still says that there was one.
pub const MAX_ROUTINE_JOBS: usize = 100;
/// Most entries kept per thread, so a chatty agent cannot grow the file
/// without bound. The first one, the request itself, always stays. More only
/// for what somebody still has to see: see [`trim`].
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
/// Most of a question repeated with a late answer to it.
const MAX_REPEATED_CHARS: usize = 200;
/// Most jobs from colleagues that are not done: those are never dropped, so
/// without a limit a flood of messages would grow the file without bound.
pub const MAX_COLLEAGUE_JOBS: usize = 200;
/// Marks kept of a conversation. Only messages of the last days come back.
const MAX_HEARD: usize = 200;
/// Most of the colleague's text quoted in the question about it.
const MAX_QUOTED_CHARS: usize = 1500;
/// Most texts quoted there one by one.
const MAX_QUOTED_TEXTS: usize = 5;
const MORE: &str = "… (more in the thread)";
/// Longest message to a colleague, without [`SIGNATURE`]. Slack takes 5000, and
/// the routine check, which has to recognise it, reads 4000.
pub const MAX_OUTGOING_CHARS: usize = 3500;
/// Most messages to colleagues kept per job, the oldest that went out first.
const MAX_OUTGOING: usize = 20;
/// The last line of everything Podium sends to a colleague: it goes out under
/// the user's own name.
pub(crate) const SIGNATURE: &str = "Written by my AI assistant";
/// Why something did not go out that was on its way when Podium closed.
const CLOSED_FIRST: &str = "Podium was closed before this was sent.";

/// The buttons under the question whether a colleague's text may go on: the
/// first two for a job that has no agent yet.
pub(crate) const START: &str = "Start";
pub(crate) const CANCEL: &str = "Cancel";
pub(crate) const GO_ON: &str = "Go on";
pub(crate) const IGNORE: &str = "Ignore";

/// The third button beside [`START`]: start, and put this colleague on the
/// list of [`crate::trust`].
pub(crate) fn always_for(name: &str) -> String {
    one_line(&format!("{START}, and always for {name}"), MAX_OPTION_CHARS)
}

const CHANGES_ALLOWED: &str = "The user allows changes on this job. You now have the rights of an \
     agent on the user's own jobs, so what you were told about only reading no longer holds. Go on \
     with the job; if you still need an answer to something else, ask it again.";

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
        /// Whether they were trusted when the job was made, so it started
        /// without the user. Who is trusted now: [`crate::trust`].
        trusted: bool,
    },
}

impl JobOrigin {
    /// The source, conversation and thread of the colleague who asked.
    pub(crate) fn address(&self) -> Option<(&str, &str, &str)> {
        match self {
            JobOrigin::You => None,
            JobOrigin::Colleague {
                source,
                conversation,
                thread,
                ..
            } => Some((source, conversation, thread)),
        }
    }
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
    pub id: QuestionId,
    pub text: String,
    pub options: Vec<String>,
    /// Index into `options`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<usize>,
    pub to: QuestionTo,
    /// Answered in the agent's terminal, not with an option. It stands in no
    /// thread and closes by itself ([`JobStore::ask_in_terminal`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// It is about a colleague's words and has them in it: the user has to
    /// read all of it to answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quotes: bool,
    /// When it was asked.
    #[serde(default = "Utc::now")]
    pub at: DateTime<Utc>,
}

/// What a message to the colleague is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutgoingKind {
    /// An agent started on it.
    OnIt,
    /// The agent asks them something.
    Question,
    Answer,
    /// It waits for a decision of the user's.
    Waits,
}

/// How far a message to the colleague got. Stored before each step, so that
/// nothing goes out twice. See "Outbox" in `docs/architecture/jobs.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutgoingState {
    /// Waits for the user's Send.
    Draft,
    /// On its way; nothing went out yet.
    Sending,
    /// The one call that posts it was let through.
    Posting,
    Sent,
    /// It certainly did not go out.
    Failed,
    /// It may have gone out: only the user sends it again.
    Unknown,
}

/// A message to the colleague who asked for the job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    pub id: OutgoingId,
    pub kind: OutgoingKind,
    /// As it goes out, without [`SIGNATURE`].
    pub text: String,
    pub state: OutgoingState,
    /// Why it did not go out, in Podium's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// It went without the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// When its state last changed.
    pub at: DateTime<Utc>,
    /// The question it asks, and the thread entry of that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<QuestionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Uuid>,
}

impl Outgoing {
    pub(crate) fn new(kind: OutgoingKind, text: String) -> Self {
        Self {
            id: OutgoingId::new(),
            kind,
            text,
            state: OutgoingState::Draft,
            why: None,
            auto: false,
            at: Utc::now(),
            question: None,
            entry: None,
        }
    }

    pub(crate) fn set(&mut self, state: OutgoingState, why: Option<&str>) {
        self.state = state;
        self.why = why.map(str::to_string);
        self.at = Utc::now();
    }

    /// Word for word what the colleague gets.
    pub(crate) fn signed(&self) -> String {
        format!("{}\n\n{SIGNATURE}", self.text)
    }

    /// Whether the user can still change it or leave it out.
    fn is_open(&self) -> bool {
        matches!(self.state, OutgoingState::Draft | OutgoingState::Failed)
    }

    /// Whether it went out, as far as Podium knows, or is about to.
    pub(crate) fn is_out(&self) -> bool {
        !self.is_open()
    }
}

/// What went out before, on any job.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Before {
    /// How many went by themselves in the last hour.
    pub auto_last_hour: usize,
    /// "On it" went to this thread in the last 24 hours.
    pub on_it: bool,
}

impl Before {
    fn of(jobs: &[Job], job: &Job) -> Self {
        let now = Utc::now();
        let mut before = Self {
            auto_last_hour: 0,
            on_it: false,
        };
        for other in jobs {
            let same_thread = other.summary.origin.address() == job.summary.origin.address();
            for out in other.summary.outgoing.iter().filter(|o| o.is_out()) {
                let ago = now - out.at;
                before.auto_last_hour += usize::from(out.auto && ago < TimeDelta::hours(1));
                before.on_it |=
                    same_thread && out.kind == OutgoingKind::OnIt && ago < TimeDelta::hours(24);
            }
        }
        before
    }
}

/// The project a job is about, kept readable after the project is closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProject {
    /// Only while the project is open: ids are new each time it opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<ProjectId>,
    /// Canonical root, the same key the to-dos are stored under.
    pub root: String,
    /// Its name when the job was made.
    pub name: String,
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
    /// An answer the user clicked: the words are the asker's, not theirs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub picked: bool,
    /// Podium's, with a colleague's words in it: shown as plain text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quotes: bool,
    /// Podium's, about what the user had done with this routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<JobRoutine>,
}

impl ThreadEntry {
    /// The text for a prompt: only what the user typed themselves brings in
    /// files. The words of a button are not theirs.
    pub(crate) fn in_prompt(&self) -> Cow<'_, str> {
        match self.from == ThreadFrom::You && !self.picked {
            true => self.text.as_str().into(),
            false => defuse(&self.text).into(),
        }
    }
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
    pub project: Option<JobProject>,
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
    /// The user lets the agent on a colleague's job change things.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes_allowed: bool,
    /// The id of the colleague who asked, where they asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asker_id: Option<String>,
    /// What goes out to the colleague, or went, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outgoing: Vec<Outgoing>,
    /// The routine this is a run of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<JobRoutine>,
    /// What its agent proposes to do with a routine. While it is there the job
    /// needs the user, and has no question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_draft: Option<RoutineDraft>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl JobSummary {
    /// Whether an agent on this job may only read and look things up.
    pub(crate) fn only_reads(&self) -> bool {
        self.origin != JobOrigin::You && !self.changes_allowed
    }

    /// Whether this is a message Podium sent to the colleague itself. By its
    /// letters: Slack, Teams and the model that read it may change the rest.
    pub(crate) fn sent(&self, text: &str) -> bool {
        let letters = |text: &str| -> String {
            let letters = text.chars().filter(|c| c.is_alphanumeric());
            letters.flat_map(char::to_lowercase).collect()
        };
        let text = letters(text);
        let mut out = self.outgoing.iter().filter(|o| o.is_out());
        out.any(|o| letters(&o.signed()) == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    #[serde(flatten)]
    pub summary: JobSummary,
    pub thread: Vec<ThreadEntry>,
    /// Not for the UI.
    #[serde(default, skip_serializing_if = "DispatchNotes::is_empty")]
    pub(crate) dispatch: DispatchNotes,
}

/// What Podium has to know about a job again after a restart: to give it an
/// agent (`orchestrator/dispatch.rs`), to keep that agent on it
/// (`orchestrator/lifecycle.rs`), and for the intake of colleagues' messages
/// (`orchestrator/intake.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DispatchNotes {
    /// Absolute paths of the attachments.
    pub files: Vec<String>,
    /// A hash of each rule the router saw and did not pick; `None` until it ran.
    pub passed_over: Option<Vec<u64>>,
    /// Entries of colleagues who are not trusted that wait for the user's yes.
    pub held: Vec<Uuid>,
    /// Those the user said no to.
    pub refused: Vec<Uuid>,
    /// Podium's questions about them, which quote them.
    pub quotes: Vec<Uuid>,
    pub intake: Intake,
    /// What Podium's own last question was about.
    pub asked: Option<Asked>,
    /// The kind of agent a job without a project got, so it comes back with
    /// the same rights.
    pub office: Option<SubagentKind>,
    /// The entries the agent still has to get.
    pub unheard: Vec<Uuid>,
    /// Which question of the agent's an answer of the user's was to.
    pub answers: Vec<(Uuid, String)>,
    /// What the agent has to come back with.
    pub owes: Owes,
    /// The agent was cut off in its work: it is told to go on once it runs.
    pub go_on: bool,
    pub worktree: OwnWorktree,
    /// The user stopped the agent while it was at work, or waited for them.
    /// Until they write in the thread or its terminal, or start it again
    /// themselves, Podium does not bring it back or tell it anything of the
    /// job, what a colleague writes waits, and they look at an answer before it
    /// goes out.
    pub stopped: bool,
    /// The colleague was told that this waits for the user, or nearly: once per
    /// job, also when that message is gone since.
    pub said_it_waits: bool,
    /// The tools the user chose for its agent; read through [`Job::grant`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant: Option<ToolGrant>,
    /// For a run of a routine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
}

impl Job {
    /// The tools its agent is held to, `None` for an ordinary one. Not for one
    /// that only reads: that lock is the stricter one.
    pub(crate) fn grant(&self) -> Option<&ToolGrant> {
        let grant = self.dispatch.grant.as_ref();
        grant.filter(|_| !self.summary.only_reads())
    }

    /// Whether its agent may propose a routine: on a job that the user asked
    /// for in their own words, with an ordinary agent. A colleague's stays
    /// theirs when the user allowed changes, and what runs with chosen tools
    /// may not ask for others.
    pub(crate) fn may_draft(&self) -> bool {
        let notes = &self.dispatch;
        self.summary.origin == JobOrigin::You && notes.grant.is_none() && notes.run.is_none()
    }
}

/// The git worktree the agent works in. It has to outlive the agent's process:
/// one that comes back is told to make it only when it did not yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OwnWorktree {
    #[default]
    None,
    /// The agent was told to make one.
    Due,
    Made(PathBuf),
}

/// Whether the agent still has to finish with a result or a question. Not
/// after the user took over in its terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Owes {
    #[default]
    Nothing,
    Result,
    /// It ended its turn without, and was told so.
    Nudged,
}

/// Where a job from Slack or Teams stands in its conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Intake {
    /// Who asked for the job, by id: anyone can call themselves anything.
    pub asker: String,
    /// The messages that arrived, so that none does twice.
    pub heard: Vec<Heard>,
    /// What was checked in this source when the job was made.
    pub listed: Vec<String>,
    /// It was closed because the user had answered it themselves.
    pub answered: bool,
}

/// One message that arrived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Heard {
    pub id: String,
    pub at: DateTime<Utc>,
    pub sender: String,
}

impl Intake {
    /// Whether this message arrived before. A model copies the id and the
    /// time, so either is enough: by id whatever the time says, else one from
    /// the same person in the same second.
    pub fn knows(&self, message: &Heard) -> bool {
        self.heard.iter().any(|heard| {
            heard.id == message.id
                || (heard.sender == message.sender
                    && heard.at.timestamp() == message.at.timestamp())
        })
    }
}

impl DispatchNotes {
    /// Whether this entry must stay away from every agent and model.
    pub fn withheld(&self, entry: Uuid) -> bool {
        [&self.held, &self.refused, &self.quotes]
            .iter()
            .any(|ids| ids.contains(&entry))
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// How an entry goes to the agent as a message. A late answer names its
    /// question: by now the agent may have asked another one, and an option
    /// such as `/clear` must not run as a command. It stays the user's, so that
    /// an `@path` they typed in it works; the question was the agent's.
    pub fn as_told<'a>(&self, entry: &'a ThreadEntry) -> (ThreadFrom, Cow<'a, str>) {
        match self.answers.iter().find(|(answer, _)| *answer == entry.id) {
            Some((_, question)) => {
                let (question, text) = (defuse(question), entry.in_prompt());
                let text =
                    format!("[Podium] The user's answer to your question \"{question}\": {text}");
                (ThreadFrom::You, text.into())
            }
            None => (entry.from, entry.in_prompt()),
        }
    }

    /// Whether there is something for the agent to do.
    pub fn has_work(&self) -> bool {
        self.owes != Owes::Nothing || self.go_on || !self.unheard.is_empty()
    }
}

/// What a question of Podium's own was about. To the dispatcher, the answer
/// is the first thing the user wrote after it, except for
/// [`Asked::Colleague`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Asked {
    /// Whether the held entries may go on. Decided by [`JobStore::answer`]
    /// to this very question, so a yes only covers what it quotes.
    Colleague {
        question: QuestionId,
        /// The job was finished when they came in.
        finished: bool,
        /// What was open on the job then, to put back afterwards.
        before: Option<Box<(JobQuestion, Option<Asked>)>>,
    },
    /// Which project, with the kind of agent to start for none.
    Project(SubagentKind),
    /// Whether an agent may start there.
    Start(Place),
    /// What to do after a failure, there or before a place was known.
    Failed(Option<Place>),
    /// Whether to bring the agent back.
    Resume,
    /// A prompt in the agent's terminal, with the state the job goes back to.
    Prompt(JobState),
    /// The agent stopped without a result.
    Silent,
}

/// Where a job's agent runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Place {
    /// Found again by its root.
    Project(JobProject),
    /// No project: one of the assistant's sub-agents.
    Office(SubagentKind),
}

/// What a change did, for passing it on to the agent.
#[derive(Debug, Default)]
pub(crate) struct Updated {
    /// The added entry's text as stored, so cleaned and clipped.
    pub text: String,
    /// The question that was open and no longer is.
    pub closed: Option<QuestionId>,
    /// The added entry.
    pub entry: Option<Uuid>,
    /// The answer was about a colleague's held text.
    pub decided: Option<Decision>,
}

/// What the user said about a colleague's held text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    GoOn,
    /// Go on, and trust the colleague who asked from now on.
    Always,
    Ignore,
}

struct Inner {
    path: Option<PathBuf>,
    /// Newest update first.
    jobs: Vec<Job>,
    trusted: Vec<Colleague>,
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
                trusted: Vec::new(),
            }),
            events,
        }
    }

    /// Point the store at its backing file and load whatever is there. A file
    /// that cannot be read is moved to `jobs.json.bad`; if that fails too, the
    /// store stays in memory so the file survives. `false` for such a file.
    pub fn set_path(&self, path: PathBuf) -> bool {
        crate::agent::make_private(&path);
        crate::agent::make_private(&path.with_extension("json.bad"));
        let loaded = load(&path);
        let readable = loaded.is_ok();
        let (path, jobs) = match loaded {
            Ok(jobs) => (Some(path), jobs),
            Err(why) => match std::fs::rename(&path, path.with_extension("json.bad")) {
                Ok(()) => {
                    tracing::warn!("jobs file is unreadable ({why}), kept as jobs.json.bad");
                    (Some(path), Vec::new())
                }
                Err(e) => {
                    tracing::warn!(
                        "jobs file is unreadable ({why}) and could not be moved aside ({e}): \
                         jobs are not saved this run"
                    );
                    (None, Vec::new())
                }
            },
        };
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.path = path;
        inner.jobs = jobs;
        readable
    }

    /// Point every job at its project's id of the moment, by root; no id for
    /// a project that is not in `open`. Memory only: ids are cleared on load.
    pub fn sync_projects(&self, open: &HashMap<String, ProjectId>) {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut changed = false;
        for project in inner
            .jobs
            .iter_mut()
            .filter_map(|j| j.summary.project.as_mut())
        {
            let id = open.get(&project.root).copied();
            changed |= project.id != id;
            project.id = id;
        }
        if changed {
            self.publish(&inner);
        }
    }

    /// See `TodoStore::migrate_legacy_root`.
    pub fn migrate_legacy_root(&self, root: &Path, legacy_root: &Path) {
        let (root, legacy_root) = (root.to_string_lossy(), legacy_root.to_string_lossy());
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut jobs = inner.jobs.clone();
        for project in jobs.iter_mut().filter_map(|j| j.summary.project.as_mut()) {
            if project.root == legacy_root {
                project.root = root.clone().into_owned();
            }
        }
        if jobs != inner.jobs {
            if let Err(e) = self.commit(&mut inner, jobs, Vec::new()) {
                tracing::warn!("moving jobs to their project's new root failed: {e}");
            }
        }
    }

    /// Whether this very question is still open.
    pub fn has_question(&self, id: JobId, question: QuestionId) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner.jobs.iter().any(|j| {
            j.summary.id == id && j.summary.question.as_ref().map(|q| q.id) == Some(question)
        })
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
        project: Option<JobProject>,
        origin: JobOrigin,
        attachments: Vec<String>,
    ) -> CoreResult<JobId> {
        let notes = DispatchNotes::default();
        self.insert(text, None, project, origin, attachments, notes)
    }

    /// [`Self::create`] for a job of the user's own, with the tools they chose
    /// for its agent; `run` for one of a routine, which it is called after.
    pub fn create_with_grant(
        &self,
        text: &str,
        project: Option<JobProject>,
        grant: ToolGrant,
        run: Option<Run>,
    ) -> CoreResult<JobId> {
        grant.check()?;
        let name = run.as_ref().map(|run| run.routine.name.clone());
        let notes = DispatchNotes {
            grant: Some(grant),
            run,
            ..DispatchNotes::default()
        };
        let (named, you) = (name.as_deref(), JobOrigin::You);
        self.insert(text, named, project, you, Vec::new(), notes)
    }

    /// [`Self::create`] for a message from Slack or Teams.
    pub fn create_from_message(
        &self,
        text: &str,
        title: &str,
        origin: JobOrigin,
        intake: Intake,
    ) -> CoreResult<JobId> {
        let notes = DispatchNotes {
            intake,
            ..DispatchNotes::default()
        };
        self.insert(text, Some(title), None, origin, Vec::new(), notes)
    }

    fn insert(
        &self,
        text: &str,
        named: Option<&str>,
        project: Option<JobProject>,
        origin: JobOrigin,
        attachments: Vec<String>,
        notes: DispatchNotes,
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
                name: defuse(&one_line(&visible(&name), MAX_LINE_CHARS)),
                source: one_line(&source, MAX_LINE_CHARS),
                // Addresses to reply to: never clipped.
                conversation: clean(&conversation),
                thread: clean(&thread),
                trusted,
            },
        };
        if from == ThreadFrom::You {
            fits(
                text,
                "shorten it, or drop the long part on the job line as a text file (up to 100 kB)",
            )?;
        }
        let entry = new_entry(from, text)?;
        let held = match origin {
            JobOrigin::Colleague { trusted: false, .. } => vec![entry.id],
            _ => Vec::new(),
        };
        let title_from = |text: &str| match from {
            ThreadFrom::Colleague => defuse(&title(&visible(text))),
            _ => title(text),
        };
        let id = JobId::new();
        let job = Job {
            summary: JobSummary {
                id,
                title: named
                    .map(title_from)
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| title_from(text)),
                state: JobState::Starting,
                origin,
                project,
                agent: None,
                question: None,
                status_line: String::new(),
                attachments: attachments
                    .iter()
                    .map(|name| one_line(name, MAX_LINE_CHARS))
                    .collect(),
                linked: Vec::new(),
                seen: false,
                changes_allowed: false,
                asker_id: Some(notes.intake.asker.clone()).filter(|id| !id.is_empty()),
                outgoing: Vec::new(),
                routine: notes.run.as_ref().map(|run| run.routine.clone()),
                routine_draft: None,
                created_at: entry.at,
                updated_at: entry.at,
            },
            thread: vec![entry.clone()],
            dispatch: DispatchNotes { held, ..notes },
        };
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let open = |job: &&Job| {
            job.summary.origin != JobOrigin::You && job.summary.state != JobState::Done
        };
        if from == ThreadFrom::Colleague
            && inner.jobs.iter().filter(open).count() >= MAX_COLLEAGUE_JOBS
        {
            return Err(CoreError::InvalidInput(format!(
                "there are already {MAX_COLLEAGUE_JOBS} unfinished jobs from colleagues"
            )));
        }
        let mut jobs = inner.jobs.clone();
        jobs.insert(0, job);
        let mut dropped = Vec::new();
        for (runs, most) in [(false, MAX_JOBS), (true, MAX_ROUTINE_JOBS)] {
            let its = |j: &&Job| j.summary.routine.is_some() == runs;
            while jobs.iter().filter(its).count() > most {
                // Not one whose agent is still there: that would have no job.
                let agent = |j: &Job| j.summary.agent.as_ref().and_then(|a| a.process_id);
                let last = |state: JobState| {
                    jobs.iter()
                        .rposition(|j| its(&j) && j.summary.state == state && agent(j).is_none())
                };
                let unseen = || last(JobState::Ready).filter(|_| runs);
                let Some(oldest) = last(JobState::Done).or_else(unseen) else {
                    break;
                };
                dropped.push(jobs.remove(oldest).summary.id);
            }
        }
        self.commit(&mut inner, jobs, vec![(id, entry)])?;
        for dir in dropped.iter().filter_map(|id| files_dir(&inner, *id)) {
            // Most jobs have none.
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(id)
    }

    /// The runs of routines, newest update first, without their threads.
    pub fn runs(&self) -> Vec<(JobSummary, DispatchNotes)> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let runs = inner.jobs.iter().filter(|j| j.summary.routine.is_some());
        runs.map(|j| (j.summary.clone(), j.dispatch.clone()))
            .collect()
    }

    /// Take a run of a routine off the list for good, unless there is something
    /// in its thread besides what it was told to do and Podium's own lines:
    /// then `false`, and it stays.
    pub fn take_run(&self, id: JobId) -> CoreResult<bool> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let job = &inner.jobs[at];
        if job.summary.routine.is_none() {
            return Err(CoreError::InvalidInput(
                "this job is no run of a routine".to_string(),
            ));
        }
        if job.thread[1..].iter().any(|e| e.from != ThreadFrom::Podium) {
            return Ok(false);
        }
        let mut jobs = inner.jobs.clone();
        jobs.remove(at);
        self.commit(&mut inner, jobs, Vec::new())?;
        if let Some(dir) = files_dir(&inner, id) {
            // Most jobs have none.
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(true)
    }

    /// A message from the user. Reopens a finished job, and takes the place
    /// of an answer to a question that was open for them.
    pub fn send(&self, id: JobId, text: &str) -> CoreResult<Updated> {
        let entry = new_entry(ThreadFrom::You, text)?;
        self.update(id, |job| {
            let notice = put_aside(job)?;
            job.dispatch.stopped = false;
            if job.summary.state != JobState::Starting {
                transition(job, JobState::Working)?;
            }
            job.dispatch.unheard.push(entry.id);
            Ok([Some(entry), notice].into_iter().flatten())
        })
    }

    /// The user's answer to `question`. Refused unless that is the open one,
    /// so a double or late click cannot answer twice or answer a newer one.
    ///
    /// The agent gets it as a message, except when a call is `waiting` for it
    /// or when it is the button of a question of Podium's own about the agent.
    pub fn answer(
        &self,
        id: JobId,
        question: QuestionId,
        answer: &str,
        waiting: bool,
    ) -> CoreResult<Updated> {
        let mut entry = new_entry(ThreadFrom::You, answer)?;
        let mut decided = None;
        let updated = self.update(id, |job| {
            let open = job.summary.question.as_ref();
            if !open.is_some_and(|q| q.id == question && q.to == QuestionTo::You) {
                return Err(CoreError::InvalidInput(
                    "this question is no longer open".to_string(),
                ));
            }
            entry.picked = open.is_some_and(|q| q.options.iter().any(|o| o == answer));
            let button = entry.picked && job.dispatch.asked == Some(Asked::Resume);
            // Without an agent, or with a question of Podium's own, there is
            // no question the agent knows.
            if let (Some(asked), Some(_), None) = (open, &job.summary.agent, &job.dispatch.asked) {
                let asked = one_line(&asked.text, MAX_REPEATED_CHARS);
                job.dispatch.answers.push((entry.id, asked));
            }
            let notice;
            (decided, notice) = decide(job, answer)?;
            if decided.is_none() {
                // Clears the question.
                transition(job, JobState::Working)?;
            }
            if decided != Some(Decision::Ignore) {
                job.dispatch.stopped = false;
            }
            // No answer to a question of the agent's that is open again.
            let theirs = decided.is_none() || job.summary.question.is_none();
            if !button && !waiting && theirs && decided != Some(Decision::Ignore) {
                job.dispatch.unheard.push(entry.id);
            }
            Ok([Some(entry), notice].into_iter().flatten())
        })?;
        Ok(Updated { decided, ..updated })
    }

    /// A colleague wrote back; `heard` are the messages it came in. Once the
    /// user allowed changes it is always held: only the user steers an agent
    /// that can do more than read, whoever is trusted. So it is while the user
    /// has the agent stopped, also when something else started it. Before that: from
    /// someone `trusted` it goes on, and so it does from the person the user
    /// started the job for while its agent is at work, not while the user is
    /// asked whether it goes on ([`Asked::Resume`]): that closes a question
    /// that was theirs to answer and puts a finished job back to work.
    /// Otherwise it is held, the user is asked, and there is nothing to pass
    /// on: `None`. `waiting` as for [`Self::answer`].
    ///
    /// Refused while [`MAX_THREAD_ENTRIES`] others still wait for the user or
    /// the agent: those are never dropped, and this one is not marked as
    /// arrived, so a next check brings it again.
    pub fn colleague_reply(
        &self,
        id: JobId,
        text: &str,
        heard: Vec<Heard>,
        trusted: bool,
        agent_runs: bool,
        waiting: bool,
    ) -> CoreResult<Option<Updated>> {
        let entry = new_entry(ThreadFrom::Colleague, text)?;
        let mut hold = false;
        let about = self.about_asker(id);
        let updated = self.update(id, |job| {
            if job.dispatch.held.len() + job.dispatch.unheard.len() >= MAX_THREAD_ENTRIES {
                return Err(CoreError::InvalidInput(
                    "too many messages already wait on this job".to_string(),
                ));
            }
            let intake = &mut job.dispatch.intake;
            // Who writes decides, not whose job it is.
            let another = heard.iter().any(|h| h.sender != intake.asker);
            // The user said yes to nobody here: it ran on trust alone, which
            // is gone when they are not `trusted` now.
            let on_trust = matches!(
                job.summary.origin,
                JobOrigin::Colleague { trusted: true, .. }
            );
            let marks = &mut intake.heard;
            marks.extend(heard);
            marks.drain(..marks.len().saturating_sub(MAX_HEARD));
            let finished = matches!(job.summary.state, JobState::Ready | JobState::Done);
            let at_work = agent_runs && !finished && !resume_is_asked(job);
            let strange = !at_work || another || on_trust || asks_about_held(job);
            hold = job.summary.changes_allowed || job.dispatch.stopped || (!trusted && strange);
            if hold {
                job.dispatch.held.push(entry.id);
                // The question quotes it.
                job.thread.push(entry.clone());
                let question = ask_about_held(job, about)?;
                job.thread.pop();
                return Ok([Some(entry), Some(question)].into_iter().flatten());
            }
            if !waiting {
                job.dispatch.unheard.push(entry.id);
            }
            if finished {
                transition(job, JobState::Working)?;
            }
            job.summary
                .question
                .take_if(|q| q.to == QuestionTo::Colleague);
            if let Some(Asked::Colleague { before, .. }) = &mut job.dispatch.asked {
                before.take_if(|before| before.0.to == QuestionTo::Colleague);
            }
            Ok([Some(entry), None].into_iter().flatten())
        })?;
        Ok((!hold).then_some(updated))
    }

    /// The colleagues the user trusts now; only for [`Self::about_asker`].
    pub fn set_trusted(&self, trusted: Vec<Colleague>) {
        self.inner.lock().expect(LOCK_POISONED).trusted = trusted;
    }

    fn about_asker(&self, id: JobId) -> AboutAsker {
        let trusted = {
            let inner = self.inner.lock().expect(LOCK_POISONED);
            let job = inner.jobs.iter().find(|j| j.summary.id == id);
            job.is_some_and(|job| match &job.summary.origin {
                JobOrigin::Colleague { source, .. } => {
                    trust::find(&inner.trusted, source, &job.dispatch.intake.asker).is_some()
                }
                JobOrigin::You => false,
            })
        };
        AboutAsker {
            namesake: self.namesake(id),
            trusted,
        }
    }

    /// What the user has to know about the name of who asked for this job:
    /// anyone can take a colleague's.
    fn namesake(&self, id: JobId) -> Option<&'static str> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let asker = |job: &Job| match &job.summary.origin {
            JobOrigin::Colleague { name, source, .. } => Some((
                trust::name_key(name),
                source.to_lowercase(),
                job.dispatch.intake.asker.clone(),
            )),
            JobOrigin::You => None,
        };
        let job = inner.jobs.iter().find(|j| j.summary.id == id)?;
        let (name, source, person) = asker(job)?;
        let another = |other: (String, String, String)| {
            other.0 == name && (other.1, other.2) != (source.clone(), person.clone())
        };
        let trusted = |c: &Colleague| {
            another((
                trust::name_key(&c.name),
                c.source.to_lowercase(),
                c.id.clone(),
            ))
        };
        if inner.trusted.iter().any(trusted) {
            return Some(
                "Mind the name: on your trusted list is another account with the same name.",
            );
        }
        inner
            .jobs
            .iter()
            .filter_map(asker)
            .any(another)
            .then_some("Mind the name: another account with the same name wrote to you before.")
    }

    /// Ask the user whether the held entries may go on.
    pub fn ask_about_held(&self, id: JobId) -> CoreResult<()> {
        let about = self.about_asker(id);
        self.update(id, |job| ask_about_held(job, about).map(Some))
            .map(|_| ())
    }

    /// The user lets the agent of a colleague's job change things from now on.
    /// It hears that as a message, which takes the place of an answer to its
    /// question; the question about a colleague's held text stays. What a
    /// colleague wrote that it did not get yet waits for the user, too: it was
    /// let in for an agent that only reads.
    pub fn allow_changes(&self, id: JobId) -> CoreResult<Updated> {
        let entry = new_entry(ThreadFrom::Podium, CHANGES_ALLOWED)?;
        let about = self.about_asker(id);
        self.update(id, |job| {
            if job.summary.origin == JobOrigin::You || job.summary.agent.is_none() {
                return Err(CoreError::InvalidInput(
                    "there is no agent of a colleague's job to allow this".to_string(),
                ));
            }
            // A double click.
            if job.summary.changes_allowed {
                return Ok(vec![]);
            }
            job.summary.changes_allowed = true;
            job.dispatch.stopped = false;
            if job.summary.project.is_none() {
                job.dispatch.office = Some(SubagentKind::Full);
            }
            close_terminal(job);
            if asks_about_held(job) {
                if let Some(Asked::Colleague {
                    finished, before, ..
                }) = &mut job.dispatch.asked
                {
                    *finished = false;
                    before.take_if(|before| before.0.to == QuestionTo::You);
                }
            } else {
                transition(job, JobState::Working)?;
                job.dispatch.asked = None;
            }
            let undelivered = hold_unheard(job);
            job.dispatch.unheard.push(entry.id);
            let mut entries = vec![entry];
            if undelivered {
                entries.push(ask_about_held(job, about)?);
            }
            Ok(entries)
        })
    }

    /// The trust that a job started on is gone before its agent started: all
    /// of what colleagues wrote there waits for the user after all.
    pub fn hold_request(&self, id: JobId) -> CoreResult<()> {
        let about = self.about_asker(id);
        self.update(id, |job| {
            if let JobOrigin::Colleague { trusted, .. } = &mut job.summary.origin {
                *trusted = false;
            }
            job.dispatch.held = job
                .thread
                .iter()
                .filter(|e| e.from == ThreadFrom::Colleague)
                .map(|e| e.id)
                .filter(|id| !job.dispatch.refused.contains(id))
                .collect();
            let DispatchNotes { held, unheard, .. } = &mut job.dispatch;
            unheard.retain(|id| !held.contains(id));
            ask_about_held(job, about).map(Some)
        })
        .map(|_| ())
    }

    /// Finish a job nobody has to work on or look at any more.
    pub fn close(&self, id: JobId, why: &str, note: impl FnOnce(&mut Intake)) -> CoreResult<()> {
        let entry = new_entry(ThreadFrom::Podium, why)?;
        self.update(id, |job| {
            close(job)?;
            note(&mut job.dispatch.intake);
            Ok(Some(entry))
        })
        .map(|_| ())
    }

    /// The jobs that came in from Slack or Teams, newest update first.
    pub fn intake_jobs(&self) -> Vec<(JobSummary, Intake)> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner
            .jobs
            .iter()
            .filter(|job| !job.dispatch.intake.heard.is_empty())
            .map(|job| (job.summary.clone(), job.dispatch.intake.clone()))
            .collect()
    }

    /// The user looked at the job. Not an update: it keeps its place in the
    /// list.
    pub fn seen(&self, id: JobId) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let mut jobs = inner.jobs.clone();
        let job = &mut jobs[at];
        if job.summary.state == JobState::Ready {
            transition(job, JobState::Done)?;
        }
        job.summary.seen = true;
        if jobs[at] == inner.jobs[at] {
            return Ok(());
        }
        self.commit(&mut inner, jobs, Vec::new())
    }

    /// Link the jobs in each pair to each other and nothing else. Not an
    /// update either.
    pub fn set_links(&self, pairs: &[(JobId, JobId)]) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut jobs = inner.jobs.clone();
        for job in jobs.iter_mut().map(|j| &mut j.summary) {
            job.linked = pairs
                .iter()
                .filter_map(|(a, b)| match job.id {
                    id if id == *a => Some(*b),
                    id if id == *b => Some(*a),
                    _ => None,
                })
                .collect();
        }
        if jobs == inner.jobs {
            return Ok(());
        }
        self.commit(&mut inner, jobs, Vec::new())
    }

    pub fn reopen(&self, id: JobId) -> CoreResult<Updated> {
        self.update(id, |job| {
            if !matches!(job.summary.state, JobState::Ready | JobState::Done) {
                return Err(CoreError::InvalidInput(
                    "only a finished job can be reopened".to_string(),
                ));
            }
            transition(job, JobState::Working)?;
            job.dispatch.stopped = false;
            Ok(None)
        })
    }

    /// Put an agent on the job; a `starting` job is `working` from then on.
    pub fn set_agent(&self, id: JobId, agent: JobAgent) -> CoreResult<Updated> {
        self.update(id, |job| {
            if job.summary.state == JobState::Starting {
                transition(job, JobState::Working)?;
            }
            job.summary.agent = Some(JobAgent {
                name: one_line(&agent.name, MAX_LINE_CHARS),
                ..agent
            });
            Ok(None)
        })
    }

    pub fn add_entry(&self, id: JobId, from: ThreadFrom, text: &str) -> CoreResult<Updated> {
        let entry = new_entry(from, text)?;
        self.update(id, |_| Ok(Some(entry)))
    }

    pub fn set_status_line(&self, id: JobId, line: &str) -> CoreResult<Updated> {
        self.update(id, |job| {
            job.summary.status_line = one_line(line, MAX_LINE_CHARS);
            Ok(None)
        })
    }

    /// A change of the dispatcher's own, to anything but the state, the agent,
    /// the question and the thread. Text it sets goes through [`one_line`].
    pub fn edit(&self, id: JobId, change: impl FnOnce(&mut Job)) -> CoreResult<()> {
        self.update(id, |job| {
            change(job);
            Ok(None)
        })
        .map(|_| ())
    }

    /// Where the files that came with a job are kept, beside the jobs file;
    /// `None` when jobs are only in memory.
    pub fn files_dir(&self, id: JobId) -> Option<PathBuf> {
        files_dir(&self.inner.lock().expect(LOCK_POISONED), id)
    }

    /// The agent's question, replacing the one that was open. It adds its
    /// text to the thread. Only one for the user makes the job wait. One about a
    /// colleague's held text stays open: this one comes after it.
    pub fn ask(
        &self,
        id: JobId,
        text: &str,
        options: &[String],
        recommended: Option<usize>,
        to: QuestionTo,
    ) -> CoreResult<(QuestionId, Updated)> {
        // An agent's is refused; Podium's own come by `ask_about` and are cut.
        if clean(text).chars().count() > MAX_QUESTION_CHARS
            || options
                .iter()
                .any(|o| one_line(o, usize::MAX).chars().count() > MAX_OPTION_CHARS)
        {
            return Err(CoreError::InvalidInput(format!(
                "a question is at most {MAX_QUESTION_CHARS} characters and an option at most \
                 {MAX_OPTION_CHARS}: shorten it, or put the long part in a file or a scratchpad \
                 and name that"
            )));
        }
        self.ask_about(id, text, options, recommended, to, None)
    }

    /// [`Self::ask`], for a question of Podium's own when `asked` says what
    /// it is about.
    pub fn ask_about(
        &self,
        id: JobId,
        text: &str,
        options: &[String],
        recommended: Option<usize>,
        to: QuestionTo,
        asked: Option<Asked>,
    ) -> CoreResult<(QuestionId, Updated)> {
        let (question, mut entry) = new_question(text, options, recommended, to)?;
        if asked == Some(Asked::Resume) {
            entry.from = ThreadFrom::Podium;
        }
        let question_id = question.id;
        let mut lines = vec![question.text.clone()];
        lines.extend(question.options.iter().map(|o| format!("- {o}")));
        let about = self.about_asker(id);
        let updated = self.update(id, |job| {
            let held_first = asks_about_held(job);
            // The dispatcher asks its own again once that is decided.
            if asked.is_some() && job.summary.agent.is_none() && !job.dispatch.held.is_empty() {
                return match held_first {
                    true => Ok(None),
                    false => ask_about_held(job, about).map(Some),
                };
            }
            if asked.is_some() {
                job.summary.status_line.clear();
            } else {
                job.dispatch.owes = Owes::Nothing;
                job.dispatch.go_on = false;
            }
            match &mut job.dispatch.asked {
                Some(Asked::Colleague {
                    finished, before, ..
                }) if held_first => {
                    *finished = false;
                    *before = Some(Box::new((question, asked)));
                }
                _ => {
                    let state = match to {
                        QuestionTo::You => JobState::NeedsYou,
                        QuestionTo::Colleague => JobState::Working,
                    };
                    transition(job, state)?;
                    job.summary.question = Some(question);
                    job.dispatch.asked = asked;
                }
            }
            if let (QuestionTo::Colleague, JobOrigin::Colleague { source, .. }) =
                (to, &job.summary.origin)
            {
                let text = harmless(source, &lines.join("\n"));
                job.summary.outgoing.push(Outgoing {
                    question: Some(question_id),
                    entry: Some(entry.id),
                    ..Outgoing::new(OutgoingKind::Question, text)
                });
            }
            Ok(Some(entry))
        })?;
        Ok((question_id, updated))
    }

    /// The agent proposes something with a routine, in the place of its open
    /// question and of what it proposed before.
    pub fn propose(&self, id: JobId, draft: RoutineDraft) -> CoreResult<Updated> {
        self.update(id, |job| {
            if !job.may_draft() {
                return Err(CoreError::InvalidInput(
                    "on this job no routine can be proposed".to_string(),
                ));
            }
            transition(job, JobState::NeedsYou)?;
            job.summary.question = None;
            job.dispatch.asked = None;
            job.dispatch.owes = Owes::Nothing;
            job.dispatch.go_on = false;
            job.summary.routine_draft = Some(draft);
            Ok(None)
        })
    }

    /// The user decided about this very draft: the job is finished, with
    /// `line` and a link to the routine `about`, if there is one. `store` writes
    /// down what they had done, and nothing changes here when it fails.
    pub fn decide_draft(
        &self,
        id: JobId,
        draft: RoutineId,
        line: &str,
        about: Option<JobRoutine>,
        store: impl FnOnce() -> CoreResult<()>,
    ) -> CoreResult<()> {
        let mut entry = new_entry(ThreadFrom::Podium, line)?;
        entry.routine = about;
        self.update(id, |job| {
            open_draft(&job.summary, draft)?;
            store()?;
            close(job)?;
            Ok(Some(entry))
        })
        .map(|_| ())
    }

    /// Have the job say that its agent waits in its terminal ([`Asked::Prompt`]
    /// or [`Asked::Silent`]). Never in the place of another question, and
    /// `Silent` only when the agent still stands nudged.
    pub fn ask_in_terminal(&self, id: JobId, text: &str, silent: bool) -> CoreResult<()> {
        let question = JobQuestion {
            id: QuestionId::new(),
            text: one_line(text, MAX_LINE_CHARS),
            options: Vec::new(),
            recommended: None,
            to: QuestionTo::You,
            terminal: true,
            quotes: false,
            at: Utc::now(),
        };
        self.update(id, |job| {
            let state = job.summary.state;
            let nudged = state == JobState::Working && job.dispatch.owes == Owes::Nudged;
            let waits = job.summary.question.is_some() || job.summary.routine_draft.is_some();
            if waits || (silent && !nudged) {
                return Ok(None);
            }
            transition(job, JobState::NeedsYou)?;
            job.summary.question = Some(question);
            job.dispatch.asked = Some(match silent {
                true => Asked::Silent,
                false => Asked::Prompt(state),
            });
            if silent {
                job.dispatch.owes = Owes::Nothing;
            }
            Ok(None)
        })
        .map(|_| ())
    }

    /// The agent no longer waits in its terminal.
    pub fn close_terminal(&self, id: JobId) -> CoreResult<()> {
        self.update(id, |job| {
            close_terminal(job);
            Ok(None)
        })
        .map(|_| ())
    }

    /// Whether to tell the agent that it ended its turn without a result or a
    /// question. Yes only once per message it got.
    pub fn nudge(&self, id: JobId) -> bool {
        let mut nudge = false;
        self.amend(|job| {
            if job.summary.id == id
                && job.summary.state == JobState::Working
                && job.summary.question.is_none()
                && job.dispatch.owes == Owes::Result
            {
                job.dispatch.owes = Owes::Nudged;
                nudge = true;
            }
        });
        nudge
    }

    /// Whether `about` still has to go to the agent. Nothing while the user is
    /// asked whether it goes on: whatever it is told would have it do so.
    pub fn wants(&self, about: &About) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let job = |id: &JobId| inner.jobs.iter().find(|j| j.summary.id == *id);
        let goes_on = |id: &JobId| job(id).filter(|j| !j.dispatch.stopped && !resume_is_asked(j));
        match about {
            About::Nothing => true,
            About::Entry(id, entry) => goes_on(id).is_some_and(|j| {
                j.dispatch.unheard.contains(entry) && !j.dispatch.withheld(*entry)
            }),
            About::GoOn(id) => {
                goes_on(id).is_some_and(|j| at_work(&j.summary, &j.dispatch) && j.dispatch.go_on)
            }
            About::Nudge(id) => job(id).is_some_and(|j| {
                j.summary.state == JobState::Working
                    && j.summary.question.is_none()
                    && j.dispatch.owes == Owes::Nudged
            }),
        }
    }

    /// The agent has to get this entry as a message after all.
    pub fn unheard(&self, id: JobId, entry: Uuid) {
        self.amend(|job| {
            if job.summary.id == id {
                job.dispatch.unheard.push(entry);
            }
        });
    }

    /// The agent got it.
    pub fn heard(&self, about: &About) {
        let (About::Entry(id, _) | About::GoOn(id)) = about else {
            return;
        };
        self.amend(|job| {
            if job.summary.id != *id {
                return;
            }
            job.dispatch.owes = Owes::Result;
            let About::Entry(_, entry) = about else {
                job.dispatch.go_on = false;
                return;
            };
            job.dispatch.unheard.retain(|e| e != entry);
            // Its result came between the user's message and this moment.
            let users = |e: &ThreadEntry| e.id == *entry && e.from == ThreadFrom::You;
            if matches!(job.summary.state, JobState::Ready | JobState::Done)
                && job.thread.iter().any(users)
            {
                job.summary.state = JobState::Working;
            }
        });
    }

    /// Put `agent` on the job, without that counting as news about the job.
    /// `knows`: the thread a new session was started with.
    /// The agent in `process` made itself a worktree.
    pub fn made_worktree(&self, process: ProcessId, path: &Path) {
        self.amend(|job| {
            if job.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process) {
                job.dispatch.worktree = OwnWorktree::Made(path.to_path_buf());
            }
        });
    }

    pub fn link(&self, id: JobId, agent: &JobAgent, knows: &[ThreadEntry]) {
        self.amend(|job| {
            if job.summary.id != id {
                return;
            }
            if matches!(job.dispatch.asked, Some(Asked::Prompt(_))) {
                close_terminal(job);
            }
            set_agent(&mut job.summary, agent);
            if job.summary.status_line == STOPPED {
                job.summary.status_line.clear();
            }
            if !knows.is_empty() {
                let at_work = at_work(&job.summary, &job.dispatch);
                let notes = &mut job.dispatch;
                if at_work || notes.has_work() {
                    notes.owes = Owes::Result;
                }
                notes.go_on = false;
                notes.unheard.retain(|e| !knows.iter().any(|k| k.id == *e));
            }
        });
    }

    /// Follow the agents in `running`, by process: their name, colour and
    /// session. One that is not there was removed: its job keeps the rest.
    pub fn follow_agents(&self, running: &HashMap<ProcessId, JobAgent>) {
        self.amend(|job| {
            let Some(process) = job.summary.agent.as_ref().and_then(|a| a.process_id) else {
                return;
            };
            match running.get(&process) {
                Some(agent) => set_agent(&mut job.summary, agent),
                None => gone(job),
            }
        });
    }

    /// The agent in `process` was removed; `last` is what it was then.
    pub fn agent_removed(&self, process: ProcessId, last: &JobAgent) {
        self.amend(|job| {
            if job.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process) {
                set_agent(&mut job.summary, last);
                gone(job);
            }
        });
    }

    /// The agent stopped because it was asked to, by the user or by Podium.
    pub fn agent_stopped(&self, id: JobId) {
        self.amend(|job| {
            if job.summary.id == id {
                stopped(job);
            }
        });
    }

    /// Whether the user has the agent of this job stopped.
    pub fn is_stopped(&self, id: JobId) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let mut jobs = inner.jobs.iter();
        jobs.any(|j| j.summary.id == id && j.dispatch.stopped)
    }

    /// The user stops the agent in `process`, takes it away or closes its
    /// project. `starting`: the job it was just started for and that does not
    /// have it yet. Not when Podium does that itself, and not with a result
    /// there: that is tidying up, unless a message still has to get to it.
    pub fn user_stopped(&self, process: ProcessId, starting: Option<JobId>) {
        self.amend(|job| {
            let its = job.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process);
            if its || starting == Some(job.summary.id) {
                let finished = matches!(job.summary.state, JobState::Ready | JobState::Done);
                job.dispatch.stopped |= !finished || !job.dispatch.unheard.is_empty();
            }
        });
    }

    /// The user starts the agent in `process` again, or a turn in its terminal:
    /// from here on it is as if they never stopped it. Not when Podium or
    /// another agent starts it. The job, if they had stopped it.
    pub fn user_started(&self, process: ProcessId) -> Option<JobId> {
        let mut again = None;
        self.amend(|job| {
            if job.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process)
                && std::mem::take(&mut job.dispatch.stopped)
            {
                again = Some(job.summary.id);
            }
        });
        again
    }

    /// Whether the user is asked if the agent in `process` goes on.
    pub fn waits_to_go_on(&self, process: ProcessId) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let its = |j: &&Job| j.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process);
        inner.jobs.iter().find(its).is_some_and(resume_is_asked)
    }

    /// The agent runs in `process` and is going on, so whether it may
    /// ([`Asked::Resume`]) is no question any more, also when that waits behind
    /// one about a colleague's text. The job, if that was asked.
    pub fn goes_on(&self, process: ProcessId) -> Option<JobId> {
        let mut asked = None;
        self.amend(|job| {
            if job.summary.agent.as_ref().and_then(|a| a.process_id) != Some(process) {
                return;
            }
            if !resume_is_asked(job) {
                return;
            }
            asked = Some(job.summary.id);
            if let Some(Asked::Colleague { before, .. }) = &mut job.dispatch.asked {
                *before = None;
                return;
            }
            job.dispatch.asked = None;
            job.summary.question = None;
            job.summary.state = JobState::Working;
        });
        asked
    }

    /// The agent runs, whoever started it: it goes on with what [`stopped`]
    /// took off the job. One that finished never had that taken off.
    pub fn runs_again(&self, id: JobId) {
        self.amend(|job| {
            if job.summary.id == id
                && at_work(&job.summary, &job.dispatch)
                && job.summary.status_line == STOPPED
            {
                job.summary.status_line.clear();
                job.dispatch.owes = Owes::Result;
            }
        });
    }

    /// The agent was cut off: it is told to go on if it was at work.
    pub fn cut_off(&self, id: JobId) {
        self.amend(|job| {
            if job.summary.id == id {
                close_terminal(job);
                job.dispatch.go_on |= job.dispatch.owes != Owes::Nothing;
            }
        });
    }

    /// The user starts a turn of their own in the terminal of `process`.
    pub fn user_took_over(&self, process: ProcessId) {
        self.amend(|job| {
            if job.summary.agent.as_ref().and_then(|a| a.process_id) == Some(process) {
                job.dispatch.owes = Owes::Nothing;
                // They told it themselves, instead of with the button.
                if resume_is_asked(job) {
                    job.dispatch.go_on = false;
                }
            }
        });
    }

    /// Every job with an agent, without the threads.
    pub fn with_agent(&self) -> Vec<(JobSummary, DispatchNotes)> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner
            .jobs
            .iter()
            .filter(|j| j.summary.agent.is_some())
            .map(|j| (j.summary.clone(), j.dispatch.clone()))
            .collect()
    }

    /// The job whose agent is on this CLI session.
    pub fn by_session(&self, session: &str) -> Option<JobSummary> {
        let on = |j: &&Job| {
            let agent = j.summary.agent.as_ref();
            agent.and_then(|a| a.session_id.as_deref()) == Some(session)
        };
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner.jobs.iter().find(on).map(|j| j.summary.clone())
    }

    /// The agent's result: the job is ready for the user. `reply` is what the
    /// agent wrote for the colleague who asked; it takes the place of one that
    /// did not go out.
    pub fn finish(&self, id: JobId, result: &str, reply: Option<&str>) -> CoreResult<Updated> {
        let entry = new_entry(ThreadFrom::Agent, result)?;
        let about = self.about_asker(id);
        self.update(id, |job| {
            if let Some(reply) = reply {
                let JobOrigin::Colleague { source, .. } = &job.summary.origin else {
                    return Err(CoreError::InvalidInput(
                        "this job did not come from a colleague; leave `reply` out".to_string(),
                    ));
                };
                let text = outgoing_text(&harmless(source, reply))?;
                let out = &mut job.summary.outgoing;
                out.retain(|o| o.kind != OutgoingKind::Answer || o.is_out());
                out.push(Outgoing::new(OutgoingKind::Answer, text));
            }
            job.dispatch.owes = Owes::Nothing;
            job.dispatch.go_on = false;
            // That still waits for the user, result or not.
            if job.summary.routine_draft.is_some() {
                return Ok([Some(entry), None].into_iter().flatten());
            }
            transition(job, JobState::Ready)?;
            job.summary.question = None;
            // It carried on while a colleague's text waited for the user.
            let waits = job.summary.agent.is_some() && !job.dispatch.held.is_empty();
            let question = waits.then(|| ask_about_held(job, about)).transpose()?;
            Ok([Some(entry), question].into_iter().flatten())
        })
    }

    /// Change what goes out to the colleague on a job, knowing what went before.
    /// Saved before anyone acts on it: a failed write changes nothing. It is
    /// no news about the job.
    pub fn outgoing<T>(
        &self,
        id: JobId,
        change: impl FnOnce(&mut Job, &Before) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let before = Before::of(&inner.jobs, &inner.jobs[at]);
        let mut job = inner.jobs[at].clone();
        let result = change(&mut job, &before)?;
        let out = &mut job.summary.outgoing;
        while out.len() > MAX_OUTGOING {
            let sent = out.iter().position(|o| o.state == OutgoingState::Sent);
            out.remove(sent.unwrap_or(0));
        }
        if job != inner.jobs[at] {
            let mut jobs = inner.jobs.clone();
            jobs[at] = job;
            self.commit(&mut inner, jobs, Vec::new())?;
        }
        Ok(result)
    }

    /// The user is done with a message to the colleague: one that did not go
    /// out never will, and one that may have did. The agent hears that its
    /// question was not asked.
    pub fn settle_outgoing(&self, id: JobId, outgoing: OutgoingId) -> CoreResult<Updated> {
        let entry = new_entry(ThreadFrom::Podium, NOT_ASKED)?;
        self.update(id, |job| {
            let out = &mut job.summary.outgoing;
            let at = out.iter().position(|o| o.id == outgoing);
            let at = at.ok_or_else(gone_outgoing)?;
            if out[at].state == OutgoingState::Unknown {
                out[at].set(OutgoingState::Sent, None);
                return Ok(None);
            }
            if !out[at].is_open() {
                return Err(gone_outgoing());
            }
            let Some(question) = out.remove(at).question else {
                return Ok(None);
            };
            let open = job.summary.question.take_if(|q| q.id == question);
            let aside = match &mut job.dispatch.asked {
                Some(Asked::Colleague { before, .. }) => {
                    before.take_if(|before| before.0.id == question)
                }
                _ => None,
            };
            if open.is_none() && aside.is_none() {
                return Ok(None);
            }
            job.dispatch.owes = Owes::Result;
            job.dispatch.unheard.push(entry.id);
            Ok(Some(entry))
        })
    }

    /// The colleagues' jobs with a question for the user that was asked after
    /// `then`, about which the colleague was not told yet.
    pub fn waiting_for_user(&self, then: DateTime<Utc>) -> Vec<(QuestionId, Job)> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let waits = |job: &Job| {
            let question = job.summary.question.as_ref()?;
            let waits = job.summary.origin != JobOrigin::You
                && question.to == QuestionTo::You
                && question.at > then
                && !job.dispatch.said_it_waits;
            waits.then(|| (question.id, job.clone()))
        };
        inner.jobs.iter().filter_map(waits).collect()
    }

    /// Change what Podium keeps about its agents: no news about a job, so no
    /// new `updatedAt` or place in the list. What happened to an agent stays
    /// true when it cannot be saved, so a failed write only gets a warning.
    fn amend(&self, mut change: impl FnMut(&mut Job)) {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut changed = false;
        for job in &mut inner.jobs {
            // Without the thread, which `change` leaves alone.
            let before = (job.summary.clone(), job.dispatch.clone());
            change(job);
            changed |= before.0 != job.summary || before.1 != job.dispatch;
        }
        if !changed {
            return;
        }
        if let Err(e) = save(inner.path.as_deref(), &inner.jobs) {
            tracing::warn!("saving the jobs failed: {e}");
        }
        self.publish(&inner);
    }

    /// Apply `change` to one job and add the entries it returns. A change that
    /// changes nothing is not written or published.
    fn update<E: IntoIterator<Item = ThreadEntry>>(
        &self,
        id: JobId,
        change: impl FnOnce(&mut Job) -> CoreResult<E>,
    ) -> CoreResult<Updated> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let at = position(&inner, id)?;
        let mut job = inner.jobs[at].clone();
        let entries: Vec<ThreadEntry> = change(&mut job)?.into_iter().collect();
        job.thread.extend(entries.iter().cloned());
        trim(&mut job, entries.len());
        let kept = |id: &Uuid| job.thread.iter().any(|entry| entry.id == *id);
        job.dispatch.refused.retain(kept);
        job.dispatch.quotes.retain(kept);
        job.dispatch.answers.retain(|(entry, _)| kept(entry));
        retire_questions(&mut job);
        if job == inner.jobs[at] {
            return Ok(Updated::default());
        }
        let open = |job: &Job| job.summary.question.as_ref().map(|q| q.id);
        let updated = Updated {
            text: entries.first().map(|e| e.text.clone()).unwrap_or_default(),
            closed: open(&inner.jobs[at]).filter(|q| open(&job) != Some(*q)),
            entry: entries.first().map(|e| e.id),
            decided: None,
        };
        job.summary.updated_at = Utc::now();
        let mut jobs = inner.jobs.clone();
        jobs.remove(at);
        jobs.insert(0, job);
        let entries = entries.into_iter().map(|e| (id, e)).collect();
        self.commit(&mut inner, jobs, entries)?;
        Ok(updated)
    }

    /// Save `jobs` and only then make them the list and publish them: a
    /// failed write leaves memory matching the file, and nothing published.
    // shortcut: every change rewrites the whole file, split the threads into
    // a file per job when that gets slow.
    fn commit(
        &self,
        inner: &mut Inner,
        jobs: Vec<Job>,
        entries: Vec<(JobId, ThreadEntry)>,
    ) -> CoreResult<()> {
        save(inner.path.as_deref(), &jobs)?;
        inner.jobs = jobs;
        self.publish(inner);
        for (job_id, entry) in entries {
            self.events
                .publish(PodiumEvent::JobEntryAdded { job_id, entry });
        }
        Ok(())
    }

    fn publish(&self, inner: &Inner) {
        self.events.publish(PodiumEvent::JobsChanged {
            jobs: summaries(&inner.jobs),
        });
    }
}

/// The one place a job changes state. Only a job with a result can be done,
/// and nothing goes back to `starting`; an agent that carries on after its
/// result may ask or finish again. Keeps two things true: a question for the
/// user is open only in `needsYou`, and a new question or result is unseen.
/// A routine that was proposed is off the table with any change: an agent that
/// goes on proposes it again.
///
/// What a question was about goes with it, or it would count for what comes
/// after. Not without an agent: the dispatcher still has to read the answer.
fn transition(job: &mut Job, to: JobState) -> CoreResult<()> {
    use JobState::*;
    let allowed = match job.summary.state {
        Starting => matches!(to, Working | NeedsYou | Ready),
        Working | NeedsYou => matches!(to, Working | NeedsYou | Ready),
        Ready | Done => matches!(to, Working | NeedsYou | Ready | Done),
    };
    if !allowed {
        return Err(CoreError::InvalidInput(format!(
            "a job cannot go from {:?} to {to:?}",
            job.summary.state
        )));
    }
    if to != NeedsYou {
        let closed = job.summary.question.take_if(|q| q.to == QuestionTo::You);
        if closed.is_some() && job.summary.agent.is_some() {
            job.dispatch.asked = None;
        }
    }
    job.summary.routine_draft = None;
    match to {
        NeedsYou | Ready => job.summary.seen = false,
        Done => job.summary.seen = true,
        Starting | Working => {}
    }
    job.summary.state = to;
    Ok(())
}

/// The draft on the job that the user pressed a button of. An old card, or the
/// second click of two, finds another one or none.
pub(crate) fn open_draft(job: &JobSummary, draft: RoutineId) -> CoreResult<&RoutineDraft> {
    let open = job.routine_draft.as_ref().filter(|open| open.id == draft);
    open.ok_or_else(|| CoreError::InvalidInput("this proposal is no longer open".to_string()))
}

/// Something Podium types into an agent's terminal for its job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum About {
    Nothing,
    /// An entry of the thread.
    Entry(JobId, Uuid),
    /// That it was cut off and can go on.
    GoOn(JobId),
    /// That it ended its turn without a result or a question.
    Nudge(JobId),
}

/// What a job says while its agent stands still because it was asked to.
pub(crate) const STOPPED: &str = "The agent is stopped. Write something to go on.";

fn set_agent(job: &mut JobSummary, agent: &JobAgent) {
    job.agent = Some(JobAgent {
        name: one_line(&agent.name, MAX_LINE_CHARS),
        // An agent that cannot be resumed has none.
        ..agent.clone()
    });
}

fn gone(job: &mut Job) {
    if let Some(agent) = &mut job.summary.agent {
        agent.process_id = None;
    }
    stopped(job);
}

fn stopped(job: &mut Job) {
    close_terminal(job);
    // A question that is open stays, and so does what follows its answer. One
    // about a colleague's text is not the agent's.
    if at_work(&job.summary, &job.dispatch) {
        job.summary.status_line = STOPPED.to_string();
        job.dispatch.owes = Owes::Nothing;
        job.dispatch.go_on = false;
    }
}

/// Take a question that is answered in the terminal off the job, which goes
/// back to where it was: the one change of state outside [`transition`], since
/// a prompt says nothing about the work.
fn close_terminal(job: &mut Job) {
    if !job.summary.question.as_ref().is_some_and(|q| q.terminal) {
        return;
    }
    job.summary.question = None;
    job.summary.state = match job.dispatch.asked.take() {
        Some(Asked::Prompt(before)) => before,
        _ => JobState::Working,
    };
    job.summary.seen = job.summary.state == JobState::Done;
}

/// Whether [`Asked::Resume`] is open, or put aside for a colleague's text.
fn resume_is_asked(job: &Job) -> bool {
    match &job.dispatch.asked {
        Some(Asked::Colleague { before, .. }) => before
            .as_ref()
            .is_some_and(|before| before.1 == Some(Asked::Resume)),
        asked => *asked == Some(Asked::Resume),
    }
}

/// Whether the job is the agent's to work on: also while the user is asked
/// about a colleague's text, which the agent has nothing to do with.
pub(crate) fn at_work(job: &JobSummary, notes: &DispatchNotes) -> bool {
    match (&notes.asked, &job.question) {
        (
            Some(Asked::Colleague {
                question,
                finished: false,
                before,
            }),
            Some(open),
        ) if *question == open.id => before
            .as_ref()
            .is_none_or(|before| before.0.to == QuestionTo::Colleague),
        _ => job.state == JobState::Working,
    }
}

const NOT_ASKED: &str = "The user did not send your question to the colleague. Go on without an \
     answer to it.";

fn gone_outgoing() -> CoreError {
    CoreError::InvalidInput("this message is already sent or gone".to_string())
}

/// A question to the colleague that nobody waits on any more does not go out
/// any more either. One that was put aside is still waited on.
fn retire_questions(job: &mut Job) {
    let aside = match &job.dispatch.asked {
        Some(Asked::Colleague { before, .. }) => before.as_ref().map(|before| before.0.id),
        _ => None,
    };
    let open = [job.summary.question.as_ref().map(|q| q.id), aside];
    let out = &mut job.summary.outgoing;
    out.retain(|o| o.is_out() || o.question.is_none() || open.contains(&o.question));
}

/// A text for the colleague as it can go out.
pub(crate) fn outgoing_text(text: &str) -> CoreResult<String> {
    let text = clean(text).trim().to_string();
    if text.is_empty() {
        return Err(CoreError::InvalidInput(
            "the text must not be blank".to_string(),
        ));
    }
    // Never clipped: half an answer is another answer.
    if text.chars().count() > MAX_OUTGOING_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "a message to a colleague is at most {MAX_OUTGOING_CHARS} characters: shorten it"
        )));
    }
    Ok(text)
}

/// `text` without the characters nobody can see. In what a colleague wrote they
/// could hide something from the user that the agent does read, in what an agent
/// writes for a colleague a mention, or something it carries off.
pub(crate) fn visible(text: &str) -> String {
    let joiner = |c: char| matches!(c, '\u{200c}' | '\u{200d}');
    let emoji =
        |c: char| matches!(c, '©' | '®' | '\u{203c}'..='\u{3299}' | '\u{1f000}'..='\u{1faff}');
    let mut seen = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let before = seen.chars().next_back().unwrap_or(' ');
        let keycap = matches!(before, '0'..='9' | '#' | '*') && chars.peek() == Some(&'\u{20e3}');
        let keep = match c {
            // They shape the emoji or letter before them. One after the other,
            // or behind anything else, they are only there to hide something.
            '\u{fe0e}' | '\u{fe0f}' => emoji(before) || keycap,
            _ if joiner(c) => !before.is_ascii() && !before.is_whitespace() && !joiner(before),
            '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0d}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}' => false,
            _ => true,
        };
        if keep {
            seen.push(c);
        }
    }
    seen
}

/// Text of an agent's that notifies nobody when it is posted: a mention of a
/// person or a whole channel gets a space in it, and so does a tag for Teams,
/// which may read a message as HTML. Characters nobody sees go ([`visible`]).
/// Done once, when the agent hands it in, so what the user types stays theirs.
fn harmless(source: &str, text: &str) -> String {
    let text = visible(&clean(text));
    let teams = source.eq_ignore_ascii_case("teams");
    let everyone = |rest: &str| {
        let word: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
        ["channel", "here", "everyone", "group", "team", "all"]
            .contains(&word.to_lowercase().as_str())
    };
    let mut safe = String::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        safe.push(c);
        let rest = &text[at + c.len_utf8()..];
        let next = rest.chars().next().unwrap_or(' ');
        let mention = match c {
            '<' if teams => next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'),
            '<' => matches!(next, '!' | '@'),
            '@' => everyone(rest),
            _ => false,
        };
        if mention {
            safe.push(' ');
        }
    }
    safe
}

/// Whether the open question is the one about the held entries.
fn asks_about_held(job: &Job) -> bool {
    match (&job.dispatch.asked, &job.summary.question) {
        (Some(Asked::Colleague { question, .. }), Some(open)) => *question == open.id,
        _ => false,
    }
}

/// Whether the request itself waits for the user's yes. Not when it was a
/// trusted colleague's and somebody else wrote on it.
fn request_is_held(job: &Job) -> bool {
    let request = job.thread.first();
    request.is_some_and(|entry| job.dispatch.held.contains(&entry.id))
}

/// Put the question whether the held entries may go on in place of the one
/// that is open. Always a new question, with everything that is held in it.
/// What the store knows about who asked for a job, for the question about it.
#[derive(Clone, Copy)]
struct AboutAsker {
    /// See [`JobStore::namesake`].
    namesake: Option<&'static str>,
    trusted: bool,
}

/// Hold what colleagues wrote and the agent did not get yet. Whether there was
/// any.
fn hold_unheard(job: &mut Job) -> bool {
    let theirs = |id: &Uuid| {
        let mut thread = job.thread.iter();
        thread.any(|e| e.id == *id && e.from == ThreadFrom::Colleague)
    };
    let (held, unheard): (Vec<_>, Vec<_>) = job.dispatch.unheard.iter().partition(|id| theirs(id));
    job.dispatch.unheard = unheard;
    job.dispatch.held.extend(&held);
    !held.is_empty()
}

fn ask_about_held(job: &mut Job, about: AboutAsker) -> CoreResult<ThreadEntry> {
    // One in the terminal is asked again when it still stands.
    if job.dispatch.asked == Some(Asked::Silent) {
        job.dispatch.owes = Owes::Nudged;
    }
    close_terminal(job);
    let JobOrigin::Colleague { name, source, .. } = job.summary.origin.clone() else {
        return Err(CoreError::InvalidInput(
            "this job did not come from a colleague".to_string(),
        ));
    };
    let again = asks_about_held(job);
    let (finished, before) = match job.dispatch.asked.take() {
        Some(Asked::Colleague {
            finished, before, ..
        }) if again => (finished, before),
        // The dispatcher asks its own questions again when it has to.
        asked => (
            matches!(job.summary.state, JobState::Ready | JobState::Done),
            job.summary
                .question
                .take()
                .filter(|_| job.summary.agent.is_some())
                .map(|question| Box::new((question, asked))),
        ),
    };
    let (ask, options) = if finished || job.summary.agent.is_some() || !request_is_held(job) {
        (
            "wrote again. Go on with it?",
            vec![GO_ON.to_string(), IGNORE.to_string()],
        )
    } else {
        let mut options = vec![START.to_string(), CANCEL.to_string()];
        // Without an id there is nobody to recognise next time.
        if !job.dispatch.intake.asker.is_empty() {
            options.push(always_for(&name));
        }
        ("asks for something. Start an agent on it?", options)
    };
    let who = if job.summary.changes_allowed {
        "On this job the agent can change things. A colleague"
    } else if job.dispatch.stopped {
        "You stopped the agent on this job. A colleague"
    } else if about.trusted && request_is_held(job) {
        "A colleague"
    } else {
        "A colleague who is not on your trusted list"
    };
    let text = format!(
        "{who} {ask}\n\n{}Asked by: {name} ({source})\n{}",
        about
            .namesake
            .map(|note| format!("{note}\n"))
            .unwrap_or_default(),
        quote_held(job)
    );
    let (mut question, mut entry) = new_question(&text, &options, Some(0), QuestionTo::You)?;
    question.quotes = true;
    entry.quotes = true;
    transition(job, JobState::NeedsYou)?;
    if job.summary.agent.is_none() {
        job.summary.status_line.clear();
    }
    job.dispatch.quotes.push(entry.id);
    job.dispatch.asked = Some(Asked::Colleague {
        question: question.id,
        finished,
        before,
    });
    job.summary.question = Some(question);
    Ok(entry)
}

/// The held entries for the question about them. What does not fit is cut in
/// each of them and says so: the newest one must always be there.
fn quote_held(job: &Job) -> String {
    let held: Vec<&str> = held_texts(job);
    let fits = held.iter().map(|text| text.chars().count()).sum::<usize>() <= MAX_QUOTED_CHARS
        && held.len() <= MAX_QUOTED_TEXTS;
    if fits {
        return held.join("\n\n");
    }
    let shown = &held[held.len().saturating_sub(MAX_QUOTED_TEXTS)..];
    let each = MAX_QUOTED_CHARS / shown.len().max(1);
    let mut quoted: Vec<String> = shown
        .iter()
        .map(|text| match text.char_indices().nth(each) {
            Some((end, _)) => format!("{}{MORE}", &text[..end]),
            None => text.to_string(),
        })
        .collect();
    if shown.len() < held.len() {
        quoted.insert(0, MORE.to_string());
    }
    quoted.join("\n\n")
}

fn held_texts(job: &Job) -> Vec<&str> {
    job.thread
        .iter()
        .filter(|entry| job.dispatch.held.contains(&entry.id))
        .map(|entry| entry.text.as_str())
        .collect()
}

/// Act on the answer to the question about the held entries: what the user
/// decided, and a line for the thread. Nothing for any other question. Only
/// the text of a button lets anything through.
fn decide(job: &mut Job, answer: &str) -> CoreResult<(Option<Decision>, Option<ThreadEntry>)> {
    if !asks_about_held(job) {
        return Ok((None, None));
    }
    let said = |buttons: [&str; 2]| {
        buttons
            .iter()
            .any(|b| answer.trim().eq_ignore_ascii_case(b))
    };
    // The third button, as it stands there: nothing else trusts anyone.
    let always = job
        .summary
        .question
        .as_ref()
        .is_some_and(|q| q.options.get(2).is_some_and(|option| option == answer));
    let yes = always || said([START, GO_ON]);
    if !yes && !said([CANCEL, IGNORE]) {
        return Ok((None, put_aside(job)?));
    }
    let (finished, before) = match job.dispatch.asked.take() {
        Some(Asked::Colleague {
            finished, before, ..
        }) => (finished, before),
        _ => (false, None),
    };
    // Without an agent and with the request held, they are what the job is
    // about.
    let started = job.summary.agent.is_some() || !request_is_held(job);
    let decision = if yes {
        let held = std::mem::take(&mut job.dispatch.held);
        job.dispatch.unheard.extend(held);
        match always {
            true => Decision::Always,
            false => Decision::GoOn,
        }
    } else {
        // Starting one after all asks about them again.
        if started {
            let held = std::mem::take(&mut job.dispatch.held);
            job.dispatch.refused.extend(held);
        }
        Decision::Ignore
    };
    transition(job, JobState::Working)?;
    // A yes brings the agent back as well.
    let before = before.filter(|before| !yes || before.1 != Some(Asked::Resume));
    if let Some((question, asked)) = before.map(|before| *before) {
        // A question for the colleague has its answer when that goes on.
        if question.to == QuestionTo::You {
            transition(job, JobState::NeedsYou)?;
        }
        if question.to == QuestionTo::You || !yes {
            job.summary.question = Some(question);
            job.dispatch.asked = asked;
        }
    } else if !yes && (finished || !started) {
        close(job)?;
    }
    let notice = match (yes, started) {
        (true, _) => None,
        (false, true) => Some(new_entry(ThreadFrom::Podium, NOT_PASSED_ON)?),
        (false, false) => Some(new_entry(
            ThreadFrom::Podium,
            "Cancelled: no agent was started.",
        )?),
    };
    Ok((Some(decision), notice))
}

const NOT_PASSED_ON: &str = "What the colleague wrote was not passed on to the agent.";

/// The user wrote something else than an answer about the held entries: that
/// goes to the agent, and they do not. The dispatcher asks again.
fn put_aside(job: &mut Job) -> CoreResult<Option<ThreadEntry>> {
    if !asks_about_held(job) {
        return Ok(None);
    }
    job.dispatch.asked = None;
    if job.summary.agent.is_none() {
        return Ok(None);
    }
    let held = std::mem::take(&mut job.dispatch.held);
    job.dispatch.refused.extend(held);
    new_entry(ThreadFrom::Podium, NOT_PASSED_ON).map(Some)
}

/// Done, without anything for the user to look at.
fn close(job: &mut Job) -> CoreResult<()> {
    transition(job, JobState::Ready)?;
    transition(job, JobState::Done)?;
    job.summary.question = None;
    job.summary.status_line.clear();
    job.dispatch.asked = None;
    Ok(())
}

/// Bring a thread back to its size after `new` entries were added. What a
/// colleague wrote goes first, and what they add cannot push out what the user
/// wrote.
///
/// Whatever the size, these stay: the request, what is new, what still has to
/// get to the user or the agent, and what an open question or draft stands for.
/// [`JobStore::colleague_reply`] keeps that within bounds.
fn trim(job: &mut Job, new: usize) {
    let notes = &job.dispatch;
    let aside = match &notes.asked {
        Some(Asked::Colleague { before, .. }) => before.as_ref().map(|before| &before.0),
        _ => None,
    };
    let open = [job.summary.question.as_ref(), aside];
    let drafts = job.summary.outgoing.iter();
    let drafts: Vec<_> = drafts
        .filter(|o| o.state != OutgoingState::Sent)
        .filter_map(|o| o.entry)
        .collect();
    let stays = |entry: &ThreadEntry| {
        [&notes.held, &notes.unheard, &drafts]
            .iter()
            .any(|ids| ids.contains(&entry.id))
            // Made in one go: see `new_question`.
            || open.iter().flatten().any(|q| q.at == entry.at)
    };
    let thread = &mut job.thread;
    while thread.len() > MAX_THREAD_ENTRIES {
        let added = thread.len().saturating_sub(new).max(1);
        let theirs = thread
            .get(added)
            .is_some_and(|entry| entry.from == ThreadFrom::Colleague);
        let oldest = |may_go: &dyn Fn(ThreadFrom) -> bool| {
            (1..added).find(|at| may_go(thread[*at].from) && !stays(&thread[*at]))
        };
        let at = oldest(&|from| from == ThreadFrom::Colleague)
            .or_else(|| oldest(&|from| !theirs || from != ThreadFrom::You));
        let Some(at) = at else { return };
        thread.remove(at);
    }
}

fn files_dir(inner: &Inner, id: JobId) -> Option<PathBuf> {
    let dir = inner.path.as_deref()?.parent()?;
    Some(dir.join("job-files").join(id.to_string()))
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

/// Refused rather than cut: whoever wrote it would not know what is gone.
fn fits(text: &str, instead: &str) -> CoreResult<()> {
    if text.len() <= MAX_ENTRY_BYTES {
        return Ok(());
    }
    Err(CoreError::InvalidInput(format!(
        "the text is at most {} kB (about {} characters): {instead}",
        MAX_ENTRY_BYTES / 1024,
        MAX_ENTRY_BYTES / 1000 * 1000
    )))
}

/// An entry as stored. What the user typed is kept as is; everyone else's
/// text is cleaned. Too long, the user's and an agent's are refused.
fn new_entry(from: ThreadFrom, text: &str) -> CoreResult<ThreadEntry> {
    let cleaned = match from {
        ThreadFrom::Colleague => visible(&clean(text)),
        _ => clean(text),
    };
    if cleaned.trim().is_empty() {
        return Err(CoreError::InvalidInput(
            "the text must not be blank".to_string(),
        ));
    }
    let mut text = match from {
        ThreadFrom::You => text.to_string(),
        ThreadFrom::Colleague => defuse(&cleaned),
        _ => cleaned,
    };
    match from {
        ThreadFrom::You => fits(
            &text,
            "shorten it, or put the long part in a file and name its path",
        )?,
        ThreadFrom::Agent => fits(
            &text,
            "shorten it, or put the long part in a file or a scratchpad and name that",
        )?,
        _ => {}
    }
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
        picked: false,
        quotes: false,
        routine: None,
    })
}

/// A question as opened, and its thread entry.
fn new_question(
    text: &str,
    options: &[String],
    recommended: Option<usize>,
    to: QuestionTo,
) -> CoreResult<(JobQuestion, ThreadEntry)> {
    let options: Vec<String> = options
        .iter()
        .take(MAX_OPTIONS)
        .map(|o| one_line(o, MAX_OPTION_CHARS))
        .collect();
    if options.iter().any(String::is_empty) {
        return Err(CoreError::InvalidInput(
            "an option must not be blank".to_string(),
        ));
    }
    let text: String = clean(text).chars().take(MAX_QUESTION_CHARS).collect();
    let entry = new_entry(ThreadFrom::Agent, &text)?;
    let question = JobQuestion {
        id: QuestionId::new(),
        recommended: recommended.filter(|i| *i < options.len()),
        text,
        options,
        to,
        terminal: false,
        quotes: false,
        at: entry.at,
    };
    Ok((question, entry))
}

/// Text that Claude Code reads no file for: it takes `@path` anywhere in a
/// prompt as "put this file here", without asking anyone. For everything in a
/// prompt that the user did not type. An
/// invisible space after the `@` stops that. After a letter, digit or `_` it
/// means nothing, so mail addresses stay as they are.
pub(crate) fn defuse(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    let mut before = ' ';
    for c in text.chars() {
        // Already done, when a text comes by twice.
        if before == '@' && c == ZERO_WIDTH_SPACE && safe.ends_with(ZERO_WIDTH_SPACE) {
            continue;
        }
        safe.push(c);
        if c == '@' && !(before.is_ascii_alphanumeric() || before == '_') {
            safe.push(ZERO_WIDTH_SPACE);
        }
        before = c;
    }
    safe
}

const ZERO_WIDTH_SPACE: char = '\u{200b}';

/// First non-empty line of the request.
fn title(text: &str) -> String {
    clean(text)
        .lines()
        .map(|line| one_line(line, MAX_TITLE_CHARS))
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// Drop control characters (escape sequences included) except newline and tab.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// `text` on one line of at most `max` characters.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    clean(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// The jobs in `path`, none when there is no such file, or why it cannot be
/// read, without quoting its contents (serde's own message may).
fn load(path: &Path) -> Result<Vec<Job>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.kind().to_string()),
    };
    let mut jobs: Vec<Job> = serde_json::from_str(&raw)
        .map_err(|e| format!("{:?} error at line {}", e.classify(), e.line()))?;
    for job in &mut jobs {
        // Process and project ids are new every run.
        if let Some(agent) = &mut job.summary.agent {
            agent.process_id = None;
        }
        if let Some(project) = &mut job.summary.project {
            project.id = None;
        }
        // The prompt went with the terminal.
        if matches!(job.dispatch.asked, Some(Asked::Prompt(_))) {
            close_terminal(job);
        }
        // Written before the UI needed to know.
        let asker = Some(job.dispatch.intake.asker.clone());
        job.summary.asker_id = asker.filter(|id| !id.is_empty());
        let quotes = &job.dispatch.quotes;
        for entry in job.thread.iter_mut() {
            entry.quotes |= quotes.contains(&entry.id);
        }
        if asks_about_held(job) {
            job.summary
                .question
                .iter_mut()
                .for_each(|q| q.quotes = true);
        }
        let notes = &mut job.dispatch;
        notes.go_on |= at_work(&job.summary, notes)
            && job.summary.agent.is_some()
            && notes.has_work()
            && !notes.stopped;
        // Between agents at work, of which there are none yet.
        job.summary.linked.clear();
        // The session that was sending it is refused from now on.
        for out in &mut job.summary.outgoing {
            match out.state {
                OutgoingState::Sending => out.set(OutgoingState::Failed, Some(CLOSED_FIRST)),
                OutgoingState::Posting => out.set(OutgoingState::Unknown, None),
                _ => {}
            }
        }
    }
    Ok(jobs)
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
    crate::agent::write_private(&tmp, &json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod colleague_messages;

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

    fn ask(store: &JobStore, id: JobId, to: QuestionTo) -> QuestionId {
        let options = ["Yes".to_string(), "No".to_string()];
        store
            .ask(id, "Merge now?", &options, Some(0), to)
            .unwrap()
            .0
    }

    fn project(root: &str) -> JobProject {
        JobProject {
            id: Some(ProjectId::new()),
            root: root.to_string(),
            name: "Webshop".to_string(),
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
                Some(project("/fake/webshop")),
                colleague("Alice"),
                vec!["screenshot.png".to_string()],
            )
            .unwrap();
        let process = ProcessId::new();
        store.set_agent(id, agent(Some(process))).unwrap();
        ask(&store, id, QuestionTo::You);
        assert_eq!(store.by_process(process), Some(id));
        let mut expected = store.get(id).unwrap();
        expected.summary.agent = Some(agent(None));
        expected.summary.project.as_mut().unwrap().id = None;

        let reopened = JobStore::new(EventBus::new());
        reopened.set_path(file);
        assert_eq!(reopened.get(id).unwrap(), expected);
        assert_eq!(reopened.by_process(process), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file_whatever_was_there() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jobs.json");
        let bad = dir.path().join("jobs.json.bad");
        let mode = |of| std::fs::metadata(of).unwrap().permissions().mode() & 0o777;
        // From an earlier version, and one left by a write that was cut off.
        for (name, text) in [
            ("jobs.json", "[]"),
            ("jobs.json.tmp", "["),
            ("jobs.json.bad", "["),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o644)).unwrap();
        }
        let store = store();
        store.set_path(file.clone());
        assert_eq!((mode(&file), mode(&bad)), (0o600, 0o600));
        create(&store, "Fix the login redirect");
        assert_eq!(mode(&file), 0o600);
        assert_eq!(load(&file).unwrap().len(), 1);
    }

    #[test]
    fn a_dropped_job_takes_its_files_along() {
        let dir = tempfile::tempdir().unwrap();
        let store = store();
        store.set_path(dir.path().join("jobs.json"));
        let id = create(&store, "Old");
        store.finish(id, "Done", None).unwrap();
        store.seen(id).unwrap();
        let files = store.files_dir(id).unwrap();
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("1.png"), "fake").unwrap();
        for _ in 1..MAX_JOBS {
            create(&store, "New");
        }
        assert!(files.exists());
        create(&store, "One too many");
        assert!(store.get(id).is_err());
        assert!(!files.exists());
    }

    #[test]
    fn runs_of_routines_do_not_push_the_users_own_jobs_out() {
        let store = store();
        let run = || {
            let run = Run {
                routine: JobRoutine {
                    id: crate::ids::RoutineId::new(),
                    name: "Questions".to_string(),
                },
                model: crate::routines::RoutineModel::Haiku,
                last: None,
            };
            let made = store.create_with_grant("Look", None, ToolGrant::default(), Some(run));
            made.unwrap()
        };
        let finished = |id: JobId, seen: bool| {
            store.finish(id, "Ready", None).unwrap();
            if seen {
                store.seen(id).unwrap();
            }
            id
        };
        let own = finished(create(&store, "Their own"), true);
        let going_on = run();
        let unseen = finished(run(), false);
        let seen = finished(run(), true);
        for _ in 3..MAX_ROUTINE_JOBS {
            finished(run(), false);
        }
        run();
        assert!(store.get(seen).is_err() && store.get(unseen).is_ok());
        run();
        assert!(store.get(unseen).is_err());
        for _ in 0..MAX_JOBS {
            finished(run(), false);
        }
        assert_eq!(store.runs().len(), MAX_ROUTINE_JOBS);
        assert!(store.get(own).is_ok() && store.get(going_on).is_ok());

        // Nor the other way around.
        for _ in 1..MAX_JOBS {
            create(&store, "Their own");
        }
        assert!(store.get(own).is_ok());
        create(&store, "One too many");
        assert!(store.get(own).is_err());
        assert_eq!(store.runs().len(), MAX_ROUTINE_JOBS);
    }

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = store();
        store.set_path(dir.path().join("jobs.json"));
        assert!(store.list().is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_proposal_waits_for_the_user_and_goes_with_any_other_change() {
        let store = store();
        let draft = || RoutineDraft {
            id: RoutineId::new(),
            action: crate::routines::DraftAction::On,
            routine: None,
            fields: None,
            before: None,
            tools: None,
            why: None,
        };
        let id = create(&store, "Make this a loop");
        let propose = || {
            let draft = draft();
            store.propose(id, draft.clone()).unwrap();
            let job = store.get(id).unwrap();
            assert_eq!(job.summary.state, JobState::NeedsYou);
            assert_eq!(job.summary.routine_draft, Some(draft.clone()));
            assert_eq!(job.dispatch.owes, Owes::Nothing);
            draft.id
        };
        // In the place of a question, whose late answer counts for nothing.
        let ask = |to| store.ask(id, "Which?", &[], None, to).unwrap().0;
        let question = ask(QuestionTo::You);
        propose();
        assert_eq!(store.get(id).unwrap().summary.question, None);
        store.answer(id, question, "A", false).unwrap_err();
        // What the agent says next, a result too, leaves it there.
        store.finish(id, "Proposed it", None).unwrap();
        store.set_status_line(id, "Waiting").unwrap();
        store
            .ask_in_terminal(id, "Wants permission", false)
            .unwrap();
        store.seen(id).unwrap();
        assert!(!store.nudge(id));
        let open = |job: &Job| job.summary.routine_draft.is_some();
        assert!(open(&store.get(id).unwrap()));
        // Another question, or the user's own words, take its place.
        ask(QuestionTo::You);
        assert!(!open(&store.get(id).unwrap()));
        propose();
        store.send(id, "yes").unwrap();
        assert!(!open(&store.get(id).unwrap()));

        // The job is finished once what the user had done is written down.
        let decided = propose();
        let failed = || Err(CoreError::ShuttingDown);
        store
            .decide_draft(id, decided, "Done", None, failed)
            .unwrap_err();
        assert!(open(&store.get(id).unwrap()));
        let not = || panic!("an old card");
        let old = RoutineId::new();
        store.decide_draft(id, old, "Done", None, not).unwrap_err();
        store
            .decide_draft(id, decided, "Done", None, || Ok(()))
            .unwrap();
        let job = store.get(id).unwrap();
        assert_eq!((job.summary.state, open(&job)), (JobState::Done, false));
        store
            .decide_draft(id, decided, "Done", None, not)
            .unwrap_err();

        // Not on a colleague's, whatever the user allowed there.
        let theirs = store.create("Hi", None, colleague("Alice"), vec![]);
        let theirs = theirs.unwrap();
        store
            .edit(theirs, |job| job.summary.changes_allowed = true)
            .unwrap();
        store.propose(theirs, draft()).unwrap_err();
        let grant = ToolGrant::default();
        let run = store.create_with_grant("Look", None, grant, None).unwrap();
        store.propose(run, draft()).unwrap_err();
    }

    #[test]
    fn an_unreadable_file_is_kept_aside_and_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jobs.json");
        let bad = dir.path().join("jobs.json.bad");
        // From a newer version: well-formed, with a state unknown here.
        let origin = JobStore::new(EventBus::new());
        origin.set_path(file.clone());
        create(&origin, "Fix the footer");
        let newer = std::fs::read_to_string(&file)
            .unwrap()
            .replace("starting", "paused");
        for contents in ["[{ not json", newer.as_str()] {
            std::fs::write(&file, contents).unwrap();
            let store = store();
            store.set_path(file.clone());
            assert!(store.list().is_empty());
            create(&store, "Still works");
            assert_eq!(std::fs::read_to_string(&bad).unwrap(), contents);
            let again = JobStore::new(EventBus::new());
            again.set_path(file.clone());
            assert_eq!(again.list().len(), 1, "the new file is a good one");
        }
        let why = load(&bad).unwrap_err();
        assert!(!why.contains("paused"), "quotes the file: {why}");
    }

    #[test]
    fn an_unreadable_file_that_cannot_be_moved_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jobs.json");
        std::fs::write(&file, "[{ not json").unwrap();
        // A directory with something in it cannot be replaced by a file.
        std::fs::create_dir_all(dir.path().join("jobs.json.bad/x")).unwrap();
        let store = store();
        store.set_path(file.clone());
        create(&store, "Kept in memory");
        assert_eq!(store.list().len(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[{ not json");
    }

    #[test]
    fn a_job_follows_its_project_by_root_without_becoming_newer() {
        let store = store();
        let job = |root: &str| {
            store
                .create("x", Some(project(root)), JobOrigin::You, vec![])
                .unwrap()
        };
        let (a, b) = (job("/fake/webshop"), job("/fake/api"));
        store.sync_projects(&HashMap::new());
        let before = store.list();
        assert!(before
            .iter()
            .all(|j| j.project.as_ref().unwrap().id.is_none()));

        let mut events = store.events.subscribe();
        let webshop = ProjectId::new();
        let open = HashMap::from([("/fake/webshop".to_string(), webshop)]);
        store.sync_projects(&open);
        assert!(matches!(
            events.try_recv(),
            Ok(PodiumEvent::JobsChanged { .. })
        ));
        store.sync_projects(&open);
        assert!(events.try_recv().is_err(), "nothing changed");
        let after = store.list();
        assert_eq!(after.iter().map(|j| j.id).collect::<Vec<_>>(), vec![b, a]);
        assert_eq!(after[1].project.as_ref().unwrap().id, Some(webshop));
        assert_eq!(after[1].updated_at, before[1].updated_at);
        assert_eq!(after[0], before[0]);

        store.migrate_legacy_root(Path::new("/fake/api-new"), Path::new("/fake/api"));
        let moved = store.get(b).unwrap().summary.project.unwrap();
        assert_eq!(moved.root, "/fake/api-new");
        assert_eq!(moved.name, "Webshop");
        assert!(events.try_recv().is_ok());
        store.migrate_legacy_root(Path::new("/fake/api-new"), Path::new("/fake/api"));
        assert!(events.try_recv().is_err());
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
        assert!(json.get("project").is_none());
        assert!(json.get("question").is_none());
        ask(&store, id, QuestionTo::You);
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
                store.finish(id, "ready", None).unwrap();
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
    fn a_done_job_whose_agent_is_there_is_not_dropped() {
        let store = store();
        let done = |text| {
            let id = create(&store, text);
            store.finish(id, "ready", None).unwrap();
            store.seen(id).unwrap();
            id
        };
        let there = done("its agent is there, oldest");
        store
            .set_agent(there, agent(Some(ProcessId::new())))
            .unwrap();
        store.seen(there).unwrap();
        assert_eq!(state(&store, there), JobState::Done);
        let gone = done("its agent is gone");
        for _ in 2..=MAX_JOBS {
            create(&store, "New");
        }
        assert!(store.get(there).is_ok());
        assert!(matches!(store.get(gone), Err(CoreError::JobNotFound)));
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
    fn a_colleague_cannot_push_the_user_out_of_a_full_thread() {
        let store = store();
        let id = store
            .create("the request", None, colleague("Alice"), vec![])
            .unwrap();
        store.edit(id, |job| job.dispatch.held.clear()).unwrap();
        let reply = |text: &str| {
            let said = store
                .colleague_reply(id, text, vec![], true, true, false)
                .unwrap();
            let entry = said.and_then(|said| said.entry).unwrap();
            store.heard(&About::Entry(id, entry));
        };
        let mine = |text: &str| {
            let entry = store.send(id, text).unwrap().entry.unwrap();
            store.heard(&About::Entry(id, entry));
        };
        let texts = |from: ThreadFrom| -> Vec<String> {
            let thread = store.get(id).unwrap().thread.into_iter();
            thread.filter(|e| e.from == from).map(|e| e.text).collect()
        };
        reply("theirs 0");
        store.add_entry(id, ThreadFrom::Agent, "step").unwrap();
        for i in 0..MAX_THREAD_ENTRIES - 3 {
            mine(&format!("mine {i}"));
        }
        // Full. Theirs make room for each other, then what is not the user's.
        reply("theirs 1");
        assert_eq!(texts(ThreadFrom::Colleague), ["the request", "theirs 1"]);
        mine("mine too");
        assert_eq!(texts(ThreadFrom::Colleague), ["the request"]);
        reply("theirs 2");
        assert_eq!(texts(ThreadFrom::Agent), [""; 0]);
        // A question about it comes with it, and does not push it out.
        store
            .colleague_reply(id, "theirs 3", vec![], false, false, false)
            .unwrap();
        assert_eq!(texts(ThreadFrom::You).len(), MAX_THREAD_ENTRIES - 2);
        assert_eq!(texts(ThreadFrom::You)[0], "mine 0");
        // Nor is it dropped itself, until the user decided about it.
        assert_eq!(texts(ThreadFrom::Colleague)[1..], ["theirs 3"]);
        let question = store.get(id).unwrap().summary.question.unwrap();
        store.answer(id, question.id, IGNORE, false).unwrap();
        assert_eq!(texts(ThreadFrom::Colleague), ["the request"]);
        assert_eq!(store.get(id).unwrap().thread.len(), MAX_THREAD_ENTRIES);
    }

    #[test]
    fn a_full_thread_keeps_what_nobody_has_seen() {
        let store = store();
        let id = store
            .create("the request", None, colleague("Alice"), vec![])
            .unwrap();
        store.edit(id, |job| job.dispatch.held.clear()).unwrap();
        store.set_agent(id, agent(Some(ProcessId::new()))).unwrap();
        let reply =
            |text: &str, trusted| store.colleague_reply(id, text, vec![], trusted, true, false);
        let busy = || {
            for _ in 0..MAX_THREAD_ENTRIES + 10 {
                store.add_entry(id, ThreadFrom::Agent, "Busy").unwrap();
            }
        };
        let has = |text: &str| {
            let thread = store.get(id).unwrap().thread;
            thread.iter().any(|e| e.text == text)
        };
        store.send(id, "mine").unwrap();
        let to = QuestionTo::Colleague;
        store.ask(id, "Which?", &[], None, to).unwrap();
        reply("on its way", true).unwrap();
        store.ask(id, "Which one?", &[], None, to).unwrap();
        store.user_stopped(
            store.list()[0].agent.as_ref().unwrap().process_id.unwrap(),
            None,
        );
        reply("held", true).unwrap();
        busy();
        let about = store.get(id).unwrap().summary.question.unwrap();
        // The agent's question waits behind the one about what is held.
        for text in [
            "the request",
            "mine",
            "on its way",
            "Which one?",
            "held",
            &about.text,
        ] {
            assert!(has(text), "{text}");
        }
        assert!(!has("Which?"), "answered");
        assert_eq!(store.get(id).unwrap().thread.len(), MAX_THREAD_ENTRIES);

        // Nothing but what waits, up to a limit, and none of it is dropped.
        let mut taken = 0;
        while reply(&format!("more {taken}"), true).is_ok() {
            taken += 1;
        }
        let job = store.get(id).unwrap();
        let waits = job.dispatch.held.len() + job.dispatch.unheard.len();
        assert_eq!(waits, MAX_THREAD_ENTRIES);
        assert!(has("more 0") && !has(&format!("more {taken}")));
        assert!(job.thread.len() < MAX_THREAD_ENTRIES + 10);
        // The user decides, and there is room again.
        store
            .answer(id, job.summary.question.unwrap().id, IGNORE, false)
            .unwrap();
        busy();
        assert_eq!(store.get(id).unwrap().thread.len(), MAX_THREAD_ENTRIES);
        assert!(has("mine") && has("on its way") && !has("held"));
        assert!(reply("again", true).is_ok());
    }

    #[test]
    fn no_more_than_the_limit_of_unfinished_jobs_comes_from_colleagues() {
        let store = store();
        let theirs = || store.create("Hi", None, colleague("Alice"), vec![]);
        let first = theirs().unwrap();
        for _ in 1..MAX_COLLEAGUE_JOBS {
            theirs().unwrap();
        }
        assert!(theirs().is_err());
        assert_eq!(store.list().len(), MAX_COLLEAGUE_JOBS);
        create(&store, "The user's own always fits");
        store.close(first, "Answered", |_| {}).unwrap();
        theirs().unwrap();
    }

    #[test]
    fn what_did_not_reach_the_agent_waits_once_changes_are_allowed() {
        let store = store();
        let id = store
            .create("the request", None, colleague("Alice"), vec![])
            .unwrap();
        store.edit(id, |job| job.dispatch.held.clear()).unwrap();
        store.set_agent(id, agent(Some(ProcessId::new()))).unwrap();
        store
            .colleague_reply(id, "And APPLES", vec![], true, true, false)
            .unwrap()
            .expect("it goes on to the agent");
        store.send(id, "Thanks").unwrap();
        assert_eq!(store.get(id).unwrap().dispatch.unheard.len(), 2);

        store.allow_changes(id).unwrap();
        let job = store.get(id).unwrap();
        let text = |ids: &[Uuid]| -> Vec<String> {
            let thread = job.thread.iter();
            let these = thread.filter(|e| ids.contains(&e.id));
            these.map(|e| e.text.clone()).collect()
        };
        assert_eq!(text(&job.dispatch.held), ["And APPLES"]);
        assert_eq!(text(&job.dispatch.unheard), ["Thanks", CHANGES_ALLOWED]);
        let question = job.summary.question.unwrap();
        assert_eq!(question.options, [GO_ON, IGNORE]);
        assert!(question.text.contains("And APPLES"), "{}", question.text);
    }

    #[test]
    fn nobody_but_the_user_brings_back_an_agent_they_stopped() {
        for waits in [false, true] {
            let store = store();
            let id = store
                .create("the request", None, colleague("Alice"), vec![])
                .unwrap();
            store.edit(id, |job| job.dispatch.held.clear()).unwrap();
            let process = ProcessId::new();
            store.set_agent(id, agent(Some(process))).unwrap();
            if waits {
                store.ask(id, "Which?", &[], None, QuestionTo::You).unwrap();
            }
            let reply = |runs| store.colleague_reply(id, "Go", vec![], true, runs, false);
            // Podium does so too, and that says nothing.
            store.agent_stopped(id);
            assert!(reply(false).unwrap().is_some());
            store.user_stopped(process, None);
            assert!(reply(false).unwrap().is_none());
            let job = store.get(id).unwrap();
            assert_eq!(job.dispatch.held.len(), 1);
            let question = job.summary.question.unwrap();
            assert!(question.text.starts_with("You stopped the agent"));
            store.answer(id, question.id, GO_ON, false).unwrap();
            // The user brought it back: it is theirs to talk to again.
            assert!(reply(true).unwrap().is_some());
        }
    }

    #[test]
    fn a_stop_after_the_result_counts_while_a_message_waits() {
        let store = store();
        let id = store
            .create("the request", None, JobOrigin::You, vec![])
            .unwrap();
        let process = ProcessId::new();
        store.set_agent(id, agent(Some(process))).unwrap();
        store.finish(id, "It works", None).unwrap();
        store.user_stopped(process, None);
        assert!(!store.is_stopped(id), "tidying up");
        // Its result came before it read this.
        let sent = store.send(id, "And the header?").unwrap();
        store.finish(id, "It works", None).unwrap();
        store.user_stopped(process, None);
        assert!(store.is_stopped(id));
        assert!(!store.wants(&About::Entry(id, sent.entry.unwrap())));
    }

    #[test]
    fn an_agent_that_carried_on_owes_nothing_for_its_silence_before() {
        for writes in [true, false] {
            let store = store();
            let id = store
                .create("the request", None, colleague("Alice"), vec![])
                .unwrap();
            store.edit(id, |job| job.dispatch.held.clear()).unwrap();
            store.set_agent(id, agent(Some(ProcessId::new()))).unwrap();
            store
                .edit(id, |job| job.dispatch.owes = Owes::Result)
                .unwrap();
            assert!(store.nudge(id));
            store.ask_in_terminal(id, "It stopped", true).unwrap();
            assert_eq!(store.get(id).unwrap().dispatch.asked, Some(Asked::Silent));
            if writes {
                let sent = store.send(id, "Go on").unwrap();
                store.heard(&About::Entry(id, sent.entry.unwrap()));
            }
            store.finish(id, "It works", None).unwrap();
            store
                .colleague_reply(id, "Thanks", vec![], false, true, false)
                .unwrap();
            let about = store.get(id).unwrap().summary.question.unwrap();
            store.answer(id, about.id, IGNORE, false).unwrap();
            store.reopen(id).unwrap();
            let job = store.get(id).unwrap();
            assert_eq!(job.summary.state, JobState::Working);
            assert_eq!(job.dispatch.owes, Owes::Nothing, "{writes}");
        }
    }

    #[test]
    fn a_question_of_the_agents_waits_behind_one_about_held_text() {
        for (to, answer) in [
            (QuestionTo::You, GO_ON),
            (QuestionTo::You, IGNORE),
            (QuestionTo::Colleague, IGNORE),
        ] {
            let store = store();
            let id = store
                .create("the request", None, colleague("Alice"), vec![])
                .unwrap();
            store.edit(id, |job| job.dispatch.held.clear()).unwrap();
            store.set_agent(id, agent(Some(ProcessId::new()))).unwrap();
            store
                .colleague_reply(id, "And APPLES", vec![], false, false, false)
                .unwrap();
            let about = store.get(id).unwrap().summary.question.unwrap();

            let asked = store.ask(id, "Which?", &[], None, to).unwrap().0;
            assert_eq!(store.get(id).unwrap().summary.question, Some(about.clone()));
            store.answer(id, about.id, answer, false).unwrap();
            let job = store.get(id).unwrap();
            assert_eq!(job.summary.question.as_ref().map(|q| q.id), Some(asked));
            let state = match to {
                QuestionTo::You => JobState::NeedsYou,
                QuestionTo::Colleague => JobState::Working,
            };
            assert_eq!(job.summary.state, state);
            assert!(job.dispatch.held.is_empty());
            assert_eq!(job.dispatch.unheard.len(), usize::from(answer == GO_ON));
        }
    }

    #[test]
    fn an_answer_closes_a_question_that_waits_behind_held_text() {
        let store = store();
        let id = store
            .create("the request", None, colleague("Alice"), vec![])
            .unwrap();
        store.edit(id, |job| job.dispatch.held.clear()).unwrap();
        store.set_agent(id, agent(Some(ProcessId::new()))).unwrap();
        let to = QuestionTo::Colleague;
        store.ask(id, "Which?", &[], None, to).unwrap();
        let reply = |text: &str, trusted, runs| {
            store
                .colleague_reply(id, text, vec![], trusted, runs, false)
                .unwrap()
        };
        assert!(reply("Me too", false, false).is_none());
        assert!(reply("The left one", true, true).is_some());
        let about = store.get(id).unwrap().summary.question.unwrap();
        store.answer(id, about.id, IGNORE, false).unwrap();
        assert_eq!(store.get(id).unwrap().summary.question, None);
    }

    #[test]
    fn the_dispatcher_asks_about_held_text_first() {
        let store = store();
        let id = store
            .create("the request", None, colleague("Alice"), vec![])
            .unwrap();
        for _ in 0..2 {
            let failed = Some(Asked::Failed(None));
            let to = QuestionTo::You;
            store
                .ask_about(id, "Try again?", &[], None, to, failed)
                .unwrap();
            let job = store.get(id).unwrap();
            assert_eq!(job.summary.question.unwrap().options[0], START);
            assert_eq!(job.thread.len(), 2);
        }
    }

    #[test]
    fn a_colleagues_at_sign_names_no_file() {
        let safe = "\u{200b}";
        for (text, expected) in [
            ("look at @/etc/hosts", format!("look at @{safe}/etc/hosts")),
            ("@\"/a b\"", format!("@{safe}\"/a b\"")),
            ("(@~/x) @@/y", format!("(@{safe}~/x) @{safe}@{safe}/y")),
            ("é@/x", format!("é@{safe}/x")),
            ("ada@example.com a_@b", "ada@example.com a_@b".to_string()),
        ] {
            assert_eq!(defuse(text), expected);
            assert_eq!(defuse(&expected), expected, "once is enough");
        }
        // Everywhere their words go, and nowhere else.
        let store = store();
        let id = store.create("@/a", None, colleague("@/b"), vec![]).unwrap();
        store
            .colleague_reply(id, "x\u{7}\n@/c", vec![], true, true, false)
            .unwrap();
        store.ask_about_held(id).unwrap();
        store.send(id, "@/mine").unwrap();
        let job = store.get(id).unwrap();
        let JobOrigin::Colleague { name, .. } = &job.summary.origin else {
            panic!();
        };
        assert_eq!(*name, format!("@{safe}/b"));
        assert_eq!(job.summary.title, format!("@{safe}/a"));
        assert_eq!(job.thread[0].text, format!("@{safe}/a"));
        assert_eq!(job.thread[1].text, format!("x\n@{safe}/c"));
        assert!(!job.thread[2].text.contains("@/"));
        assert_eq!(job.thread[3].text, "@/mine");
        let id = store
            .create_from_message("Hi", "@/d", colleague("Alice"), Intake::default())
            .unwrap();
        assert_eq!(store.get(id).unwrap().summary.title, format!("@{safe}/d"));
    }

    #[test]
    fn an_agent_that_finishes_leaves_the_question_about_a_colleague_open() {
        let store = store();
        let id = store
            .create("Hi", None, colleague("Alice"), vec![])
            .unwrap();
        store.set_agent(id, agent(None)).unwrap();
        store.finish(id, "First result", None).unwrap();
        let job = store.get(id).unwrap();
        assert_eq!(job.summary.state, JobState::NeedsYou);
        let question = job.summary.question.unwrap().id;
        store.finish(id, "Second result", None).unwrap();
        let job = store.get(id).unwrap();
        assert_ne!(job.summary.question.unwrap().id, question);
        assert!(job.thread.iter().any(|e| e.text == "Second result"));
    }

    #[test]
    fn an_entry_is_clipped_on_a_char_boundary() {
        let store = store();
        // Three bytes each, so the cap falls inside one.
        let id = create(&store, "Hi");
        let long = "€".repeat(MAX_ENTRY_BYTES);
        store.add_entry(id, ThreadFrom::Podium, &long).unwrap();
        let text = store.get(id).unwrap().thread.pop().unwrap().text;
        assert_eq!(text, "€".repeat(MAX_ENTRY_BYTES / 3));
    }

    #[test]
    fn a_text_too_long_is_refused_and_changes_nothing() {
        let store = store();
        let most = "x".repeat(MAX_ENTRY_BYTES);
        let long = format!("{most}?");
        let refused = |result: CoreResult<()>, says: &str| {
            let message = result.unwrap_err().to_string();
            assert!(message.contains("at most 16 kB"), "{message}");
            assert!(message.contains(says), "{message}");
        };
        let new = store.create(&long, None, JobOrigin::You, vec![]);
        refused(new.map(|_| ()), "drop the long part on the job line");
        assert!(store.list().is_empty());

        let id = create(&store, &most);
        let question = ask(&store, id, QuestionTo::You);
        let before = store.get(id).unwrap();
        refused(store.send(id, &long).map(|_| ()), "name its path");
        let answer = store.answer(id, question, &long, false);
        refused(answer.map(|_| ()), "name its path");
        refused(store.finish(id, &long, None).map(|_| ()), "scratchpad");
        assert_eq!(store.get(id).unwrap(), before);

        store.answer(id, question, &most, false).unwrap();
        store.send(id, &most).unwrap();
        store.finish(id, &most, None).unwrap();
        assert_eq!(store.get(id).unwrap().thread.pop().unwrap().text, most);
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
        store.finish(id, "do\u{0}ne", None).unwrap();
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
        // Control characters do not count.
        let long = "\u{1b}é".repeat(MAX_QUESTION_CHARS);
        let options = vec!["o".repeat(MAX_OPTION_CHARS); MAX_OPTIONS + 1];
        store
            .ask(id, &long, &options, Some(MAX_OPTIONS), QuestionTo::You)
            .unwrap();
        let q = store.get(id).unwrap().summary.question.unwrap();
        assert_eq!(q.text, "é".repeat(MAX_QUESTION_CHARS));
        assert_eq!(q.options, vec!["o".repeat(MAX_OPTION_CHARS); MAX_OPTIONS]);
        assert_eq!(q.recommended, None, "it pointed at a dropped option");
        assert_eq!(store.get(id).unwrap().thread[1].text, q.text);
        let ask =
            |text: &str, options: &[String]| store.ask(id, text, options, None, QuestionTo::You);
        let before = store.get(id).unwrap();
        assert!(ask(&"é".repeat(MAX_QUESTION_CHARS + 1), &[]).is_err());
        assert!(ask("Which?", &["o".repeat(MAX_OPTION_CHARS + 1)]).is_err());
        assert_eq!(store.get(id).unwrap(), before);
        assert!(ask(" ", &[]).is_err());
        assert!(ask("Which?", &["\n".to_string()]).is_err());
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
        let base = store.get(create(&store, "x")).unwrap();
        for (from, targets) in allowed {
            for to in [Starting, Working, NeedsYou, Ready, Done] {
                let mut job = base.clone();
                job.summary.state = from;
                let result = transition(&mut job, to);
                assert_eq!(result.is_ok(), targets.contains(&to), "{from:?} -> {to:?}");
                assert_eq!(job.summary.state, if result.is_ok() { to } else { from });
            }
        }
    }

    #[test]
    fn each_operation_ends_in_its_state() {
        use JobState::*;
        type Op = fn(&JobStore, JobId) -> CoreResult<()>;
        let to: [(JobState, Op); 5] = [
            (Starting, |_, _| Ok(())),
            (Working, |s, id| s.set_agent(id, agent(None)).map(|_| ())),
            (NeedsYou, |s, id| {
                ask(s, id, QuestionTo::You);
                Ok(())
            }),
            (Ready, |s, id| s.finish(id, "done", None).map(|_| ())),
            (Done, |s, id| {
                s.finish(id, "done", None)?;
                s.seen(id)
            }),
        ];
        // From each state above: what `send`, `answer`, `seen`, `reopen`,
        // `set_agent`, `ask` a colleague and `finish` make of it. `None`: refused.
        let ops: [(&str, Op, [Option<JobState>; 5]); 7] = [
            (
                "send",
                |s, id| s.send(id, "go on").map(|_| ()),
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
                |s, id| {
                    let open = s.get(id)?.summary.question.map(|q| q.id);
                    s.answer(id, open.unwrap_or_default(), "Yes", false)
                        .map(|_| ())
                },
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
                |s, id| s.reopen(id).map(|_| ()),
                [None, None, None, Some(Working), Some(Working)],
            ),
            (
                "set_agent",
                |s, id| s.set_agent(id, agent(None)).map(|_| ()),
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
                |s, id| {
                    ask(s, id, QuestionTo::Colleague);
                    Ok(())
                },
                [Some(Working); 5],
            ),
            (
                "finish",
                |s, id| s.finish(id, "done", None).map(|_| ()),
                [Some(Ready); 5],
            ),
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
    fn only_the_open_question_can_be_answered_and_once() {
        let store = store();
        let id = create(&store, "x");
        let old = ask(&store, id, QuestionTo::You);
        let question = ask(&store, id, QuestionTo::You);
        let refused = |question| {
            matches!(
                store.answer(id, question, "Yes", false),
                Err(CoreError::InvalidInput(_))
            )
        };
        assert!(refused(old));
        store.answer(id, question, "Yes", false).unwrap();
        assert!(refused(question));
        let job = store.get(id).unwrap();
        let thread: Vec<_> = job
            .thread
            .iter()
            .map(|e| (e.from, e.text.as_str()))
            .collect();
        assert_eq!(
            thread,
            vec![
                (ThreadFrom::You, "x"),
                (ThreadFrom::Agent, "Merge now?"),
                (ThreadFrom::Agent, "Merge now?"),
                (ThreadFrom::You, "Yes"),
            ]
        );
        assert_eq!(job.summary.question, None);
    }

    #[test]
    fn a_question_for_a_colleague_is_not_the_user_s_to_answer() {
        let store = store();
        let id = create(&store, "x");
        let question = ask(&store, id, QuestionTo::Colleague);
        assert!(store.answer(id, question, "Yes", false).is_err());
        // A message from the user does not answer it either.
        store.send(id, "any news?").unwrap();
        assert!(store.get(id).unwrap().summary.question.is_some());
        store.finish(id, "done", None).unwrap();
        assert!(store.get(id).unwrap().summary.question.is_none());
    }

    #[test]
    fn a_new_question_or_result_is_unseen() {
        let store = store();
        let id = create(&store, "x");
        let seen = || store.get(id).unwrap().summary.seen;
        store.seen(id).unwrap();
        assert!(seen());
        ask(&store, id, QuestionTo::You);
        assert!(!seen());
        store.seen(id).unwrap();
        store.finish(id, "done", None).unwrap();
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
        let file = dir.path().join("jobs.json");
        store.set_path(file.clone());
        // A directory in the file's place: the rename fails.
        std::fs::create_dir(file).unwrap();
        let mut events = store.events.subscribe();
        assert!(store.create("x", None, JobOrigin::You, vec![]).is_err());
        assert!(store.list().is_empty());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn what_a_colleague_or_agent_hides_in_a_text_is_gone() {
        for (text, seen) in [
            ("a\u{200b}b\u{ad}c\u{202e}d\u{feff}", "abcd"),
            ("x\u{fe00}\u{fe05}\u{fe0f}y", "xy"),
            ("x\u{e0100}\u{e01ef}\u{e0041}y", "xy"),
            ("\u{115f}\u{1160}\u{3164}\u{ffa0}\u{2800}z", "z"),
            (
                "a\u{200d}\u{200c}b é\u{200c}\u{200d}\u{200c}n",
                "ab é\u{200c}n",
            ),
            ("❤\u{fe0f}\u{fe0f}\u{fe01}!", "❤\u{fe0f}!"),
            ("1\u{fe0f}\u{20e3} 1\u{fe0f}2", "1\u{fe0f}\u{20e3} 12"),
            (
                "👩\u{200d}💻 🏳\u{fe0f}\u{200d}🌈 می\u{200c}خواهم Zoë",
                "👩\u{200d}💻 🏳\u{fe0f}\u{200d}🌈 می\u{200c}خواهم Zoë",
            ),
        ] {
            assert_eq!(visible(text), seen, "{text:?}");
            assert_eq!(harmless("Slack", text), seen, "{text:?}");
            let entry = new_entry(ThreadFrom::Colleague, text).unwrap();
            assert_eq!(entry.text, seen, "{text:?}");
        }
        assert!(new_entry(ThreadFrom::Colleague, "\u{3164}\u{fe0f}").is_err());
        // The user's and the agent's own words for the user are theirs.
        assert_eq!(
            new_entry(ThreadFrom::You, "a\u{200b}").unwrap().text,
            "a\u{200b}"
        );
    }

    #[test]
    fn the_question_about_a_request_says_when_the_name_is_someone_elses_too() {
        let store = store();
        let from = |name: &str, asker: &str| {
            let origin = JobOrigin::Colleague {
                name: name.to_string(),
                source: "Slack".to_string(),
                conversation: "C012ABCDEF".to_string(),
                thread: "1700000000.000100".to_string(),
                trusted: false,
            };
            let intake = Intake {
                asker: asker.to_string(),
                ..Intake::default()
            };
            store
                .create_from_message("Check **it**", "Sample", origin, intake)
                .unwrap()
        };
        let asked = |id: JobId| {
            store.ask_about_held(id).unwrap();
            store.get(id).unwrap()
        };
        let first = asked(from("Ada", "U1"));
        let question = first.summary.question.unwrap();
        assert!(
            !question.text.contains("Mind the name"),
            "{}",
            question.text
        );
        assert!(question.quotes && first.thread.last().unwrap().quotes);
        assert!(!first.thread[0].quotes);
        assert_eq!(first.summary.asker_id.as_deref(), Some("U1"));
        // The same person again is no namesake.
        let text = |id| asked(id).summary.question.unwrap().text;
        assert!(!text(from("Ada", "U1")).contains("Mind the name"));
        assert!(text(from("A\u{200b}DA ", "U2")).contains("same name wrote to you before"));
        store.set_trusted(vec![Colleague {
            source: "slack".to_string(),
            id: "U9".to_string(),
            name: "Grace".to_string(),
            conversation: "D9".to_string(),
            auto_answer: false,
        }]);
        assert!(!text(from("Grace", "U9")).contains("Mind the name"));
        assert!(text(from("Ｇrace", "U3")).contains("on your trusted list is another account"));
    }

    #[test]
    fn what_an_agent_writes_notifies_nobody() {
        for (source, text, safe) in [
            ("Slack", "Hi <!channel>, a < b", "Hi < !channel>, a < b"),
            (
                "Slack",
                "<@U012ABCDEF> and <!subteam^S1>",
                "< @U012ABCDEF> and < !subteam^S1>",
            ),
            (
                "Slack",
                "@here @Everyone, mail a@b.example",
                "@ here @ Everyone, mail a@b.example",
            ),
            ("Slack", "@\u{200b}chan\u{2060}nel", "@ channel"),
            (
                "Slack",
                "<https://x.example|page> <b>",
                "<https://x.example|page> <b>",
            ),
            (
                "Teams",
                "<at id=\"0\">Ada</at> 1 <2",
                "< at id=\"0\">Ada< /at> 1 <2",
            ),
            (
                "Teams",
                "Zoë 👩\u{200d}💻 \"quoted\"",
                "Zoë 👩\u{200d}💻 \"quoted\"",
            ),
        ] {
            assert_eq!(harmless(source, text), safe);
        }
    }
}
