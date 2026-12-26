//! The MCP tools an agent proposes a routine with: a third tool router on
//! [`PodiumTools`], next to the ones in [`super::tools`] and
//! [`super::job_tools`].
//!
//! Only for an ordinary agent on one of the user's own jobs, on whatever route
//! (`PodiumTools::refuse`), and only for that job, by its key. They make
//! nothing: see `orchestrator/routines/drafts.rs`.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, ErrorData as McpError, RoleServer};
use schemars::JsonSchema;
use serde::Deserialize;

use super::tools::{core_error, json_result, text_result, PodiumTools};
use crate::ids::RoutineId;
use crate::orchestrator::Proposal;
use crate::routines::{DraftAction, RoutineModel, RoutineSchedule, Weekday};
use crate::tool_grant::FileAccess;

/// The names of the tools below.
pub(crate) const ROUTINE_TOOLS: [&str; 2] = ["routine_options", "routine_draft"];

#[derive(Debug, Deserialize, JsonSchema)]
struct RoutineOptionsParams {
    /// A project by its name or folder, or "Front office". Leave it out to read
    /// what a routine is and which places and routines there are.
    place: Option<String>,
    /// With `place`: the tools of this one server.
    server: Option<String>,
    /// With `place`: only tools, servers and skills with this word in them.
    search: Option<String>,
    /// The id of a routine: all there is to know about that one.
    routine: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Action {
    Create,
    Change,
    Remove,
    On,
    Off,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum When {
    /// Only when the user presses Run now.
    Hand,
    /// Every so many `minutes`.
    Every,
    /// At set `times`.
    At,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ScheduleParams {
    #[serde(rename = "type")]
    when: When,
    /// For `every`: 1 to 1440.
    minutes: Option<u32>,
    /// For `every`: the hours in which it runs, such as "08:00". Both or
    /// neither.
    from: Option<String>,
    to: Option<String>,
    /// For `at`: such as ["09:00", "14:30"].
    times: Option<Vec<String>>,
    /// For `every` and `at`. Without them it runs every day.
    days: Option<Vec<Day>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Files {
    None,
    /// The project folder and the user's skills.
    Read,
    /// The same, and it changes files in the project folder.
    Edit,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Model {
    Haiku,
    Sonnet,
    Opus,
    Fable,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RoutineDraftParams {
    action: Action,
    /// The id of the routine, for all but `create`.
    routine: Option<String>,
    /// At most 60 characters.
    name: Option<String>,
    /// The first message of every run. It must stand on its own.
    prompt: Option<String>,
    /// A project by its name or folder, or "Front office".
    place: Option<String>,
    schedule: Option<ScheduleParams>,
    /// MCP tools by their exact names, from `routine_options`. With
    /// `read_only_servers` these are all it gets.
    tools: Option<Vec<String>>,
    /// Servers of which it gets every tool that only reads.
    read_only_servers: Option<Vec<String>>,
    /// `none` unless given.
    files: Option<Files>,
    /// Only when the user asked for a shell.
    shell: Option<bool>,
    /// It may have agents of its own, held to the same tools.
    subagents: Option<bool>,
    /// `sonnet` unless given.
    model: Option<Model>,
    /// Your own words for the user, one or two sentences in their language:
    /// what you chose for them, and why. Needed for `create` and `change`.
    why: Option<String>,
}

impl ScheduleParams {
    fn schedule(self) -> Result<RoutineSchedule, McpError> {
        let days = self.days.unwrap_or_default().into_iter();
        let days = days.map(|day| match day {
            Day::Mon => Weekday::Mon,
            Day::Tue => Weekday::Tue,
            Day::Wed => Weekday::Wed,
            Day::Thu => Weekday::Thu,
            Day::Fri => Weekday::Fri,
            Day::Sat => Weekday::Sat,
            Day::Sun => Weekday::Sun,
        });
        let missing = |what: &str| McpError::invalid_params(format!("give the {what}"), None);
        Ok(match self.when {
            When::Hand => RoutineSchedule::Hand,
            When::Every => RoutineSchedule::Every {
                minutes: self.minutes.ok_or_else(|| missing("`minutes`"))?,
                days: days.collect(),
                from: self.from,
                to: self.to,
            },
            When::At => RoutineSchedule::At {
                times: self.times.ok_or_else(|| missing("`times`"))?,
                days: days.collect(),
            },
        })
    }
}

fn routine_id(id: Option<String>) -> Result<Option<RoutineId>, McpError> {
    let id = id.map(|id| id.parse()).transpose();
    id.map_err(|_| McpError::invalid_params("invalid routine id", None))
}

#[tool_router(router = routine_tool_router, vis = "pub(super)")]
impl PodiumTools {
    #[tool(
        description = "Everything about routines, also known as loops, crons or standing agents: jobs that come back by themselves or that the user starts with one button. Without arguments: what a routine is, how to propose a good one, the places it can run in, and the routines there are, with their schedule, next run and how the last ones went. With `place`: the skills and MCP servers there. Then with `server` or `search`: the exact names of tools, those that only read apart from those that can change or send. Changes nothing."
    )]
    async fn routine_options(
        &self,
        Parameters(p): Parameters<RoutineOptionsParams>,
    ) -> Result<CallToolResult, McpError> {
        let given = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
        let (place, server, search) = (given(p.place), given(p.server), given(p.search));
        let routine = routine_id(given(p.routine))?;
        let found = self.orchestrator.routine_options(
            place.as_deref(),
            server.as_deref(),
            search.as_deref(),
            routine,
        );
        json_result(&found.await.map_err(core_error)?)
    }

    #[tool(
        description = "Propose to the user to make, change, remove, switch on or switch off a routine (a loop, a cron, a standing agent). Call routine_options first. The user gets a card on your job with all of it and one button; only that button does something, so never say that it is done. `create` needs name, prompt, place, schedule and why. For `change` give only what becomes different, and why; `tools` and `read_only_servers` together replace all its MCP tools. When it is refused, correct what it says and call it again."
    )]
    async fn routine_draft(
        &self,
        Parameters(p): Parameters<RoutineDraftParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let job = self.own_job(&context)?;
        let action = match p.action {
            Action::Create => DraftAction::Create,
            Action::Change => DraftAction::Change,
            Action::Remove => DraftAction::Remove,
            Action::On => DraftAction::On,
            Action::Off => DraftAction::Off,
        };
        let proposal = Proposal {
            routine: routine_id(p.routine)?,
            name: p.name,
            prompt: p.prompt,
            place: p.place,
            schedule: p.schedule.map(ScheduleParams::schedule).transpose()?,
            tools: p.tools,
            read_only_servers: p.read_only_servers,
            files: p.files.map(|files| match files {
                Files::None => FileAccess::None,
                Files::Read => FileAccess::Read,
                Files::Edit => FileAccess::Edit,
            }),
            shell: p.shell,
            subagents: p.subagents,
            model: p.model.map(|model| match model {
                Model::Haiku => RoutineModel::Haiku,
                Model::Sonnet => RoutineModel::Sonnet,
                Model::Opus => RoutineModel::Opus,
                Model::Fable => RoutineModel::Fable,
            }),
            why: p.why,
        };
        let drafted = self.orchestrator.routine_draft(job, action, proposal);
        let drafted = drafted.await.map_err(core_error)?;
        // As after its result: it would hold a slot until the user decides, and
        // comes back when they write.
        if let Some(helper) = self.caller(&context) {
            let told = "Proposed a routine to the user.";
            let ended = self.orchestrator.report_subagent_result(helper, told);
            ended.await.map_err(core_error)?;
        }
        Ok(text_result(drafted))
    }
}
