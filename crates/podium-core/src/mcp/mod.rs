//! The built-in MCP server: rmcp's streamable-HTTP transport nested in an
//! axum router, bound to `127.0.0.1:0` (ephemeral port) behind a per-run
//! bearer token. All rmcp API usage is isolated to this module and
//! [`tools`].
//!
//! ## Secrets
//! The bearer token is generated per app run and lives only in memory and in
//! the 0600 config files under `config_dir` (wiped on every [`start`]): the
//! per-agent client configs and `server.json`, the discovery file for the
//! stdio bridge ([`bridge`]). It is never logged and never crosses the Tauri
//! IPC bridge.

pub mod bridge;
pub mod cli;
pub mod install;
mod job_tools;
mod routine_tools;
pub mod tools;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio_util::sync::CancellationToken;

use crate::agent::McpConnectInfo;
use crate::error::CoreResult;
use crate::gate;
use crate::orchestrator::Orchestrator;
pub(crate) use job_tools::JOB_TOOLS;
pub(crate) use routine_tools::ROUTINE_TOOLS;
use tools::PodiumTools;

/// Endpoint a *lookup* sub-agent connects to: same bearer token, but it only
/// serves the read-only tools and the ones to report and ask with, and refuses
/// every other call outright (see [`tools::PodiumTools::new_lookup`]). A lookup runs
/// without permission prompts, so what it may do is decided here, on the
/// server, not by the tool names the CLI hides from it.
pub const LOOKUP_PATH: &str = "/mcp-lookup";

/// Endpoint project agents, full sub-agents, the CLI subcommands and the
/// stdio bridge use.
pub const AGENT_PATH: &str = "/mcp";

/// Request header carrying a session's caller key: a secret only that
/// session's MCP config holds, by which the server tells which agent or
/// sub-agent a call comes from (the bearer token is shared by every session).
pub const CALLER_HEADER: &str = "x-podium-caller";

/// Handle to the running MCP server. Dropping it (or calling [`stop`])
/// shuts the server down, terminating all active sessions.
///
/// [`stop`]: McpServer::stop
pub struct McpServer {
    url: String,
    token: String,
    cancel: CancellationToken,
}

impl McpServer {
    /// Base URL, e.g. `http://127.0.0.1:49152` (the endpoint is `/mcp`).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The per-run bearer token. Never log this and never send it to the
    /// frontend; it is exposed only so adapters/tests can authenticate.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Shut the server down (idempotent).
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Start the MCP server on an ephemeral localhost port and wire the
/// orchestrator so subsequently spawned agents receive connection details.
///
/// `config_dir` is where per-agent MCP config files (carrying the token) are
/// written; it is wiped first so stale tokens from previous runs vanish.
pub async fn start(orchestrator: Arc<Orchestrator>, config_dir: PathBuf) -> CoreResult<McpServer> {
    start_with_answer_wait(orchestrator, config_dir, job_tools::ANSWER_WAIT).await
}

/// [`start`] with another wait for `job_ask`, so tests need not sit it out.
pub async fn start_with_answer_wait(
    orchestrator: Arc<Orchestrator>,
    config_dir: PathBuf,
    answer_wait: Duration,
) -> CoreResult<McpServer> {
    if config_dir.exists() {
        std::fs::remove_dir_all(&config_dir)?;
    }
    std::fs::create_dir_all(&config_dir)?;

    let token = generate_token();
    let cancel = CancellationToken::new();

    let service = StreamableHttpService::new(
        {
            let orchestrator = Arc::clone(&orchestrator);
            move || {
                let mut tools = PodiumTools::new(Arc::clone(&orchestrator));
                tools.answer_wait = answer_wait;
                Ok(tools)
            }
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token()),
    );
    let lookup_service = StreamableHttpService::new(
        {
            let orchestrator = Arc::clone(&orchestrator);
            move || Ok(PodiumTools::new_lookup(Arc::clone(&orchestrator)))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token()),
    );

    let auth = AuthState {
        token: Arc::from(token.as_str()),
    };
    let router = Router::new()
        .nest_service(LOOKUP_PATH, lookup_service)
        .nest_service(AGENT_PATH, service)
        .layer(middleware::from_fn_with_state(auth, require_bearer))
        .merge(
            Router::new()
                .route(gate::PATH, post(ask_gate))
                .with_state(Arc::clone(&orchestrator)),
        );

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");

    // Discovery point for the stdio bridge (`podium mcp-bridge`): external
    // MCP clients launch the bridge with a config line that never changes,
    // and the bridge re-reads the current URL + token from this 0600 file on
    // every (re)connect.
    crate::agent::write_private(
        &config_dir.join("server.json"),
        &serde_json::json!({ "url": url, "token": token }).to_string(),
    )?;

    let shutdown = cancel.clone();
    tokio::spawn(async move {
        let served = axum::serve(listener, router)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
        if let Err(e) = served {
            tracing::error!("mcp server terminated: {e}");
        }
    });

    orchestrator.set_mcp_connect_info(McpConnectInfo {
        url: url.clone(),
        token: token.clone(),
        config_dir,
    });
    tracing::info!("mcp server listening on {url}/mcp");

    Ok(McpServer { url, token, cancel })
}

#[derive(Clone)]
struct AuthState {
    token: Arc<str>,
}

/// Reject any request whose `Authorization: Bearer …` does not match the
/// per-run token. Without this, any local process could drive Podium.
async fn require_bearer(
    State(auth): State<AuthState>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|presented| constant_time_eq(presented.as_bytes(), auth.token.as_bytes()));
    if authorized {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// See [`gate`]. The bearer is the key of the run that asks.
async fn ask_gate(
    State(orchestrator): State<Arc<Orchestrator>>,
    headers: HeaderMap,
    Json(message): Json<serde_json::Value>,
) -> Response {
    let key = headers.get(header::AUTHORIZATION);
    let key = key.and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
    let key = key.unwrap_or_default();
    match gate::answer(&message, |call| orchestrator.may_call(key, call)) {
        Some(answer) => Json(answer).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// 64 hex chars (~244 bits) from two v4 UUIDs — no extra RNG dependency.
pub(crate) fn generate_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
