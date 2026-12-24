//! The user's rules: one line of text each, on or off, counting everywhere or
//! for one project. They are what used to be the assistant's free-text memory
//! (`assistant-memory.md`), which is turned into rules once and then left
//! alone.
//!
//! One JSON file (`rules.json`) in the app data dir, written atomically.
//! Until [`RuleStore::load`] is called the list is in-memory only. See
//! "Memory" in `docs/architecture/assistant-memory-and-proactivity.md`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::assistant::write_atomically;
use crate::error::{CoreError, CoreResult};
use crate::jobs::JobProject;

const LOCK_POISONED: &str = "rule store lock poisoned";
const RULES_FILE: &str = "rules.json";
/// The free text the rules were made from. Only ever read.
const MEMORY_FILE: &str = "assistant-memory.md";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: Uuid,
    pub text: String,
    pub on: bool,
    /// Where it counts; `None` is everywhere. Matched by `root`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<JobProject>,
    /// Added or changed by the user: the assistant cannot drop it.
    #[serde(default)]
    pub own: bool,
    pub created_at: DateTime<Utc>,
}

impl Rule {
    fn new(text: String, project: Option<JobProject>, own: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            text,
            on: true,
            project,
            own,
            created_at: Utc::now(),
        }
    }

    /// Whether the assistant's memory holds it.
    fn in_memory(&self) -> bool {
        self.on && self.project.is_none()
    }
}

/// The list as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub rules: Vec<Rule>,
    /// A file that could not be read, in words for the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    /// Whether the old memory file has been turned into rules.
    converted: bool,
    rules: Vec<Rule>,
}

#[derive(Default)]
struct Inner {
    path: Option<PathBuf>,
    stored: Stored,
    problem: Option<String>,
}

#[derive(Default)]
pub struct RuleStore {
    inner: Mutex<Inner>,
}

impl RuleStore {
    /// Read `rules.json` in `dir`, and turn an old memory file there into
    /// rules if that was never done.
    pub(crate) fn load(&self, dir: &Path) {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let path = dir.join(RULES_FILE);
        *inner = Inner::default();
        match read(&path) {
            Ok(stored) => {
                inner.stored = stored.unwrap_or_default();
                inner.path = Some(path);
            }
            Err(why) => {
                tracing::warn!("the rules file is unreadable: {why}");
                // Not converted again: rules the user removed would come back.
                inner.stored.converted = true;
                if std::fs::rename(&path, path.with_extension("json.bad")).is_ok() {
                    inner.path = Some(path);
                    // At once: without a file the next start would convert.
                    if let Err(e) = save(&inner.path, &inner.stored) {
                        tracing::warn!("the rules could not be saved: {e}");
                    }
                    inner.problem = Some(
                        "The rules could not be read. The file is kept as rules.json.bad."
                            .to_string(),
                    );
                } else {
                    // Memory only, so the file survives.
                    inner.problem = Some(
                        "The rules could not be read. Changes are not saved until Podium \
                         restarts."
                            .to_string(),
                    );
                }
            }
        }
        if inner.stored.converted {
            return;
        }
        match std::fs::read(dir.join(MEMORY_FILE)) {
            Ok(bytes) => {
                let found = rules_of(&String::from_utf8_lossy(&bytes));
                let rules = found.into_iter().map(|text| Rule::new(text, None, false));
                inner.stored.rules.extend(rules);
                inner.stored.converted = true;
                // Not saved means converted again at the next start.
                if let Err(e) = save(&inner.path, &inner.stored) {
                    tracing::warn!("the rules could not be saved: {e}");
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => inner.stored.converted = true,
            Err(e) => {
                tracing::warn!("the old memory file could not be read: {e}");
                inner.problem = Some(format!(
                    "Your old notes ({MEMORY_FILE}) could not be read. The file is left as it \
                     is, and Podium tries again at the next start."
                ));
            }
        }
    }

    pub fn list(&self) -> Rules {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        Rules {
            rules: inner.stored.rules.clone(),
            problem: inner.problem.clone(),
        }
    }

    /// The rules that are on and count for the project at `root`.
    pub(crate) fn on(&self, root: Option<&str>) -> Vec<Rule> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let counts = |rule: &&Rule| {
            let here = |p: &JobProject| Some(p.root.as_str()) == root;
            rule.on && rule.project.as_ref().is_none_or(here)
        };
        inner.stored.rules.iter().filter(counts).cloned().collect()
    }

    /// A new rule of the user's.
    pub fn add(&self, text: &str, project: Option<JobProject>) -> CoreResult<Rules> {
        let rule = Rule::new(clean(text)?, without_id(project), true);
        self.change(|rules| rules.push(rule))
    }

    /// The user's change to a rule, or the return of a removed one at `at`.
    pub fn put(&self, mut rule: Rule, at: usize) -> CoreResult<Rules> {
        rule.text = clean(&rule.text)?;
        rule.project = without_id(rule.project);
        rule.own = true;
        self.change(|rules| match rules.iter_mut().find(|r| r.id == rule.id) {
            Some(old) => *old = rule,
            None => rules.insert(at.min(rules.len()), rule),
        })
    }

    pub fn remove(&self, id: Uuid) -> CoreResult<Rules> {
        self.change(|rules| rules.retain(|r| r.id != id))
    }

    /// The assistant's memory: the rules that are on everywhere, as a list.
    pub(crate) fn memory(&self) -> String {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let lines = inner.stored.rules.iter().filter(|r| r.in_memory());
        lines
            .map(|r| format!("- {}", r.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Replace that memory with `content`, one rule per line. Rules that are
    /// off or for one project are not part of it and stay; so does the user's
    /// own rule the assistant (`by_user` false) leaves out.
    pub(crate) fn replace_memory(&self, content: &str, by_user: bool) -> CoreResult<()> {
        let lines = rules_of(content);
        self.change(|rules| {
            rules.retain(|r| !r.in_memory() || (r.own && !by_user) || lines.contains(&r.text));
            for text in &lines {
                // One that is off stays off.
                if !rules.iter().any(|r| r.text == *text) {
                    rules.push(Rule::new(text.clone(), None, by_user));
                }
            }
        })
        .map(|_| ())
    }

    /// Apply `edit`; a change that cannot be saved is no change.
    fn change(&self, edit: impl FnOnce(&mut Vec<Rule>)) -> CoreResult<Rules> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let mut next = Stored {
            converted: inner.stored.converted,
            rules: inner.stored.rules.clone(),
        };
        edit(&mut next.rules);
        save(&inner.path, &next)?;
        inner.stored = next;
        Ok(Rules {
            rules: inner.stored.rules.clone(),
            problem: inner.problem.clone(),
        })
    }
}

fn read(path: &Path) -> Result<Option<Stored>, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn save(path: &Option<PathBuf>, stored: &Stored) -> CoreResult<()> {
    let Some(path) = path else {
        return Ok(());
    };
    let json = serde_json::to_string_pretty(stored)
        .map_err(|e| CoreError::InvalidInput(format!("failed to encode the rules: {e}")))?;
    write_atomically(path, json.as_bytes())
}

/// Ids are new each time a project opens: a rule keeps only its root and name.
fn without_id(project: Option<JobProject>) -> Option<JobProject> {
    project.map(|p| JobProject { id: None, ..p })
}

/// A rule is one line.
fn clean(text: &str) -> CoreResult<String> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let text = lines.collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(CoreError::InvalidInput("a rule needs a text".to_string()));
    }
    Ok(text)
}

/// A heading that lines can stand under.
struct Heading {
    level: usize,
    name: String,
    line: String,
    used: bool,
}

/// One rule per line of free text, with the headings and the less indented
/// lines it stands under in front of it. A list marker is left off; anything
/// else is taken literally. Only blank lines are left out: a heading with
/// nothing under it is a rule of its own.
fn rules_of(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut headings: Vec<Heading> = Vec::new();
    // The lines above with their indent, for nested lists.
    let mut above: Vec<(usize, String)> = Vec::new();
    let mut fenced = false;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let indent: usize = raw
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let fence = line.starts_with("```") || line.starts_with("~~~");
        let level = line.len() - line.trim_start_matches('#').len();
        let after = &line[level..];
        let heading = !fenced
            && indent < 4
            && (1..=6).contains(&level)
            && (after.is_empty() || after.starts_with(char::is_whitespace));
        if heading {
            close(&mut headings, level, &mut found);
            above.clear();
            headings.push(Heading {
                level,
                name: after.trim().to_string(),
                line: line.to_string(),
                used: false,
            });
            continue;
        }
        fenced ^= fence;
        let item = if fenced { line } else { unmarked(line) };
        above.retain(|(at, _)| *at < indent);
        let parents = headings.iter().map(|h| h.name.as_str());
        let parents = parents.chain(above.iter().map(|(_, text)| text.as_str()));
        found.push(under(parents, item));
        for heading in &mut headings {
            heading.used = true;
        }
        above.push((indent, item.to_string()));
    }
    close(&mut headings, 1, &mut found);
    found
}

/// End the headings of `level` and deeper.
fn close(headings: &mut Vec<Heading>, level: usize, found: &mut Vec<String>) {
    while headings.last().is_some_and(|h| h.level >= level) {
        let Some(heading) = headings.pop() else { break };
        if !heading.used {
            let parents = headings.iter().map(|h| h.name.as_str());
            found.push(under(parents, &heading.line));
            for parent in headings.iter_mut() {
                parent.used = true;
            }
        }
    }
}

fn under<'a>(parents: impl Iterator<Item = &'a str>, line: &str) -> String {
    let context: Vec<&str> = parents
        .map(|p| p.trim_end_matches(':').trim_end())
        .filter(|p| !p.is_empty())
        .collect();
    if context.is_empty() {
        line.to_string()
    } else {
        format!("{}: {line}", context.join(" › "))
    }
}

/// `line` without its list marker.
fn unmarked(line: &str) -> &str {
    let numbered = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let numbered = (numbered.len() < line.len())
        .then(|| numbered.strip_prefix(". ").or(numbered.strip_prefix(") ")))
        .flatten();
    ["- ", "* ", "+ "]
        .iter()
        .find_map(|marker| line.strip_prefix(marker))
        .or(numbered)
        .map_or(line, str::trim_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(store: &RuleStore) -> Vec<String> {
        store.list().rules.into_iter().map(|r| r.text).collect()
    }

    /// A store loaded on a folder whose memory file holds `memory`.
    fn converted(memory: &[u8]) -> (tempfile::TempDir, RuleStore) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MEMORY_FILE), memory).unwrap();
        let store = RuleStore::default();
        store.load(dir.path());
        (dir, store)
    }

    fn webshop() -> Option<JobProject> {
        Some(JobProject {
            id: None,
            root: "/tmp/webshop".to_string(),
            name: "webshop".to_string(),
        })
    }

    #[test]
    fn every_line_becomes_a_rule_with_what_it_stands_under() {
        let memory = "\u{feff}Answer in English.\r\n\r\n# Work\r\n\r\n- Never push on Fridays\t \r\n\
                      ## Deploys:\r\n1. Tag first\r\n2) Then ship\r\n* Webshop:\r\n  - only mornings\r\n\
                      \t\t- not on holidays\r\n  - ask Sam\r\n+ last\r\n# Empty\r\n## Also empty\r\n\
                      #release is noisy\r\n---\r\n```\r\n# not a heading\r\n- kept as is\r\n```\r\n\
                      ### Trailing\r\n";
        let (_dir, store) = converted(memory.as_bytes());
        assert_eq!(
            texts(&store),
            [
                "Answer in English.",
                "Work: Never push on Fridays",
                "Work › Deploys: Tag first",
                "Work › Deploys: Then ship",
                "Work › Deploys: Webshop:",
                "Work › Deploys › Webshop: only mornings",
                "Work › Deploys › Webshop › only mornings: not on holidays",
                "Work › Deploys › Webshop: ask Sam",
                "Work › Deploys: last",
                "Empty › Also empty: #release is noisy",
                "Empty › Also empty: ---",
                "Empty › Also empty: ```",
                "Empty › Also empty: # not a heading",
                "Empty › Also empty: - kept as is",
                "Empty › Also empty: ```",
                "Empty › Also empty: ### Trailing",
            ]
        );
        let rules = store.list().rules;
        assert!(rules.iter().all(|r| r.on && r.project.is_none() && !r.own));
    }

    #[test]
    fn nothing_is_dropped() {
        assert_eq!(rules_of("# A\n## B\n# C\n"), ["A: ## B", "# C"]);
        assert_eq!(rules_of("# Only"), ["# Only"]);
        assert_eq!(rules_of("-\n- \n1.5 hours\n"), ["-", "-", "1.5 hours"]);
        assert_eq!(rules_of("```\n# x\n- y\n```"), ["```", "# x", "- y", "```"]);
        assert_eq!(rules_of("x\nx"), ["x", "x"]);
        let long = "é".repeat(100_000);
        assert_eq!(rules_of(&long), std::slice::from_ref(&long));
        assert!(rules_of("").is_empty() && rules_of("\r\n \t\r\n").is_empty());
    }

    #[test]
    fn the_old_file_is_read_once_and_never_written() {
        let memory = b"- Short answers\n\xff broken\n";
        let (dir, store) = converted(memory);
        assert_eq!(texts(&store), ["Short answers", "\u{fffd} broken"]);
        let first = store.list().rules;
        store.remove(first[1].id).unwrap();
        assert_eq!(std::fs::read(dir.path().join(MEMORY_FILE)).unwrap(), memory);

        std::fs::write(dir.path().join(MEMORY_FILE), "- Another").unwrap();
        let second = RuleStore::default();
        second.load(dir.path());
        assert_eq!(second.list().rules, first[..1]);
        assert_eq!(second.list().problem, None);
    }

    #[test]
    fn an_empty_or_missing_file_gives_no_rules() {
        let (dir, store) = converted(b"");
        assert!(texts(&store).is_empty());
        std::fs::remove_file(dir.path().join(MEMORY_FILE)).unwrap();
        std::fs::remove_file(dir.path().join(RULES_FILE)).unwrap();
        store.load(dir.path());
        assert_eq!(store.list().problem, None);
        assert!(texts(&store).is_empty());
    }

    #[test]
    fn a_memory_file_that_cannot_be_read_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in its place: reading it fails on every platform.
        std::fs::create_dir(dir.path().join(MEMORY_FILE)).unwrap();
        let store = RuleStore::default();
        store.load(dir.path());
        assert!(store.list().problem.unwrap().contains(MEMORY_FILE));
        // A rule made meanwhile does not end the trying.
        store.add("Mine", None).unwrap();
        std::fs::remove_dir(dir.path().join(MEMORY_FILE)).unwrap();
        std::fs::write(dir.path().join(MEMORY_FILE), "- Old note").unwrap();
        store.load(dir.path());
        assert_eq!(texts(&store), ["Mine", "Old note"]);
        assert_eq!(store.list().problem, None);
    }

    #[test]
    fn a_broken_rules_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MEMORY_FILE), "- Old note").unwrap();
        std::fs::write(dir.path().join(RULES_FILE), "{").unwrap();
        let store = RuleStore::default();
        store.load(dir.path());
        assert!(store.list().problem.unwrap().contains("rules.json.bad"));
        assert!(texts(&store).is_empty(), "removed rules stay removed");
        let kept = dir.path().join("rules.json.bad");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "{");
        store.load(dir.path());
        assert!(texts(&store).is_empty(), "nor at the next start");
    }

    #[test]
    fn only_rules_that_are_on_and_count_there_are_given() {
        let store = RuleStore::default();
        store.add("Everywhere", None).unwrap();
        store.add("In the webshop", webshop()).unwrap();
        let mut off = store.add("Off", None).unwrap().rules[2].clone();
        off.on = false;
        store.put(off, 0).unwrap();
        let given = |root| {
            store
                .on(root)
                .into_iter()
                .map(|r| r.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(given(None), ["Everywhere"]);
        assert_eq!(given(Some("/tmp/other")), ["Everywhere"]);
        assert_eq!(
            given(Some("/tmp/webshop")),
            ["Everywhere", "In the webshop"]
        );
        assert_eq!(store.memory(), "- Everywhere");
    }

    #[test]
    fn a_removed_rule_comes_back_where_it_was() {
        let store = RuleStore::default();
        for text in ["One", "  Two\r\n lines ", "Three"] {
            store.add(text, None).unwrap();
        }
        let before = store.list().rules;
        assert_eq!(before[1].text, "Two lines");
        store.remove(before[1].id).unwrap();
        store.put(before[1].clone(), 1).unwrap();
        assert_eq!(store.list().rules, before);
        assert!(store.add(" \n ", None).is_err());
    }

    #[test]
    fn the_assistant_replaces_its_notes_but_not_the_users() {
        let (_dir, store) = converted(b"# Work\n- Old note\n- Kept note\n- Switched off\n");
        let mut off = store.list().rules[2].clone();
        off.on = false;
        store.put(off, 2).unwrap();
        store.add("Never force push", None).unwrap();
        store.add("In the webshop", webshop()).unwrap();
        let kept = store.list().rules[1].clone();

        // What it was shown reads back as itself.
        let shown = store.memory();
        let before = store.list().rules;
        store.replace_memory(&shown, false).unwrap();
        assert_eq!(store.list().rules, before);

        store
            .replace_memory("- Work: Kept note\n- Work: Switched off\n- New note", false)
            .unwrap();
        assert_eq!(
            texts(&store),
            [
                "Work: Kept note",
                "Work: Switched off",
                "Never force push",
                "In the webshop",
                "New note"
            ]
        );
        assert_eq!(store.list().rules[0], kept);
        assert!(!store.list().rules[1].on);
        store.replace_memory("", false).unwrap();
        assert_eq!(
            texts(&store),
            ["Work: Switched off", "Never force push", "In the webshop"]
        );
        // The user's own clear takes theirs too.
        store.replace_memory("", true).unwrap();
        assert_eq!(texts(&store), ["Work: Switched off", "In the webshop"]);
    }
}
