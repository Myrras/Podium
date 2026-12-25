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
use crate::jobs::OutgoingKind;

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
    /// Their id there, and where they wrote: only for showing.
    pub id: String,
    pub conversation: String,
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
    /// What they read when an agent starts; empty for nothing.
    pub on_it_text: String,
}

/// A name as people read it, to find two of the same: "Ａ da" is "Ada" too.
pub(crate) fn name_key(name: &str) -> String {
    let wide = |c: char| match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    };
    let letters = name.chars().map(wide).filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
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

/// Most messages that go out by themselves in an hour, over all jobs.
pub(crate) const MAX_AUTO_PER_HOUR: usize = 10;

/// Longest question of an agent's that goes out by itself: enough to ask one
/// thing, not to carry off what the agent read.
const MAX_AUTO_QUESTION_CHARS: usize = 500;

/// What a conversation is, by its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    /// Nobody but the user and that person write there.
    Direct,
    Group,
    Channel,
}

impl Room {
    /// `None` when the id does not say.
    pub(crate) fn of(source: &str, conversation: &str) -> Option<Self> {
        let ends = |end: &str| conversation.ends_with(end);
        match source.to_ascii_lowercase().as_str() {
            "slack" => match conversation.chars().next()? {
                'D' => Some(Self::Direct),
                'G' => Some(Self::Group),
                'C' => Some(Self::Channel),
                _ => None,
            },
            "teams" if ends("@unq.gbl.spaces") => Some(Self::Direct),
            "teams" if ends("@thread.v2") => Some(Self::Group),
            "teams" if ends("@thread.tacv2") || ends("@thread.skype") => Some(Self::Channel),
            _ => None,
        }
    }
}

/// What happens with something for the colleague on a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// It goes out by itself.
    Send,
    /// It waits for the user's Send.
    Draft,
    /// It is not said at all.
    Nothing,
}

/// All that decides which [`Way`] something goes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Case<'a> {
    pub kind: OutgoingKind,
    /// Who asked for the job, and where it would go.
    pub source: &'a str,
    pub id: &'a str,
    pub conversation: &'a str,
    /// Podium can send to that place at all.
    pub reachable: bool,
    /// How long it is, in characters.
    pub length: usize,
    pub assistant_on: bool,
    /// Podium lost its jobs or settings after a message on the job: it may
    /// have been answered already.
    pub unsure: bool,
    /// How many went out by themselves in the last hour.
    pub auto_last_hour: usize,
    /// The user allowed changes on the job.
    pub changes_allowed: bool,
    /// The user stopped the agent while it was at work.
    pub stopped: bool,
}

/// The one place that decides whether something goes out without the user. Ask
/// it right before sending: the user may just have changed their mind.
pub(crate) fn way(list: &[Colleague], case: &Case) -> Way {
    let Case {
        source,
        id,
        conversation,
        ..
    } = *case;
    let here = !conversation.is_empty()
        && find(list, source, id).is_some_and(|c| c.conversation == conversation);
    // An agent wrote it, after reading what a colleague wrote. In a channel or
    // group others read it too, and can write in that colleague's name.
    let agents_words = Room::of(source, conversation) == Some(Room::Direct)
        && !case.changes_allowed
        && !case.stopped;
    let may = match case.kind {
        OutgoingKind::OnIt | OutgoingKind::Waits => here,
        OutgoingKind::Question => here && agents_words && case.length <= MAX_AUTO_QUESTION_CHARS,
        OutgoingKind::Answer => may_answer(list, source, id, conversation) && agents_words,
    };
    let able = case.reachable && case.assistant_on && !case.unsure;
    if may && able && case.auto_last_hour < MAX_AUTO_PER_HOUR {
        return Way::Send;
    }
    match case.kind {
        OutgoingKind::Question | OutgoingKind::Answer => Way::Draft,
        OutgoingKind::OnIt | OutgoingKind::Waits => Way::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_out_by_itself() {
        use OutgoingKind::*;
        let trusted = |auto_answer| Colleague {
            source: "slack".to_string(),
            id: "U1".to_string(),
            name: "Ada".to_string(),
            conversation: "D1".to_string(),
            auto_answer,
        };
        let case = Case {
            kind: OnIt,
            source: "Slack",
            id: "U1",
            conversation: "D1",
            reachable: true,
            length: 500,
            assistant_on: true,
            unsure: false,
            auto_last_hour: 0,
            changes_allowed: false,
            stopped: false,
        };
        let no = Way::Nothing;
        let (send, draft) = (Way::Send, Way::Draft);
        let answers = [trusted(true)];
        let asks_first = [trusted(false)];
        let nowhere = [Colleague {
            conversation: String::new(),
            ..trusted(true)
        }];
        let in_channel = [Colleague {
            conversation: "C1".to_string(),
            ..trusted(true)
        }];
        // For each: "On it", a question, an answer, "It waits".
        let rows: Vec<(&str, &[Colleague], Case, [Way; 4])> = vec![
            ("trusted here", &asks_first, case, [send, send, draft, send]),
            ("and answers", &answers, case, [send, send, send, send]),
            (
                "another conversation",
                &answers,
                Case {
                    conversation: "D2",
                    ..case
                },
                [no, draft, draft, no],
            ),
            (
                "no conversation",
                &nowhere,
                Case {
                    conversation: "",
                    ..case
                },
                [no, draft, draft, no],
            ),
            ("nobody trusted", &[], case, [no, draft, draft, no]),
            (
                "someone else",
                &answers,
                Case { id: "U2", ..case },
                [no, draft, draft, no],
            ),
            (
                "another source",
                &answers,
                Case {
                    source: "Teams",
                    ..case
                },
                [no, draft, draft, no],
            ),
            (
                "a long one",
                &answers,
                Case {
                    length: 501,
                    ..case
                },
                [send, draft, send, send],
            ),
            (
                "trusted in a channel",
                &in_channel,
                Case {
                    conversation: "C1",
                    ..case
                },
                [send, draft, draft, send],
            ),
            (
                "changes allowed",
                &answers,
                Case {
                    changes_allowed: true,
                    ..case
                },
                [send, draft, draft, send],
            ),
            (
                "stopped",
                &answers,
                Case {
                    stopped: true,
                    ..case
                },
                [send, draft, draft, send],
            ),
            (
                "assistant off",
                &answers,
                Case {
                    assistant_on: false,
                    ..case
                },
                [no, draft, draft, no],
            ),
            (
                "from before a broken file",
                &answers,
                Case {
                    unsure: true,
                    ..case
                },
                [no, draft, draft, no],
            ),
            (
                "nowhere to send to",
                &answers,
                Case {
                    reachable: false,
                    ..case
                },
                [no, draft, draft, no],
            ),
            (
                "the tenth this hour",
                &answers,
                Case {
                    auto_last_hour: 9,
                    ..case
                },
                [send; 4],
            ),
            (
                "one more",
                &answers,
                Case {
                    auto_last_hour: 10,
                    ..case
                },
                [no, draft, draft, no],
            ),
        ];
        for (what, list, case, expected) in rows {
            let got = [OnIt, Question, Answer, Waits].map(|kind| way(list, &Case { kind, ..case }));
            assert_eq!(got, expected, "{what}");
        }
    }

    #[test]
    fn an_id_says_what_the_conversation_is() {
        for (source, conversation, room) in [
            ("Slack", "D012ABCDEF", Some(Room::Direct)),
            ("slack", "G012ABCDEF", Some(Room::Group)),
            ("Slack", "C012ABCDEF", Some(Room::Channel)),
            ("Slack", "Ada", None),
            ("Teams", "19:a_b@unq.gbl.spaces", Some(Room::Direct)),
            ("teams", "19:ab@thread.v2", Some(Room::Group)),
            ("Teams", "19:ab@thread.tacv2", Some(Room::Channel)),
            ("Teams", "D012ABCDEF", None),
            ("Mail", "D012ABCDEF", None),
        ] {
            assert_eq!(Room::of(source, conversation), room, "{conversation}");
        }
    }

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
