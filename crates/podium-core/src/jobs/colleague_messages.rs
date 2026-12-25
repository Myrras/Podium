//! The rule for what a colleague writes on a job: it is always in exactly one
//! of these: held with an open question about it, unheard and on its way to the
//! agent, with the agent, or refused by the user. And two about Podium's own
//! questions: what one was about goes with it, and while the user is asked
//! whether the agent may go on, it is told nothing. Checked after every step of
//! random walks over what can happen to a job.

use std::collections::HashMap;

use super::*;

/// Where a message ended for good; until then the job has to say where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Open { held: bool },
    Delivered,
    Refused,
}

const NEW: Fate = Fate::Open { held: false };

/// The questions, told apart by their text and not by what the job says they
/// are about.
const AGENTS: &str = "Which?";
const DISPATCHERS: &str = "Try again?";
const RESUME: &str = "Go on?";

/// Whether `asked` is what `question` is about.
fn belongs(asked: Option<&Asked>, question: Option<&JobQuestion>, agent: bool) -> bool {
    let is = |text: &str| question.is_some_and(|q| q.text == text);
    match asked {
        None => question.is_none() || is(AGENTS),
        Some(Asked::Resume) => is(RESUME),
        Some(Asked::Prompt(_) | Asked::Silent) => question.is_some_and(|q| q.terminal),
        Some(Asked::Colleague {
            question: about,
            before,
            ..
        }) => {
            question.is_some_and(|q| q.id == *about)
                && before.as_ref().is_none_or(|before| {
                    let (aside, asked) = &**before;
                    !aside.terminal && belongs(asked.as_ref(), Some(aside), agent)
                })
        }
        // The dispatcher reads the answer once the question is gone.
        Some(Asked::Project(_) | Asked::Start(_) | Asked::Failed(_)) => {
            !agent && (question.is_none() || is(DISPATCHERS))
        }
    }
}

/// Whether the user is asked if the agent may go on, now or after something
/// else.
fn asks_to_go_on(job: &Job) -> bool {
    let aside = match &job.dispatch.asked {
        Some(Asked::Colleague { before, .. }) => before.as_ref().map(|before| &before.0),
        _ => None,
    };
    let open = [job.summary.question.as_ref(), aside];
    open.iter().flatten().any(|q| q.text == RESUME)
}

/// One job, with what Podium does around the store.
struct Walk {
    dir: tempfile::TempDir,
    store: JobStore,
    id: JobId,
    /// The agent's process while it runs.
    process: Option<ProcessId>,
    messages: HashMap<Uuid, Fate>,
    written: usize,
    /// The user just wrote something else than yes to a question about them.
    refuses: bool,
    random: u64,
    /// For the panic: how it got there.
    steps: Vec<String>,
}

impl Walk {
    fn new(seed: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = JobStore::new(EventBus::new());
        let origin = JobOrigin::Colleague {
            name: "Ada".to_string(),
            source: "Slack".to_string(),
            conversation: "C1".to_string(),
            thread: "1.1".to_string(),
            trusted: seed.is_multiple_of(2),
        };
        let intake = Intake {
            asker: "U-Ada".to_string(),
            ..Intake::default()
        };
        let id = store
            .create_from_message("the request", "The request", origin, intake)
            .unwrap();
        let request = store.get(id).unwrap().thread[0].id;
        Self {
            dir,
            store,
            id,
            process: None,
            messages: HashMap::from([(request, NEW)]),
            written: 0,
            refuses: false,
            // Never 0, which xorshift does not leave.
            random: seed * 2 + 1,
            steps: Vec::new(),
        }
    }

    fn pick(&mut self, below: usize) -> usize {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        (self.random >> 16) as usize % below
    }

    fn coin(&mut self) -> bool {
        self.pick(2) == 0
    }

    fn job(&self) -> Job {
        self.store.get(self.id).unwrap()
    }

    fn delivered(&mut self, entry: Uuid) {
        if let Some(fate) = self.messages.get_mut(&entry) {
            *fate = Fate::Delivered;
        }
    }

    /// The agent of the job is there, in a new process.
    fn runs(&mut self) {
        let process = ProcessId::new();
        self.process = Some(process);
        let agent = self.job().summary.agent.unwrap();
        let agent = JobAgent {
            process_id: Some(process),
            ..agent
        };
        self.store.link(self.id, &agent, &[]);
        self.store.runs_again(self.id);
    }

    /// Someone wrote or answered: the agent comes back for it.
    fn revive(&mut self) {
        if self.job().summary.agent.is_some() {
            if self.process.is_none() {
                self.runs();
            }
            self.store.goes_on(self.process.unwrap());
        }
    }

    /// What was in the way of `pass_answer_on`: a call took it, or left.
    fn waited(&mut self, entry: Uuid) {
        if self.coin() {
            self.store.heard(&About::Entry(self.id, entry));
            self.delivered(entry);
        } else {
            self.store.unheard(self.id, entry);
        }
    }

    fn colleague_writes(&mut self) {
        let (trusted, asker) = (self.coin(), self.pick(3) > 0);
        let job = self.job();
        let asks = asks_to_go_on(&job);
        let open = job.summary.question;
        let waiting = self.process.is_some()
            && open.is_some_and(|q| q.to == QuestionTo::Colleague)
            && self.coin();
        self.written += 1;
        let text = format!("theirs {};", self.written);
        let heard = Heard {
            id: self.written.to_string(),
            at: Utc::now(),
            sender: if asker { "U-Ada" } else { "U-Eve" }.to_string(),
        };
        let runs = self.process.is_some();
        let said = self
            .store
            .colleague_reply(self.id, &text, vec![heard], trusted, runs, waiting);
        let thread = self.job().thread;
        let entry = thread.iter().find(|e| e.text == text).map(|e| e.id);
        let Ok(said) = said else {
            // Not taken in: the next check of Slack and Teams brings it again.
            assert_eq!(entry, None);
            return;
        };
        let entry = entry.unwrap_or_else(|| panic!("{text} is lost\n{}", self.steps.join("\n")));
        self.messages.insert(entry, NEW);
        if said.is_some() {
            assert!(trusted || !asks, "a stranger has the agent go on");
            if waiting {
                self.waited(entry);
            }
            self.revive();
        }
    }

    fn agent_asks(&mut self) {
        let Some(process) = self.process else {
            return;
        };
        self.store.goes_on(process);
        let to = match self.coin() {
            true => QuestionTo::You,
            false => QuestionTo::Colleague,
        };
        let options = ["Yes".to_string()];
        let asked = self.store.ask(self.id, AGENTS, &options, None, to);
        asked.unwrap();
    }

    fn user_answers(&mut self) {
        let open = self.job().summary.question;
        let Some(open) = open.filter(|q| q.to == QuestionTo::You && !q.terminal) else {
            return;
        };
        let answer = match self.pick(open.options.len() + 1) {
            0 => "Something else".to_string(),
            at => open.options[at - 1].clone(),
        };
        let waiting = self.process.is_some() && self.pick(4) == 0;
        let updated = self
            .store
            .answer(self.id, open.id, &answer, waiting)
            .unwrap();
        self.steps.push(format!("  with {answer}"));
        self.refuses = matches!(updated.decided, None | Some(Decision::Ignore));
        if updated.decided == Some(Decision::Ignore) {
            return;
        }
        if waiting && updated.decided.is_none() {
            self.waited(updated.entry.unwrap());
        }
        self.revive();
    }

    fn user_writes(&mut self) {
        self.store.send(self.id, "Mine").unwrap();
        self.refuses = true;
        self.revive();
    }

    fn user_stops(&mut self) {
        if let Some(process) = self.process.take() {
            self.store.user_stopped(process, None);
            self.store.agent_stopped(self.id);
        }
    }

    fn user_starts(&mut self) {
        if self.job().summary.agent.is_some() && self.process.is_none() {
            self.runs();
            let process = self.process.unwrap();
            self.store.goes_on(process);
            self.store.user_started(process);
            let job = self.job();
            assert_ne!(job.dispatch.asked, Some(Asked::Resume));
            let open = (job.summary.question).is_some_and(|q| q.to == QuestionTo::You);
            assert_eq!(job.summary.state == JobState::NeedsYou, open);
        }
    }

    fn user_types_in_the_terminal(&mut self) {
        if let Some(process) = self.process {
            self.store.user_took_over(process);
            self.store.goes_on(process);
            self.store.user_started(process);
        }
    }

    fn agent_finishes(&mut self) {
        if let Some(process) = self.process {
            self.store.goes_on(process);
            let reply = self.coin().then_some("All done");
            self.store.finish(self.id, "The result", reply).unwrap();
        }
    }

    fn agent_dies(&mut self) {
        if self.process.take().is_some() {
            self.store.cut_off(self.id);
            if self.coin() {
                self.runs();
            }
        }
    }

    fn podium_restarts(&mut self) {
        // Only here: writing the file at every step takes most of the time.
        let file = self.dir.path().join("jobs.json");
        save(Some(&file), &self.store.inner.lock().unwrap().jobs).unwrap();
        self.store = JobStore::new(EventBus::new());
        self.store.inner.lock().unwrap().jobs = load(&file).unwrap();
        self.process = None;
        let Job {
            summary: job,
            dispatch: notes,
            ..
        } = self.job();
        if job.agent.is_some() {
            // Closed for too long to go on unasked.
            if at_work(&job, &notes) && notes.go_on && job.question.is_none() && self.coin() {
                self.dispatcher_asks(Asked::Resume);
            }
            if self.coin() {
                self.runs();
            }
        } else if job.question.is_none()
            && matches!(job.state, JobState::Starting | JobState::Working)
        {
            self.dispatcher_asks(Asked::Failed(None));
        }
    }

    /// The check of Slack and Teams saw their reply.
    fn user_answered_there(&mut self) {
        let job = self.job().summary;
        let over = matches!(job.state, JobState::Ready | JobState::Done);
        if job.agent.is_none() && !over {
            self.store.close(self.id, "Answered", |_| {}).unwrap();
        }
    }

    fn agent_talks(&mut self) {
        for _ in 0..self.pick(80) {
            let said = self.store.add_entry(self.id, ThreadFrom::Agent, "Busy");
            said.unwrap();
        }
    }

    /// The next thing in the agent's queue is typed.
    fn agent_hears(&mut self) {
        let wanted = |entry: &&Uuid| self.store.wants(&About::Entry(self.id, **entry));
        let next = self.job().dispatch.unheard.iter().find(wanted).copied();
        if let (Some(next), Some(_)) = (next, self.process) {
            self.store.heard(&About::Entry(self.id, next));
            self.delivered(next);
        }
    }

    fn user_looks(&mut self) {
        self.store.seen(self.id).unwrap();
        if self.coin() && self.store.reopen(self.id).is_ok() {
            self.revive();
        }
    }

    fn user_allows_changes(&mut self) {
        // The agent of before only read, so another one comes.
        if self.pick(100) == 0 && self.store.allow_changes(self.id).is_ok() {
            self.process = None;
            self.revive();
        }
    }

    fn terminal_asks(&mut self) {
        if self.process.is_some() {
            let silent = self.coin() && self.store.nudge(self.id);
            let asked = self.store.ask_in_terminal(self.id, "Waits", silent);
            asked.unwrap();
            if self.coin() {
                self.store.close_terminal(self.id).unwrap();
            }
        }
    }

    fn agent_cannot_start(&mut self) {
        let job = self.job().summary;
        if job.agent.is_some() && self.process.is_none() && job.question.is_none() {
            self.dispatcher_asks(Asked::Resume);
        }
    }

    fn user_settles_a_message(&mut self) {
        let out = self.job().summary.outgoing.pop();
        if let Some(out) = out {
            let _ = self.store.settle_outgoing(self.id, out.id);
        }
    }

    fn dispatcher_asks(&self, about: Asked) {
        let (options, to) = (["Yes".to_string()], QuestionTo::You);
        let text = match about {
            Asked::Resume => RESUME,
            _ => DISPATCHERS,
        };
        self.store
            .ask_about(self.id, text, &options, Some(0), to, Some(about))
            .unwrap();
    }

    /// A job without an agent is with the dispatcher after everything that is
    /// written on it.
    fn dispatch(&mut self) {
        let job = self.job();
        if job.summary.agent.is_some()
            || job.summary.question.is_some()
            || !matches!(job.summary.state, JobState::Starting | JobState::Working)
        {
            return;
        }
        if !job.dispatch.held.is_empty() {
            return self.store.ask_about_held(self.id).unwrap();
        }
        match self.pick(4) {
            0 if matches!(
                job.summary.origin,
                JobOrigin::Colleague { trusted: true, .. }
            ) =>
            {
                self.steps.push("  the trust is gone".to_string());
                self.store.hold_request(self.id).unwrap();
            }
            1 => self.dispatcher_asks(Asked::Failed(None)),
            _ => {
                // It starts with the thread in its prompt.
                self.steps.push("  an agent starts".to_string());
                for entry in &job.thread {
                    if !job.dispatch.withheld(entry.id) {
                        self.delivered(entry.id);
                    }
                }
                let process = ProcessId::new();
                self.process = Some(process);
                let started = self.store.edit(self.id, |job| {
                    job.dispatch.unheard.clear();
                    job.dispatch.owes = Owes::Result;
                    if job.summary.question.is_none() {
                        job.dispatch.asked = None;
                    }
                });
                started.unwrap();
                let agent = JobAgent {
                    process_id: Some(process),
                    session_id: Some("session-1".to_string()),
                    name: "footer".to_string(),
                    color: None,
                };
                self.store.set_agent(self.id, agent).unwrap();
            }
        }
    }

    fn step(&mut self) {
        type Step = (&'static str, fn(&mut Walk));
        const STEPS: [Step; 24] = [
            ("a colleague writes", Walk::colleague_writes),
            ("a colleague writes", Walk::colleague_writes),
            ("a colleague writes", Walk::colleague_writes),
            ("a colleague writes", Walk::colleague_writes),
            ("the agent asks", Walk::agent_asks),
            ("the agent asks", Walk::agent_asks),
            ("the user answers", Walk::user_answers),
            ("the user answers", Walk::user_answers),
            ("the user answers", Walk::user_answers),
            ("the user writes", Walk::user_writes),
            ("the user stops the agent", Walk::user_stops),
            ("the user starts the agent", Walk::user_starts),
            (
                "the user types in the terminal",
                Walk::user_types_in_the_terminal,
            ),
            ("the agent finishes", Walk::agent_finishes),
            ("the agent dies", Walk::agent_dies),
            ("Podium restarts", Walk::podium_restarts),
            ("the agent talks", Walk::agent_talks),
            ("the agent hears", Walk::agent_hears),
            ("the agent hears", Walk::agent_hears),
            ("the user looks", Walk::user_looks),
            ("the user answered there", Walk::user_answered_there),
            ("the terminal asks", Walk::terminal_asks),
            ("the agent cannot start", Walk::agent_cannot_start),
            ("the user settles a message", Walk::user_settles_a_message),
        ];
        let (name, step) = STEPS[self.pick(STEPS.len())];
        self.steps.push(name.to_string());
        step(self);
        self.user_allows_changes();
        self.dispatch();
        if let Err(why) = self.check() {
            let last = self.steps.len().saturating_sub(25);
            let job = self.job();
            panic!(
                "{why}\nafter:\n{}\nstate {:?}, question {:?}, asked {:?}",
                self.steps[last..].join("\n"),
                job.summary.state,
                job.summary.question,
                job.dispatch.asked
            );
        }
    }

    fn check(&mut self) -> Result<(), String> {
        let refuses = std::mem::take(&mut self.refuses);
        let job = self.job();
        let notes = &job.dispatch;
        let Job {
            summary, thread, ..
        } = &job;
        let agent = summary.agent.is_some();
        if !belongs(notes.asked.as_ref(), summary.question.as_ref(), agent) {
            return Err("what was asked is not what is open".to_string());
        }
        let theirs = |q: &JobQuestion| q.to == QuestionTo::You;
        if (summary.state == JobState::NeedsYou) != summary.question.as_ref().is_some_and(theirs) {
            return Err("the state does not go with the question".to_string());
        }
        let resumes = asks_to_go_on(&job);
        let unheard = notes.unheard.iter().map(|e| About::Entry(self.id, *e));
        let mut told = unheard.chain([About::GoOn(self.id), About::Nudge(self.id)]);
        if resumes && told.any(|about| self.store.wants(&about)) {
            return Err("it is told something before the user has it go on".to_string());
        }
        for (entry, fate) in &mut self.messages {
            let text = thread.iter().find(|e| e.id == *entry).map(|e| &e.text);
            let place = [&notes.held, &notes.unheard, &notes.refused]
                .map(|ids| ids.iter().filter(|id| *id == entry).count());
            let wrong = |what: &str| Err(format!("{text:?} {what}: {place:?}, was {fate:?}"));
            match (*fate, place) {
                (Fate::Open { .. }, [1, 0, 0]) => {
                    // The user cancelled the job, or answered it themselves.
                    let over = summary.agent.is_none() && summary.state == JobState::Done;
                    if text.is_none() || !(asks_about_held(&job) || over) {
                        return wrong("is held without a question");
                    }
                    *fate = Fate::Open { held: true };
                }
                (Fate::Open { .. }, [0, 1, 0]) if text.is_some() => {
                    // Only the user has a stopped agent go on, or one they are
                    // asked about.
                    let waits = notes.stopped || resumes;
                    if self.store.wants(&About::Entry(self.id, *entry)) == waits {
                        return wrong("goes to a stopped agent, or not to one that runs");
                    }
                    *fate = Fate::Open { held: false };
                }
                // The request goes with the start of the agent.
                (Fate::Open { .. }, [0, 0, 0])
                    if summary.agent.is_none() && thread[0].id == *entry => {}
                (Fate::Open { held: true }, [0, 0, 1]) if refuses => *fate = Fate::Refused,
                // And made room in a full thread at once.
                (Fate::Open { held: true }, [0, 0, 0]) if refuses && text.is_none() => {
                    *fate = Fate::Refused;
                }
                // Trimmed off the thread since.
                (Fate::Refused, [0, 0, 0 | 1]) | (Fate::Delivered, [0, 0, 0]) => {}
                _ => return wrong("is not in one place"),
            }
        }
        let held = |e: &&ThreadEntry| notes.held.contains(&e.id);
        if let (Some(newest), true) = (thread.iter().rev().find(held), asks_about_held(&job)) {
            let question = &summary.question.as_ref().unwrap().text;
            if !question.contains(&newest.text) {
                return Err(format!("{:?} is not in the question", newest.text));
            }
        }
        Ok(())
    }
}

#[test]
fn what_a_colleague_writes_is_always_in_one_place() {
    // Of these walks, 6 in 10 find a bug like the two this was written for
    // (4f580cc, 93ca279), 1 in 7 what was asked staying behind, and 5 in 10 a
    // message to an agent that waits for `Go on`. Fewer steps never fill the
    // thread.
    for seed in 0..50 {
        let mut walk = Walk::new(seed);
        for _ in 0..120 {
            walk.step();
        }
    }
}
