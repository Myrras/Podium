//! The MCP tools an agent works on its job with: a second tool router on
//! [`PodiumTools`], next to the one in [`super::tools`].
//!
//! None of them takes a process or job id. The job is the caller's own, by the
//! key in its MCP config ([`crate::mcp::CALLER_HEADER`]), so no agent can
//! write to another agent's job.
//!
//! A `#[tool]` added to the impl below is on every route. [`JOB_TOOLS`] hides
//! it elsewhere (the constructors) and gives it to a lookup on a job, which
//! may otherwise change nothing.

use std::time::Duration;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, ErrorData as McpError, RoleServer};
use schemars::JsonSchema;
use serde::Deserialize;

use super::tools::{core_error, text_result, PodiumTools};
use crate::ids::JobId;
use crate::jobs::{JobOrigin, QuestionTo, MAX_OPTIONS};

/// The names of the tools below.
pub(crate) const JOB_TOOLS: [&str; 3] = ["job_update", "job_ask", "job_done"];

/// How long `job_ask` holds its call for the answer. Claude Code moves a call
/// to the background after 2 minutes, so stay well under that.
pub(super) const ANSWER_WAIT: Duration = Duration::from_secs(90);

/// The answer to `job_ask` when there is none to return.
const NO_ANSWER: &str = "No answer here. Stop waiting: anything further arrives as a message in \
     this session. Carry on with what does not depend on the answer, or end your turn.";

const NO_JOB: &str = "you are not on a job, so there is nothing to write to; use \
     report_to_assistant to report what you did or what blocks you";

#[derive(Debug, Deserialize, JsonSchema)]
struct JobUpdateParams {
    /// One line: what you are doing now.
    status: String,
}

/// Who is asked.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Asked {
    #[default]
    User,
    Colleague,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct JobAskParams {
    /// The question. It must stand on its own: the reader sees only this, not
    /// your terminal or what you said before.
    question: String,
    /// Up to 6 short answers to pick from.
    options: Option<Vec<String>>,
    /// The option you would pick, as an index into `options` (0 is the first).
    recommended: Option<usize>,
    /// `user` (default), or `colleague` when the job came from one.
    to: Option<Asked>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct JobDoneParams {
    /// What was done, what was checked, links (PR, issue) and what is left.
    result: String,
}

#[tool_router(router = job_tool_router, vis = "pub(super)")]
impl PodiumTools {
    #[tool(
        description = "Say in one line what you are doing now on your job. The user sees it on the job's card. Call it when you start on something new."
    )]
    async fn job_update(
        &self,
        Parameters(p): Parameters<JobUpdateParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let job = self.own_job(&context)?;
        if p.status.trim().is_empty() {
            return Err(McpError::invalid_params("status must not be blank", None));
        }
        self.orchestrator
            .job_set_status_line(job, &p.status)
            .map_err(core_error)?;
        Ok(text_result("Status updated.".to_string()))
    }

    #[tool(
        description = "Ask a question about your job, in its thread, instead of in the terminal. The question must stand on its own, since the reader sees only the question. Give at most 6 `options` when there are clear choices; `recommended` is an index into `options` (0 is the first). `to` is `user` (default) or `colleague`, for a job that came from a colleague. Waits a short while for the answer; without one it says so, and the answer arrives later as a message."
    )]
    async fn job_ask(
        &self,
        Parameters(p): Parameters<JobAskParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let job = self.own_job(&context)?;
        let options = p.options.unwrap_or_default();
        if options.len() > MAX_OPTIONS {
            return Err(McpError::invalid_params(
                format!("give at most {MAX_OPTIONS} options"),
                None,
            ));
        }
        let to = match p.to.unwrap_or_default() {
            Asked::User => QuestionTo::You,
            Asked::Colleague => QuestionTo::Colleague,
        };
        if to == QuestionTo::Colleague {
            let origin = self
                .orchestrator
                .job_get(job)
                .map_err(core_error)?
                .summary
                .origin;
            if origin == JobOrigin::You {
                return Err(McpError::invalid_params(
                    "this job did not come from a colleague; ask the user (to: \"user\")",
                    None,
                ));
            }
        }
        let question = self
            .orchestrator
            .job_ask(job, &p.question, &options, p.recommended, to)
            .map_err(core_error)?;
        // A call the client gave up on must not take the answer with it:
        // ending the wait sends it on as a message.
        let answer = tokio::select! {
            biased;
            () = context.ct.cancelled() => None,
            answer = self
                .orchestrator
                .job_wait_answer(job, question, self.answer_wait) => answer,
        };
        Ok(text_result(answer.unwrap_or_else(|| NO_ANSWER.to_string())))
    }

    #[tool(
        description = "Hand in the result of your job when you have finished: what was done, what was checked, links (PR, issue) and what is left. The user reads it in the job's thread. After a follow-up, call it again with the new result."
    )]
    async fn job_done(
        &self,
        Parameters(p): Parameters<JobDoneParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let job = self.own_job(&context)?;
        self.orchestrator
            .job_finish(job, &p.result)
            .map_err(core_error)?;
        if let Some(sub_agent) = self.caller(&context) {
            self.orchestrator
                .report_subagent_result(sub_agent, &p.result)
                .await
                .map_err(core_error)?;
        }
        Ok(text_result("Saved as the result of your job.".to_string()))
    }
}

impl PodiumTools {
    /// The job of the agent making this call.
    fn own_job(&self, context: &RequestContext<RoleServer>) -> Result<JobId, McpError> {
        self.calling_process(context)
            .and_then(|process| self.orchestrator.job_by_process(process))
            .ok_or_else(|| McpError::invalid_params(NO_JOB, None))
    }
}
