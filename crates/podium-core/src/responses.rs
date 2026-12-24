//! The assistant's Responses list: the short "needs you" / "FYI" points it
//! files (over MCP, `add_response`) for each agent or to-do update, pinned
//! above the chat so the user does not have to dig them out of the log.
//!
//! One workspace-wide list, persisted as one JSON file in the app data dir so
//! items outlive a restart and a new conversation — they are the user's to
//! clear (tick or reply), not the session's. Writes are atomic (temp file +
//! rename); a missing or corrupt file is an empty list. Until
//! [`ResponseStore::set_path`] is called the list is in-memory only.
//!
//! Names (agent, project, to-do) are resolved once, when the item is added:
//! an item about an agent that has since exited or a project since closed
//! still reads the way it did.

use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};

use crate::error::{CoreError, CoreResult};
use crate::ids::{ProcessId, ResponseId, TodoId};

const LOCK_POISONED: &str = "response store lock poisoned";

/// Most items the list holds; the oldest go first. The assistant files these
/// from content it read (agent reports, a Slack sweep), so a runaway or
/// prompt-injected session must not grow the file and the pinned list
/// without bound.
// ponytail: flat cap, oldest dropped.
pub const MAX_ITEMS: usize = 100;

/// How a review item filed by `complete_todo` starts. The agent's own summary
/// (`report_to_assistant`) says more, so it is never replaced by this.
pub(crate) const COMPLETED_TODO: &str = "Completed to-do: ";

/// Whether an item asks something of the user or only keeps them posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ResponseKind {
    /// The user has to decide or act.
    NeedsYou,
    /// Only worth knowing.
    Fyi,
}

/// Where an item stands with the user. A dismissed item stays on disk, so a
/// re-file with the same key and fingerprint does not bring it back, but is
/// never shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseState {
    #[default]
    Open,
    Parked,
    Dismissed,
}

/// Why an item is on the list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseReason {
    Question,
    Crashed,
    Review,
    Message,
    #[default]
    Other,
}

/// What an [`upsert`](ResponseStore::upsert) did, so a caller can skip
/// notifying about an item the user already knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upsert {
    /// A key the list did not have.
    New,
    /// Same key, new fingerprint: replaced and back to open.
    Changed,
    /// Same key and fingerprint: nothing written, state kept.
    Unchanged,
}

/// One item on the Responses list, as stored. What crosses to the UI (and
/// back to the assistant over MCP) is a [`LabelledResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseItem {
    pub id: ResponseId,
    pub kind: ResponseKind,
    pub text: String,
    /// Project display name at add time.
    pub project: Option<String>,
    /// Agent session name at add time.
    pub agent: Option<String>,
    /// The agent's session colour at add time.
    pub agent_color: Option<String>,
    /// The to-do's text at add time, clipped.
    pub todo: Option<String>,
    /// A free label for an item with no agent or project, e.g. `Slack`.
    pub source: Option<String>,
    /// Supersede key: a newer item about the same agent replaces this one.
    pub process_id: Option<ProcessId>,
    /// Supersede key: a newer item about the same to-do replaces this one.
    pub todo_id: Option<TodoId>,
    pub created_at: DateTime<Utc>,
    /// Identity: `agent:<processId>`, `msg:<slack|teams>:<conversation>:<thread>`,
    /// or for what the assistant files [`legacy_key`]. Empty only in a file
    /// from before keys; [`load`] derives it.
    #[serde(default)]
    pub key: String,
    /// What "it changed" means for this key; empty allowed.
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub state: ResponseState,
    #[serde(default)]
    pub reason: ResponseReason,
    /// Slack/Teams author; `source` is the place.
    #[serde(default)]
    pub sender: Option<String>,
}

/// The key of an item the assistant (or Podium) files itself: its old
/// supersede identity, the agent before the to-do, else the item alone.
pub fn legacy_key(
    id: ResponseId,
    process_id: Option<ProcessId>,
    todo_id: Option<TodoId>,
) -> String {
    match (process_id, todo_id) {
        (Some(p), _) => format!("process:{p}"),
        (None, Some(t)) => format!("todo:{t}"),
        (None, None) => format!("item:{id}"),
    }
}

fn is_legacy(key: &str) -> bool {
    ["process:", "todo:", "item:"]
        .iter()
        .any(|p| key.starts_with(p))
}

/// A [`ResponseItem`] plus its computed [`label`](ResponseItem::label), the
/// shape it has on the wire, so the panel shows the same name a reply
/// carries back to the session. Never written to disk.
#[derive(Debug, Clone, Serialize)]
pub struct LabelledResponse {
    #[serde(flatten)]
    pub item: ResponseItem,
    pub label: String,
}

impl From<ResponseItem> for LabelledResponse {
    fn from(item: ResponseItem) -> Self {
        let label = item.label();
        Self { item, label }
    }
}

/// `serialize_with` for a list of items at the IPC/event boundary.
pub(crate) fn serialize_labelled<S: Serializer>(
    items: &[ResponseItem],
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_seq(items.iter().cloned().map(LabelledResponse::from))
}

impl ResponseItem {
    /// How the item is named to the user and, in a reply, to the assistant:
    /// whatever of agent, project, to-do and source it has.
    pub fn label(&self) -> String {
        // Whitespace collapsed per part: the label is the first line of a
        // reply row and sits inside a one-line bracket on the wire, and an
        // agent name or source may carry a newline.
        let parts: Vec<String> = [&self.agent, &self.project, &self.todo, &self.source]
            .into_iter()
            .filter_map(|p| p.as_deref())
            .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            "Responses item".to_string()
        } else {
            parts.join(" · ")
        }
    }

    /// Whether `newer` is about the same agent or the same to-do, so it
    /// replaces this one. An item with neither key never supersedes anything,
    /// and an FYI never replaces an open "needs you": the question is still
    /// waiting for the user, however much news arrives after it. An item
    /// about an agent is only replaced by another item about an agent — the
    /// same one, or (via the to-do) the agent that took the task over, e.g.
    /// after `respawn_agent` — never by an agent-less note on its to-do.
    fn superseded_by(&self, newer: &ResponseItem) -> bool {
        if self.kind == ResponseKind::NeedsYou && newer.kind == ResponseKind::Fyi {
            return false;
        }
        if self.process_id.is_some() && newer.process_id.is_none() {
            return false;
        }
        (newer.process_id.is_some() && self.process_id == newer.process_id)
            || (newer.todo_id.is_some() && self.todo_id == newer.todo_id)
    }

    /// Whether `newer` takes this item's place: the old supersede rules
    /// between items the assistant files, else the same key.
    fn replaced_by(&self, newer: &ResponseItem) -> bool {
        if is_legacy(&self.key) && is_legacy(&newer.key) {
            self.superseded_by(newer)
        } else {
            self.key == newer.key
        }
    }
}

struct Inner {
    path: Option<PathBuf>,
    /// Newest first — the order the panel shows.
    items: Vec<ResponseItem>,
}

/// Thread-safe Responses store shared by the orchestrator.
pub(crate) struct ResponseStore {
    inner: Mutex<Inner>,
}

impl ResponseStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                path: None,
                items: Vec::new(),
            }),
        }
    }

    /// Point the store at its backing file and load whatever is there.
    pub fn set_path(&self, path: PathBuf) {
        let items = load(&path);
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.path = Some(path);
        inner.items = items;
    }

    /// Every item the UI shows (open and parked), newest first.
    pub fn list(&self) -> Vec<ResponseItem> {
        visible(&self.inner.lock().expect(LOCK_POISONED).items)
    }

    // Every mutation hands the new list to `changed` while still holding the
    // lock, so snapshots are published in the order the changes happened: an
    // add racing a dismiss can never publish its older list last and bring
    // the dismissed item back on screen. `changed` must not block (a
    // broadcast send does not).

    /// File `item` by its key. Same key and fingerprint: nothing changes
    /// (a dismissed item stays dismissed). Otherwise it goes on top as open,
    /// dropping whatever it replaces and, past [`MAX_ITEMS`], the oldest
    /// (dismissed first). Returns what happened and the item as listed.
    pub fn upsert(
        &self,
        item: ResponseItem,
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<(Upsert, ResponseItem)> {
        upsert_locked(&mut self.inner.lock().expect(LOCK_POISONED), item, changed)
    }

    /// File a "ready to review" item. While one with the same key is still
    /// listed (open or parked), only its text changes — id, fingerprint and
    /// state kept — so a second report on the same work (`complete_todo`,
    /// then `report_to_assistant`) is not announced as news. The newer text
    /// wins, except that a bare [`COMPLETED_TODO`] never replaces a summary.
    pub fn upsert_review(
        &self,
        item: ResponseItem,
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let Some(index) = inner.items.iter().position(|o| {
            o.key == item.key
                && o.reason == ResponseReason::Review
                && o.state != ResponseState::Dismissed
        }) else {
            return upsert_locked(&mut inner, item, changed).map(|_| ());
        };
        let old = &inner.items[index].text;
        if *old == item.text
            || (item.text.starts_with(COMPLETED_TODO) && !old.starts_with(COMPLETED_TODO))
        {
            return Ok(());
        }
        let mut items = inner.items.clone();
        items[index].text = item.text;
        commit(&mut inner, items, changed)
    }

    /// Park, unpark (`Open`) or dismiss the item with `key`.
    pub fn set_state(
        &self,
        key: &str,
        state: ResponseState,
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<()> {
        self.set_state_where(|i| i.key == key, state, changed)
    }

    /// Tick one item off by id: a soft [`set_state`](Self::set_state).
    pub fn dismiss(&self, id: ResponseId, changed: impl FnOnce(&[ResponseItem])) -> CoreResult<()> {
        self.set_state_where(|i| i.id == id, ResponseState::Dismissed, changed)
    }

    fn set_state_where(
        &self,
        pred: impl Fn(&ResponseItem) -> bool,
        state: ResponseState,
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let index = inner
            .items
            .iter()
            .position(pred)
            .ok_or(CoreError::ResponseNotFound)?;
        if inner.items[index].state == state {
            return Ok(());
        }
        let mut items = inner.items.clone();
        items[index].state = state;
        commit(&mut inner, items, changed)
    }

    /// Drop the item with `key` for good (its source says it is handled).
    /// No such item is a no-op.
    pub fn remove(&self, key: &str, changed: impl FnOnce(&[ResponseItem])) -> CoreResult<()> {
        self.remove_where(|i| i.key == key, changed)
    }

    /// Drop every item whose key starts with `prefix` and is not in `live`.
    pub fn reconcile(
        &self,
        prefix: &str,
        live: &[String],
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<()> {
        self.remove_where(
            |i| i.key.starts_with(prefix) && !live.contains(&i.key),
            changed,
        )
    }

    /// Take every item matching `pred` off the list in one write (and one
    /// announcement). Nothing matching is a no-op that announces nothing.
    pub fn remove_where(
        &self,
        pred: impl Fn(&ResponseItem) -> bool,
        changed: impl FnOnce(&[ResponseItem]),
    ) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        if !inner.items.iter().any(&pred) {
            return Ok(());
        }
        let items: Vec<ResponseItem> = inner.items.iter().filter(|i| !pred(i)).cloned().collect();
        commit(&mut inner, items, changed)
    }
}

fn upsert_locked(
    inner: &mut Inner,
    mut item: ResponseItem,
    changed: impl FnOnce(&[ResponseItem]),
) -> CoreResult<(Upsert, ResponseItem)> {
    let existing = inner.items.iter().find(|o| o.key == item.key);
    if let Some(old) = existing.filter(|o| o.fingerprint == item.fingerprint) {
        return Ok((Upsert::Unchanged, old.clone()));
    }
    let mut outcome = if existing.is_some() {
        Upsert::Changed
    } else {
        Upsert::New
    };
    let mut items = inner.items.clone();
    items.retain(|old| !old.replaced_by(&item));
    // An assistant key can stay held by an item it does not replace (an
    // FYI beside an open question): keep keys unique.
    if items.iter().any(|o| o.key == item.key) {
        item.key = legacy_key(item.id, None, None);
        outcome = Upsert::New;
    }
    item.state = ResponseState::Open;
    items.insert(0, item.clone());
    while items.len() > MAX_ITEMS {
        let at = items
            .iter()
            .rposition(|i| i.state == ResponseState::Dismissed)
            .unwrap_or(items.len() - 1);
        items.remove(at);
    }
    commit(inner, items, changed)?;
    Ok((outcome, item))
}

fn load(path: &std::path::Path) -> Vec<ResponseItem> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut items: Vec<ResponseItem> = serde_json::from_str(&raw).unwrap_or_else(|e| {
        tracing::warn!("responses file is corrupt, starting fresh: {e}");
        Vec::new()
    });
    for i in items.iter_mut().filter(|i| i.key.is_empty()) {
        i.key = legacy_key(i.id, i.process_id, i.todo_id);
    }
    // A file from before keys can derive one key twice (an FYI beside an open
    // question about the same agent): the newest keeps it, the rest get their own.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| items[b].created_at.cmp(&items[a].created_at));
    let mut seen = std::collections::HashSet::new();
    for i in order {
        if !seen.insert(items[i].key.clone()) {
            items[i].key = legacy_key(items[i].id, None, None);
        }
    }
    items
}

/// What the UI gets: everything but dismissed items.
fn visible(items: &[ResponseItem]) -> Vec<ResponseItem> {
    items
        .iter()
        .filter(|i| i.state != ResponseState::Dismissed)
        .cloned()
        .collect()
}

/// Save `items` and only then make them the list and announce them: a
/// failed write leaves memory matching the file, and nothing published.
fn commit(
    inner: &mut Inner,
    items: Vec<ResponseItem>,
    changed: impl FnOnce(&[ResponseItem]),
) -> CoreResult<()> {
    save(inner.path.as_deref(), &items)?;
    inner.items = items;
    changed(&visible(&inner.items));
    Ok(())
}

fn save(path: Option<&std::path::Path>, items: &[ResponseItem]) -> CoreResult<()> {
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| CoreError::InvalidInput(format!("failed to encode responses: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}
