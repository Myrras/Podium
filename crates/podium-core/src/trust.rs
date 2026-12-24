//! The colleagues the user trusts: what they ask in Slack or Teams starts
//! without the user. It widens nothing: an agent on a colleague's job only
//! reads, whoever asked. See "Who asks" in `docs/architecture/jobs.md`.
//!
//! A colleague is matched on source and id, never on a name: anyone can call
//! themselves anything. The id was copied by a small model from what strangers
//! wrote, so it can be wrong on purpose. That is good enough to start an agent
//! that only reads, and not for sending anything: see [`may_answer`].

use serde::{Deserialize, Serialize};

use crate::ids::JobId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Colleague {
    /// `slack` or `teams`.
    pub source: String,
    /// Their id there.
    pub id: String,
    /// As they called themselves then; only for showing.
    pub name: String,
    /// Where they wrote when the user trusted them.
    pub conversation: String,
    /// Whether answers go to them by themselves.
    #[serde(default)]
    pub auto_answer: bool,
}

/// Someone who wrote before and is not trusted: trusted by the job they wrote,
/// so that nobody has to type an id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownColleague {
    pub job: JobId,
    pub source: String,
    pub name: String,
    /// What they asked, to tell two of the same name apart.
    pub title: String,
}

/// What Settings shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Colleagues {
    pub trusted: Vec<Colleague>,
    pub known: Vec<KnownColleague>,
}

pub(crate) fn find<'a>(list: &'a [Colleague], source: &str, id: &str) -> Option<&'a Colleague> {
    list.iter()
        .find(|c| !id.is_empty() && c.id == id && c.source.eq_ignore_ascii_case(source))
}

/// Whether something may go to this person by itself: they are trusted, the
/// user switched that on for them, and it goes to the conversation in which
/// they were trusted. A copied id alone would send it to whoever claims it.
pub(crate) fn may_answer(list: &[Colleague], source: &str, id: &str, conversation: &str) -> bool {
    find(list, source, id).is_some_and(|c| {
        c.auto_answer && !conversation.is_empty() && c.conversation == conversation
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colleague_is_their_source_and_id_and_answers_stay_in_one_conversation() {
        let mut ada = Colleague {
            source: "slack".to_string(),
            id: "U1".to_string(),
            name: "Ada".to_string(),
            conversation: "D1".to_string(),
            auto_answer: true,
        };
        let list = [ada.clone()];
        assert!(find(&list, "Slack", "U1").is_some());
        for (source, id) in [
            ("teams", "U1"),
            ("slack", "Ada"),
            ("slack", "u1"),
            ("slack", ""),
        ] {
            assert!(find(&list, source, id).is_none(), "{source} {id}");
            assert!(!may_answer(&list, source, id, "D1"));
        }
        assert!(may_answer(&list, "Slack", "U1", "D1"));
        assert!(!may_answer(&list, "Slack", "U1", "D2"));

        ada.auto_answer = false;
        assert!(!may_answer(&[ada.clone()], "Slack", "U1", "D1"));
        // Nothing is known of where, or of who.
        ada = Colleague {
            id: String::new(),
            conversation: String::new(),
            auto_answer: true,
            ..ada
        };
        assert!(find(&[ada.clone()], "slack", "").is_none());
        ada.id = "U1".to_string();
        assert!(!may_answer(&[ada], "slack", "U1", ""));
    }
}
