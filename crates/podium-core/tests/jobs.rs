//! Jobs through the public [`Orchestrator`] API: the whole user-side round,
//! a restart on the same file, and the order of the events.

use std::path::Path;

use podium_core::{
    Attachment, CoreError, JobId, JobOrigin, JobState, Orchestrator, PodiumEvent, ProjectId,
    ThreadFrom,
};
use tokio::sync::broadcast::Receiver;

fn orchestrator(file: &Path) -> Orchestrator {
    let orch = Orchestrator::new();
    orch.set_jobs_path(file.to_path_buf());
    orch
}

/// One line per event, in order.
fn drain(events: &mut Receiver<PodiumEvent>) -> Vec<String> {
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            PodiumEvent::JobsChanged { jobs } => {
                seen.push(format!("changed {:?}", jobs[0].state));
            }
            PodiumEvent::JobEntryAdded { entry, .. } => {
                seen.push(format!("entry {:?} {}", entry.from, entry.text));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    seen
}

/// Leave an agent's open question in the file, as a run before this one
/// would have (asking is crate-internal).
fn write_question(file: &Path) {
    let mut jobs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    jobs[0]["state"] = "needsYou".into();
    jobs[0]["agent"] = serde_json::json!({
        "processId": "3f0c1b9e-7d55-4e0e-9a55-0d5a3f1c2b10",
        "sessionId": "session-1",
        "name": "checkout-fix",
    });
    jobs[0]["question"] = serde_json::json!({
        "text": "Merge now?",
        "options": ["Yes", "No"],
        "recommended": 0,
        "to": "you",
    });
    std::fs::write(file, jobs.to_string()).unwrap();
}

#[tokio::test]
async fn a_job_goes_from_request_to_answer_and_survives_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("jobs.json");
    let attachment = dir.path().join("screenshot.png");

    let id = {
        let orch = orchestrator(&file);
        let mut events = orch.subscribe_events();
        let job = orch
            .job_create(
                "Fix the login redirect\nIt goes to /home.",
                None,
                JobOrigin::You,
                vec![Attachment::Path {
                    path: attachment.to_string_lossy().into_owned(),
                }],
            )
            .await
            .unwrap();
        assert_eq!(job.title, "Fix the login redirect");
        assert_eq!(job.state, JobState::Starting);
        assert_eq!(job.attachments, vec!["screenshot.png"]);
        assert_eq!(orch.jobs_list(), vec![job.clone()]);
        assert_eq!(
            drain(&mut events),
            vec![
                "changed Starting",
                "entry You Fix the login redirect\nIt goes to /home.",
            ]
        );
        job.id
    };
    write_question(&file);

    {
        let orch = orchestrator(&file);
        let job = orch.job_get(id).unwrap();
        assert_eq!(job.summary.state, JobState::NeedsYou);
        let agent = job.summary.agent.unwrap();
        assert_eq!(agent.process_id, None, "process ids are new every run");
        assert_eq!(agent.session_id.as_deref(), Some("session-1"));

        let mut events = orch.subscribe_events();
        orch.job_answer(id, "Yes").await.unwrap();
        assert!(matches!(
            orch.job_answer(id, "Yes").await,
            Err(CoreError::InvalidInput(_))
        ));
        orch.job_send(id, "And add a test").await.unwrap();
        orch.job_seen(id).unwrap();
        // Already seen: nothing to say.
        orch.job_seen(id).unwrap();
        assert_eq!(
            drain(&mut events),
            vec![
                "changed Working",
                "entry You Yes",
                "changed Working",
                "entry You And add a test",
                "changed Working",
            ]
        );
    }

    let orch = orchestrator(&file);
    let job = orch.job_get(id).unwrap();
    assert_eq!(job.summary.state, JobState::Working);
    assert!(job.summary.seen);
    assert_eq!(job.summary.question, None);
    assert_eq!(job.thread.len(), 3);
    assert!(job.thread.iter().all(|e| e.from == ThreadFrom::You));
    assert!(
        orch.job_reopen(id).await.is_err(),
        "a job that is not finished has nothing to reopen"
    );
}

#[tokio::test]
async fn a_bad_request_stores_nothing() {
    let orch = Orchestrator::new();
    let path = |path: &str| {
        vec![Attachment::Path {
            path: path.to_string(),
        }]
    };
    assert!(matches!(
        orch.job_create(" \n", None, JobOrigin::You, vec![]).await,
        Err(CoreError::InvalidInput(_))
    ));
    assert!(matches!(
        orch.job_create("x", Some(ProjectId::new()), JobOrigin::You, vec![])
            .await,
        Err(CoreError::ProjectNotFound)
    ));
    assert!(matches!(
        orch.job_create("x", None, JobOrigin::You, path("notes/todo.md"))
            .await,
        Err(CoreError::InvalidInput(_))
    ));
    assert!(orch.jobs_list().is_empty());
    assert!(matches!(
        orch.job_send(JobId::new(), "x").await,
        Err(CoreError::JobNotFound)
    ));
}

#[tokio::test]
async fn a_job_in_an_open_project_keeps_its_project() {
    let dir = tempfile::tempdir().unwrap();
    let orch = Orchestrator::new();
    let project = orch.open_project(dir.path().to_path_buf()).await.unwrap();
    let job = orch
        .job_create("Update the footer", Some(project), JobOrigin::You, vec![])
        .await
        .unwrap();
    assert_eq!(job.project_id, Some(project));
}
