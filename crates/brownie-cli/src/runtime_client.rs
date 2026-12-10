use crate::cli::{CliCommand, InspectTarget, ListTarget, ModeTarget, ResumeScope};
use brownie_protocol::{JsonRpcResponse, RuntimeStatus};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::env;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use uuid::Uuid;

#[path = "runtime_session.rs"]
mod runtime_session;

const JSONRPC_VERSION: &str = "2.0";
const RUNTIME_STATUS_METHOD: &str = "runtime.status";
const TASK_RUN_METHOD: &str = "task.run";
const TASK_INSPECT_METHOD: &str = "task.inspect";
const RUN_INSPECT_METHOD: &str = "run.inspect";
const TASK_LIST_METHOD: &str = "task.list";
const MODE_LIST_METHOD: &str = "mode.list";
const PROPOSAL_INSPECT_METHOD: &str = "proposal.inspect";
const PROPOSAL_APPLY_METHOD: &str = "proposal.apply";
const RUN_EVENTS_METHOD: &str = "run.events";
const HEADLESS_CONTINUE_ONCE_METHOD: &str = "headless.continue_once";
const HEADLESS_RUN_ADVANCE_METHOD: &str = "headless.run.advance";
const HEADLESS_RUN_DRIVE_METHOD: &str = "headless.run.drive";
const HEADLESS_RUN_RECOVERY_PROBE_METHOD: &str = "headless.run.recovery_probe";
const RUNTIME_PATH_ENV: &str = "BROWNIE_RUNTIME_PATH";
const RUNTIME_TIMEOUT_MS_ENV: &str = "BROWNIE_RUNTIME_TIMEOUT_MS";
const RUNTIME_OBJECTIVE_TIMEOUT_MS_ENV: &str = "BROWNIE_RUNTIME_OBJECTIVE_TIMEOUT_MS";
const CLI_RUN_MODE_ID_ENV: &str = "BROWNIE_CLI_RUN_MODE_ID";
const PHASE_LOOP_CLAIM_ID_ENV: &str = "BROWNIE_PHASE_LOOP_CLAIM_ID";
const PHASE_LOOP_ADMISSION_FILE_ENV: &str = "BROWNIE_PHASE_LOOP_ADMISSION_FILE";
const RELEASE_ARTIFACT_SOAK_PROCESS_LOSS_ENV: &str =
    "BROWNIE_RELEASE_ARTIFACT_SOAK_PROCESS_LOSS_AFTER_JOURNEY_STARTED";
const RELEASE_ARTIFACT_SOAK_PROCESS_LOSS_EXIT_CODE: i32 = 75;
const DEFAULT_READ_ONLY_TIMEOUT_MS: u64 = 2_000;
const DEFAULT_OBJECTIVE_EXECUTION_TIMEOUT_MS: u64 = 120_000;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_STATUS_FIELD_CHARS: usize = 128;
const MAX_RENDERED_OUTPUT_CHARS: usize = 16 * 1024;
const MAX_ATTESTED_TODO_ID_CHARS: usize = 128;
const ATTESTED_TODO_ID_PREFIX_CHARS: usize = 48;
const MAX_TEXT_FIELD_CHARS: usize = 256;
const MAX_APPLY_CHECKS_TRANSPORT: usize = 16;
// A pre-write Runtime rejection can safely include the selected path plus a
// parser diagnostic.  Keep that evidence available for exact-target repair
// while bounding it separately from ordinary transport labels and IDs.
const MAX_APPLY_REJECTION_REASON_CHARS: usize = 2 * 1024;
const MAX_TASK_LIST_ROWS: usize = 10;
const MAX_TASK_LIST_GROUP_ROWS: usize = 5;
const MAX_HEADLESS_ROUTE_ROWS: usize = 5;
const CLI_TASK_LIST_TRANSPORT_TASK_ROWS: usize = MAX_TASK_LIST_ROWS;
const CLI_TASK_LIST_TRANSPORT_IDS: usize = 50;
const CLI_TASK_LIST_TRANSPORT_GROUP_IDS: usize = 20;
const CLI_RESUME_TRANSPORT_TASK_ROWS: usize = 8;
const CLI_RESUME_TRANSPORT_ROUTE_CANDIDATES: usize = 8;
const MAX_MODE_LIST_ROWS: usize = 12;
const MAX_WORKSPACE_WRITE_CONTENT_CHARS: usize = 20_000;
const CLI_RUN_MAX_ADVANCES: u8 = 3;
const CLI_RUN_MAX_STEPS_PER_ADVANCE: u8 = 1;
const CLI_RUN_MAX_PARENT_JOIN_ROUTES: u8 = 3;
const CLI_RUN_MAX_MODE_ID_CHARS: usize = 128;
const CLI_RESUME_MAX_STEPS: u8 = 1;
const CLI_RUN_SESSION_PREFIX: &str = "cli.run.";

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalProposalValidator {
    schema_version: u32,
    program: String,
    args: Vec<String>,
    context: Value,
}

impl ExternalProposalValidator {
    fn validate(&self, proposal: &Value, apply_params: &Value) -> Result<(), RuntimeClientError> {
        self.validate_for_stage(proposal, apply_params, "before_apply")
    }

    fn validate_for_stage(
        &self,
        proposal: &Value,
        apply_params: &Value,
        stage: &str,
    ) -> Result<(), RuntimeClientError> {
        let request = serde_json::to_vec(&json!({
            "schema_version": 1, "context": self.context,
            "validation_stage": stage,
            "proposal": proposal, "apply_params": apply_params
        }))
        .map_err(|_| RuntimeClientError::InvalidResponse)?;
        if request.len() > MAX_RESPONSE_BYTES {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let fingerprint = format!("sha256:{:x}", Sha256::digest(&request));
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|_| RuntimeClientError::CommunicationFailed)?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or(RuntimeClientError::CommunicationFailed)?;
        let stdout = child
            .stdout
            .take()
            .ok_or(RuntimeClientError::CommunicationFailed)?;
        let (write_tx, write_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            let result = stdin.write_all(&request);
            drop(stdin);
            let _ = write_tx.send(result);
        });
        let (read_tx, read_rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout.take(65_537).read_to_end(&mut bytes).map(|_| bytes);
            let _ = read_tx.send(result);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Err(_) => break Err(RuntimeClientError::CommunicationFailed),
                Ok(None) if std::time::Instant::now() >= deadline => {
                    break Err(RuntimeClientError::TimedOut)
                }
                Ok(None) => thread::sleep(Duration::from_millis(10)),
            }
        };
        // The validator gets its own process group. Reap descendants as well
        // so inherited pipes cannot keep the bounded transport alive.
        #[cfg(unix)]
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
        let written = write_rx.recv_timeout(Duration::from_millis(500));
        let output = read_rx.recv_timeout(Duration::from_millis(500));
        // Join only threads known to have finished their I/O.
        if written.is_ok() {
            let _ = writer.join();
        }
        if output.is_ok() {
            let _ = reader.join();
        }
        if !status?.success() || !matches!(written, Ok(Ok(()))) {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let bytes = output
            .map_err(|_| RuntimeClientError::TimedOut)?
            .map_err(|_| RuntimeClientError::CommunicationFailed)?;
        if bytes.len() > 65_536 {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let receipt: Value =
            serde_json::from_slice(&bytes).map_err(|_| RuntimeClientError::InvalidResponse)?;
        if receipt.get("schema_version").and_then(Value::as_u64) != Some(1)
            || receipt.get("valid").and_then(Value::as_bool) != Some(true)
            || receipt.get("request_sha256").and_then(Value::as_str) != Some(fingerprint.as_str())
        {
            return Err(RuntimeClientError::InvalidResponse);
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeClient {
    boundary: RuntimeClientBoundary,
    config: RuntimeClientConfig,
    session: runtime_session::Slot,
    proposal_validator: Option<ExternalProposalValidator>,
}

impl PartialEq for RuntimeClient {
    fn eq(&self, other: &Self) -> bool {
        self.boundary == other.boundary
            && self.config == other.config
            && self.proposal_validator == other.proposal_validator
    }
}
impl Eq for RuntimeClient {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeClientConfig {
    pub runtime_path: Option<PathBuf>,
    pub read_only_timeout: Duration,
    pub objective_execution_timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeClientBoundary {
    pub authority: RuntimeAuthority,
    pub transport: RuntimeTransport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeAuthority {
    RustRuntime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeTransport {
    JsonRpcHostProcess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecoveryIdentity {
    pub session_id: String,
    pub drive_id: String,
    pub journey_id: String,
    pub objective_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeClientError {
    RuntimeUnavailable,
    UnsupportedCommand,
    CommunicationFailed,
    TimedOut,
    RunCommunicationFailedAdmissionUnknown(RunRecoveryIdentity),
    RunTimedOutAdmissionUnknown(RunRecoveryIdentity),
    InvalidRunModeConfig,
    ProposalApplyAuthorizationExpired,
    ReleaseArtifactSoakProcessLoss,
    InvalidResponse,
    RuntimeError,
}

fn release_artifact_soak_process_loss_requested() -> bool {
    env::var_os(RELEASE_ARTIFACT_SOAK_PROCESS_LOSS_ENV).as_deref()
        == Some(std::ffi::OsStr::new("1"))
}

impl RuntimeClientError {
    fn with_run_admission_unknown(self, recovery_identity: RunRecoveryIdentity) -> Self {
        match self {
            RuntimeClientError::CommunicationFailed => {
                RuntimeClientError::RunCommunicationFailedAdmissionUnknown(recovery_identity)
            }
            RuntimeClientError::TimedOut => {
                RuntimeClientError::RunTimedOutAdmissionUnknown(recovery_identity)
            }
            error => error,
        }
    }
}

impl Default for RuntimeClient {
    fn default() -> Self {
        Self {
            boundary: RuntimeClientBoundary {
                authority: RuntimeAuthority::RustRuntime,
                transport: RuntimeTransport::JsonRpcHostProcess,
            },
            config: RuntimeClientConfig::from_env(),
            session: runtime_session::Slot::default(),
            proposal_validator: None,
        }
    }
}

impl RuntimeClientConfig {
    pub fn from_env() -> Self {
        Self {
            runtime_path: env::var_os(RUNTIME_PATH_ENV)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            read_only_timeout: env_timeout(RUNTIME_TIMEOUT_MS_ENV, DEFAULT_READ_ONLY_TIMEOUT_MS),
            objective_execution_timeout: env_timeout(
                RUNTIME_OBJECTIVE_TIMEOUT_MS_ENV,
                DEFAULT_OBJECTIVE_EXECUTION_TIMEOUT_MS,
            ),
        }
    }

    pub fn with_runtime_path(path: PathBuf) -> Self {
        Self {
            runtime_path: Some(path),
            read_only_timeout: Duration::from_millis(DEFAULT_READ_ONLY_TIMEOUT_MS),
            objective_execution_timeout: Duration::from_millis(
                DEFAULT_OBJECTIVE_EXECUTION_TIMEOUT_MS,
            ),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.read_only_timeout = timeout;
        self.objective_execution_timeout = timeout;
        self
    }

    pub fn with_request_timeouts(
        mut self,
        read_only_timeout: Duration,
        objective_execution_timeout: Duration,
    ) -> Self {
        self.read_only_timeout = read_only_timeout;
        self.objective_execution_timeout = objective_execution_timeout;
        self
    }
}

impl RuntimeClient {
    pub fn new(config: RuntimeClientConfig) -> Self {
        Self {
            boundary: RuntimeClientBoundary {
                authority: RuntimeAuthority::RustRuntime,
                transport: RuntimeTransport::JsonRpcHostProcess,
            },
            config,
            session: runtime_session::Slot::default(),
            proposal_validator: None,
        }
    }

    pub fn boundary(&self) -> &RuntimeClientBoundary {
        &self.boundary
    }

    pub fn with_proposal_validator_file(mut self, path: &str) -> Result<Self, RuntimeClientError> {
        let file = crate::open_run_file(path).map_err(|_| RuntimeClientError::InvalidResponse)?;
        if !file
            .metadata()
            .map_err(|_| RuntimeClientError::InvalidResponse)?
            .is_file()
        {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let mut bytes = Vec::new();
        file.take(65_537)
            .read_to_end(&mut bytes)
            .map_err(|_| RuntimeClientError::InvalidResponse)?;
        if bytes.len() > 65_536 {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let validator: ExternalProposalValidator =
            serde_json::from_slice(&bytes).map_err(|_| RuntimeClientError::InvalidResponse)?;
        if validator.schema_version != 1
            || !std::path::Path::new(&validator.program).is_absolute()
            || validator.args.len() > 32
            || validator
                .args
                .iter()
                .any(|arg| arg.len() > 4096 || arg.contains('\0'))
        {
            return Err(RuntimeClientError::InvalidResponse);
        }
        self.proposal_validator = Some(validator);
        Ok(self)
    }

    pub fn invoke(&self, command: &CliCommand, json: bool) -> Result<String, RuntimeClientError> {
        let _session_scope =
            if matches!(command, CliCommand::Run { .. } | CliCommand::Resume { .. }) {
                Some(runtime_session::Scope::begin(&self.session)?)
            } else {
                None
            };
        match command {
            CliCommand::Run {
                objective,
                execution_constraints,
            } => self.runtime_run(objective, execution_constraints.as_ref(), json),
            CliCommand::Resume { scope } => self.runtime_resume(scope.as_ref(), json),
            CliCommand::Status => self.runtime_status(json),
            CliCommand::Inspect {
                target: InspectTarget::Task { task_id },
            } => self.runtime_task_inspect(task_id, json),
            CliCommand::Inspect {
                target: InspectTarget::Run { run_id },
            } => self.runtime_run_inspect(run_id, json),
            CliCommand::Inspect {
                target:
                    InspectTarget::Recovery {
                        session_id,
                        drive_id,
                        journey_id,
                        objective_fingerprint,
                    },
            } => self.runtime_recovery_inspect(
                session_id,
                drive_id,
                journey_id,
                objective_fingerprint,
                json,
            ),
            CliCommand::List {
                target: ListTarget::Tasks,
            } => self.runtime_task_list(json),
            CliCommand::Mode {
                target: ModeTarget::List,
            } => self.runtime_mode_list(json),
            _ => Err(RuntimeClientError::UnsupportedCommand),
        }
    }

    fn runtime_run(
        &self,
        objective: &str,
        constraints: Option<&brownie_protocol::TaskExecutionConstraints>,
        json_output: bool,
    ) -> Result<String, RuntimeClientError> {
        let params = cli_run_drive_params(objective, constraints)?;
        let recovery_identity = run_recovery_identity_from_params(&params)?;
        let result = self
            .call_runtime_value(
                HEADLESS_RUN_DRIVE_METHOD,
                Some(params),
                RuntimeRequestClass::ObjectiveExecution,
            )
            .map_err(|error| error.with_run_admission_unknown(recovery_identity))?;
        let result = if is_headless_run_drive_result(&result) {
            validate_headless_run_drive_result(&result)
                .map_err(|error| debug_invalid_response("run_validate_drive", error))?;
            let result = self
                .follow_parent_join_routes_if_available(result)
                .map_err(|error| debug_invalid_response("run_follow_parent_join_initial", error))?;
            let result = self
                .follow_objective_proposal_preflight_route_if_available(result)
                .map_err(|error| {
                    debug_invalid_response("run_follow_objective_proposal_preflight", error)
                })?;
            let result = self
                .follow_objective_proposal_apply_route_if_available(result, Some(objective))
                .map_err(|error| {
                    debug_invalid_response("run_follow_objective_proposal_apply", error)
                })?;
            let result = self
                .follow_objective_apply_verification_route_if_available(result)
                .map_err(|error| {
                    debug_invalid_response("run_follow_objective_apply_verification", error)
                })?;
            let result = self
                .follow_objective_completion_acceptance_route_if_available(result)
                .map_err(|error| {
                    debug_invalid_response("run_follow_objective_completion_acceptance", error)
                })?;
            let result = self
                .follow_parent_join_routes_if_available(result)
                .map_err(|error| debug_invalid_response("run_follow_parent_join_final", error))?;
            let result = self
                .close_and_finalize_objective_completion_if_available(result)
                .map_err(|error| {
                    debug_invalid_response("run_close_and_finalize_objective_completion", error)
                })?;
            self.accept_and_finalize_completed_run_if_available(result)
                .map_err(|error| {
                    debug_invalid_response("run_accept_and_finalize_completed", error)
                })?
        } else {
            validate_headless_run_advance_result(&result)
                .map_err(|error| debug_invalid_response("run_validate_advance", error))?;
            result
        };
        if json_output {
            let payload = attest_phase_loop_claim_id(
                cli_run_or_advance_payload(&result)
                    .map_err(|error| debug_invalid_response("run_payload", error))?,
            )?;
            return json_result("run", "run", payload);
        }

        bounded_output(
            render_run_or_advance_result(&result)
                .map_err(|error| debug_invalid_response("run_render", error))?,
        )
    }

    fn runtime_resume(
        &self,
        recovery_scope: Option<&ResumeScope>,
        json_output: bool,
    ) -> Result<String, RuntimeClientError> {
        let task_list = self.call_runtime_value(
            TASK_LIST_METHOD,
            Some(cli_resume_task_list_params()),
            resume_task_list_request_class(),
        )?;
        validate_task_list_result(&task_list)?;
        let result = if let Some((resume_params, resume_candidate)) =
            cli_resume_advance_params(&task_list, recovery_scope)?
        {
            let result = self.call_runtime_value(
                HEADLESS_RUN_ADVANCE_METHOD,
                Some(resume_params),
                RuntimeRequestClass::ObjectiveExecution,
            )?;
            validate_headless_run_advance_result(&result)?;
            self.continue_resumed_headless_journey_if_available(result, &resume_candidate)?
        } else {
            let resume_params = cli_resume_params(&task_list, recovery_scope)?;
            let result = self.call_runtime_value(
                HEADLESS_CONTINUE_ONCE_METHOD,
                Some(resume_params),
                RuntimeRequestClass::ObjectiveExecution,
            )?;
            validate_headless_continue_once_result(&result)?;
            // A scoped resume may re-expose a durable authorization/preflight
            // checkpoint after the original task has terminalized. Keep apply
            // in the existing CLI-controlled inspect/events/apply path rather
            // than asking the runtime to apply from the checkpoint itself.
            self.follow_objective_proposal_apply_route_if_available(result, None)?
        };
        if json_output {
            return json_result(
                "resume",
                "resume",
                attest_phase_loop_claim_id(cli_resume_payload(&result)?)?,
            );
        }

        bounded_output(render_resume_result(&result)?)
    }

    fn continue_resumed_headless_journey_if_available(
        &self,
        advance_result: Value,
        resume_candidate: &CliResumeRouteCandidate,
    ) -> Result<Value, RuntimeClientError> {
        let Some(params) = resumed_cli_drive_params(&advance_result)? else {
            return attach_resume_route_candidate_context(advance_result, resume_candidate);
        };

        let result = self.call_runtime_value(
            HEADLESS_RUN_DRIVE_METHOD,
            Some(params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_run_drive_result(&result)?;
        // `headless.run.advance` can consume the normal continuation decision
        // before it reaches a durable objective-proposal preflight checkpoint.
        // Detect that deliberately lossy projection before the ordinary route
        // pipeline: its apply parser correctly rejects the missing preflight
        // material, but the checkpoint can safely re-expose it under a distinct
        // continuation lock.
        let result = if requires_resumed_authorized_preflight(&result)? {
            self.resume_authorized_preflight_apply_if_needed(result, resume_candidate)?
        } else {
            let result = self.follow_parent_join_routes_if_available(result)?;
            let result = self.follow_objective_proposal_preflight_route_if_available(result)?;
            let result = self.follow_objective_proposal_apply_route_if_available(result, None)?;
            let result = self.follow_objective_apply_verification_route_if_available(result)?;
            let result = self.follow_objective_completion_acceptance_route_if_available(result)?;
            let result = self.follow_parent_join_routes_if_available(result)?;
            let result = self.close_and_finalize_objective_completion_if_available(result)?;
            self.accept_and_finalize_completed_run_if_available(result)?
        };
        let result = merge_resume_drive_result(&advance_result, result)?;
        attach_resume_route_candidate_context(result, resume_candidate)
    }

    fn resume_authorized_preflight_apply_if_needed(
        &self,
        result: Value,
        resume_candidate: &CliResumeRouteCandidate,
    ) -> Result<Value, RuntimeClientError> {
        if !requires_resumed_authorized_preflight(&result)? {
            return Ok(result);
        }

        let preflight = self.call_runtime_value(
            HEADLESS_CONTINUE_ONCE_METHOD,
            Some(cli_resume_authorized_preflight_params(resume_candidate)),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_continue_once_result(&preflight)?;
        let result = self.follow_objective_proposal_apply_route_if_available(preflight, None)?;
        let result = self.follow_objective_apply_verification_route_if_available(result)?;
        let result = self.follow_objective_completion_acceptance_route_if_available(result)?;
        let result = self.follow_parent_join_routes_if_available(result)?;
        let result = self.close_and_finalize_objective_completion_if_available(result)?;
        self.accept_and_finalize_completed_run_if_available(result)
    }

    fn runtime_status(&self, json_output: bool) -> Result<String, RuntimeClientError> {
        let status = self.call_runtime_status()?;
        if json_output {
            return json_result("status", "status", status_payload(&status)?);
        }

        Ok(format!(
            "{} {} {:?}\n",
            status.name, status.version, status.status
        ))
    }

    fn call_runtime_status(&self) -> Result<RuntimeStatus, RuntimeClientError> {
        let result =
            self.call_runtime_value(RUNTIME_STATUS_METHOD, None, RuntimeRequestClass::ReadOnly)?;
        parse_runtime_status_result(result)
    }

    fn runtime_task_inspect(
        &self,
        task_id: &str,
        json_output: bool,
    ) -> Result<String, RuntimeClientError> {
        let result = self.call_runtime_value(
            TASK_INSPECT_METHOD,
            Some(json!({ "task_id": task_id })),
            RuntimeRequestClass::ReadOnly,
        )?;
        validate_task_inspect_result(&result)?;
        if json_output {
            return json_result(
                "inspect task",
                "task_inspect",
                task_inspect_payload(&result)?,
            );
        }

        bounded_output(render_task_inspect(&result)?)
    }

    fn runtime_run_inspect(
        &self,
        run_id: &str,
        json_output: bool,
    ) -> Result<String, RuntimeClientError> {
        let result = self.call_runtime_value(
            RUN_INSPECT_METHOD,
            Some(json!({ "run_id": run_id })),
            RuntimeRequestClass::ReadOnly,
        )?;
        validate_run_inspect_result(&result)?;
        if json_output {
            return json_result("inspect run", "run_inspect", run_inspect_payload(&result)?);
        }

        bounded_output(render_run_inspect(&result)?)
    }

    fn runtime_recovery_inspect(
        &self,
        session_id: &str,
        drive_id: &str,
        journey_id: &str,
        objective_fingerprint: &str,
        json_output: bool,
    ) -> Result<String, RuntimeClientError> {
        let result = self.call_runtime_value(
            HEADLESS_RUN_RECOVERY_PROBE_METHOD,
            Some(json!({
                "authorize_recovery_probe": true,
                "session_id": session_id,
                "drive_id": drive_id,
                "journey_id": journey_id,
                "objective_fingerprint": objective_fingerprint
            })),
            RuntimeRequestClass::ReadOnly,
        )?;
        validate_headless_run_recovery_probe_result(&result)?;
        if json_output {
            return json_result(
                "inspect recovery",
                "recovery",
                recovery_probe_payload(&result)?,
            );
        }

        bounded_output(render_recovery_probe_result(&result)?)
    }

    fn runtime_task_list(&self, json_output: bool) -> Result<String, RuntimeClientError> {
        let result = self.call_runtime_value(
            TASK_LIST_METHOD,
            Some(cli_task_list_params()),
            RuntimeRequestClass::ReadOnly,
        )?;
        validate_task_list_result(&result)?;
        if json_output {
            return json_result("list tasks", "task_list", task_list_payload(&result)?);
        }

        bounded_output(render_task_list(&result)?)
    }

    fn runtime_mode_list(&self, json_output: bool) -> Result<String, RuntimeClientError> {
        let result =
            self.call_runtime_value(MODE_LIST_METHOD, None, RuntimeRequestClass::ReadOnly)?;
        validate_mode_list_result(&result)?;
        if json_output {
            return json_result("mode list", "mode_list", mode_list_payload(&result)?);
        }

        bounded_output(render_mode_list(&result)?)
    }

    fn call_runtime_value(
        &self,
        method: &str,
        params: Option<Value>,
        request_class: RuntimeRequestClass,
    ) -> Result<Value, RuntimeClientError> {
        let request_id = json!(1);
        let mut request = json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": request_id.clone(),
            "method": method
        });
        if let Some(params) = params {
            request["params"] = params;
        }
        let request_line =
            serde_json::to_string(&request).map_err(|_| RuntimeClientError::CommunicationFailed)?;
        let response_line = self.send_one_request(&request_line, request_class)?;
        parse_runtime_value_response(&response_line, &request_id)
            .map_err(|error| debug_invalid_response("parse_runtime_value_response", error))
    }

    fn send_one_request(
        &self,
        request_line: &str,
        request_class: RuntimeRequestClass,
    ) -> Result<String, RuntimeClientError> {
        let runtime_path = self.resolve_runtime_path();
        {
            let mut slot = self
                .session
                .lock()
                .map_err(|_| RuntimeClientError::CommunicationFailed)?;
            if let Some(session) = slot.as_mut() {
                return session.send(&runtime_path, request_line, self.timeout_for(request_class));
            }
        }
        let mut child = Command::new(runtime_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    RuntimeClientError::RuntimeUnavailable
                } else {
                    RuntimeClientError::CommunicationFailed
                }
            })?;

        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or(RuntimeClientError::CommunicationFailed)?;
            writeln!(stdin, "{request_line}")
                .map_err(|_| RuntimeClientError::CommunicationFailed)?;
        }

        let mut stdout = child
            .stdout
            .take()
            .ok_or(RuntimeClientError::CommunicationFailed)?;
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(read_bounded_response_line(&mut stdout));
        });

        let response = match receiver.recv_timeout(self.timeout_for(request_class)) {
            Ok(Ok(buffer)) => {
                let child_status = match child.try_wait() {
                    Ok(Some(status)) => Some(status),
                    Ok(None) => {
                        let _ = child.kill();
                        child.wait().ok()
                    }
                    Err(_) => {
                        let _ = child.kill();
                        child.wait().ok()
                    }
                };
                if buffer.is_empty() || buffer.len() > MAX_RESPONSE_BYTES {
                    if buffer.is_empty()
                        && release_artifact_soak_process_loss_requested()
                        && child_status.and_then(|status| status.code())
                            == Some(RELEASE_ARTIFACT_SOAK_PROCESS_LOSS_EXIT_CODE)
                    {
                        return Err(RuntimeClientError::ReleaseArtifactSoakProcessLoss);
                    }
                    debug_invalid_response_note(
                        "send_one_request",
                        "runtime response line is empty or exceeds MAX_RESPONSE_BYTES",
                    );
                    return Err(RuntimeClientError::InvalidResponse);
                }
                String::from_utf8(buffer).map_err(|_| {
                    debug_invalid_response_note(
                        "send_one_request",
                        "runtime response line is not valid utf-8",
                    );
                    RuntimeClientError::InvalidResponse
                })?
            }
            Ok(Err(_)) => {
                let _ = child.wait();
                return Err(RuntimeClientError::CommunicationFailed);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RuntimeClientError::TimedOut);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.wait();
                return Err(RuntimeClientError::CommunicationFailed);
            }
        };

        response
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
            .ok_or_else(|| {
                debug_invalid_response_note(
                    "send_one_request",
                    "runtime response has no JSON line",
                );
                RuntimeClientError::InvalidResponse
            })
    }

    fn resolve_runtime_path(&self) -> PathBuf {
        if let Some(path) = &self.config.runtime_path {
            return path.clone();
        }

        if let Ok(current_exe) = env::current_exe() {
            if let Some(parent) = current_exe.parent() {
                let sibling = parent.join(format!("brownie-runtime{}", env::consts::EXE_SUFFIX));
                if sibling.exists() {
                    return sibling;
                }
            }
        }

        PathBuf::from(format!("brownie-runtime{}", env::consts::EXE_SUFFIX))
    }

    fn timeout_for(&self, request_class: RuntimeRequestClass) -> Duration {
        match request_class {
            RuntimeRequestClass::ReadOnly => self.config.read_only_timeout,
            RuntimeRequestClass::ObjectiveExecution => self.config.objective_execution_timeout,
        }
    }

    fn accept_and_finalize_completed_run_if_available(
        &self,
        result: Value,
    ) -> Result<Value, RuntimeClientError> {
        let Some(target) = completion_acceptance_target(&result)? else {
            return Ok(result);
        };

        let acceptance_result = self.call_runtime_value(
            TASK_RUN_METHOD,
            Some(task_run_completion_acceptance_params(&target)),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_completion_acceptance_result(&acceptance_result)?;

        let accepted_route_params = accepted_completion_route_params(&target, false, None);
        let accepted_route = self.call_runtime_value(
            HEADLESS_RUN_DRIVE_METHOD,
            Some(accepted_route_params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_run_drive_result(&accepted_route)?;
        validate_accepted_completion_route(&accepted_route)?;

        let closure = object_field(&accepted_route, "completion_closure")?;
        let closure_fingerprint = display_string(closure, "closure_fingerprint")?;
        validate_sha256_fingerprint(&closure_fingerprint)?;
        let mut finalization_target = target;
        finalization_target.expected_start_session_sequence = required_u64(
            accepted_route
                .as_object()
                .ok_or(RuntimeClientError::InvalidResponse)?,
            "end_session_sequence",
        )?;
        let finalized_route_params = accepted_completion_route_params(
            &finalization_target,
            true,
            Some(&closure_fingerprint),
        );
        let finalized_route = self.call_runtime_value(
            HEADLESS_RUN_DRIVE_METHOD,
            Some(finalized_route_params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_run_drive_result(&finalized_route)?;
        validate_accepted_completion_route(&finalized_route)?;
        validate_completion_finalization(&finalized_route)?;

        // Preserve the original drive's status and stop_reason so that
        // downstream consumers see the actual task execution outcome
        // rather than the NoEligibleTask from the finalization route.
        let mut finalized = finalized_route;
        if let (Some(orig_obj), Some(fin_obj)) = (
            result.as_object(),
            finalized.as_object_mut(),
        ) {
            if let Some(status) = orig_obj.get("status") {
                fin_obj.insert("status".to_string(), status.clone());
            }
            if let Some(stop_reason) = orig_obj.get("stop_reason") {
                fin_obj.insert("stop_reason".to_string(), stop_reason.clone());
            }
        }
        Ok(finalized)
    }

    fn follow_parent_join_routes_if_available(
        &self,
        mut result: Value,
    ) -> Result<Value, RuntimeClientError> {
        for route_index in 0..CLI_RUN_MAX_PARENT_JOIN_ROUTES {
            let Some(target) = parent_join_route_target(&result)? else {
                return Ok(result);
            };

            let followup_drive = self.call_runtime_value(
                HEADLESS_RUN_DRIVE_METHOD,
                Some(parent_join_followup_drive_params(&target, route_index)),
                RuntimeRequestClass::ObjectiveExecution,
            )?;
            validate_headless_run_drive_result(&followup_drive)?;
            result = followup_drive;
        }

        Ok(result)
    }

    fn follow_objective_proposal_preflight_route_if_available(
        &self,
        result: Value,
    ) -> Result<Value, RuntimeClientError> {
        let Some(params) = objective_proposal_authorization_preflight_params(&result)? else {
            return Ok(result);
        };

        self.validate_objective_proposal_before_authorization(&params)?;
        let authorization_result = self.call_runtime_value(
            HEADLESS_CONTINUE_ONCE_METHOD,
            Some(params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        merge_objective_continue_result(result, authorization_result)
    }

    fn validate_objective_proposal_before_authorization(
        &self,
        authorization_params: &Value,
    ) -> Result<(), RuntimeClientError> {
        let Some(validator) = &self.proposal_validator else {
            return Ok(());
        };
        let target = object_field(
            authorization_params,
            "objective_proposal_authorization_preflight_target",
        )?;
        let run_id = required_display_string(target, "expected_run_id")?;
        let proposal_id = required_display_string(target, "expected_proposal_id")?;
        let inspected = self.call_runtime_value(
            PROPOSAL_INSPECT_METHOD,
            Some(json!({"run_id": run_id, "proposal_id": proposal_id})),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        let proposal = object_field(&inspected, "proposal")?;
        let operation = required_display_string(proposal, "operation")?;
        let proposal_path = required_display_string(proposal, "path")?;
        let path_fingerprint = format!("sha256:{:x}", Sha256::digest(proposal_path.as_bytes()));
        if required_display_string(proposal, "proposal_id")? != proposal_id
            || operation != required_display_string(target, "expected_operation")?
            || path_fingerprint != required_display_string(target, "expected_path_fingerprint")?
            || required_display_string(proposal, "validation_status")? != "Valid"
            || required_display_string(proposal, "approval_status")? != "Pending"
            || required_bool(proposal, "diff_redacted")?
            || !matches!(
                operation.as_str(),
                "create_file" | "replace_file" | "patch_file"
            )
        {
            return Err(RuntimeClientError::InvalidResponse);
        }
        let truncated = required_bool(proposal, "truncated")?;
        let events = if operation == "patch_file" || truncated {
            Some(self.call_runtime_value(
                RUN_EVENTS_METHOD,
                Some(json!({"run_id": run_id, "include_patch_material": true})),
                RuntimeRequestClass::ObjectiveExecution,
            )?)
        } else {
            None
        };
        let material = if operation == "patch_file" {
            extract_patch_file_apply_material(
                events.as_ref().ok_or(RuntimeClientError::InvalidResponse)?,
                proposal,
            )?
        } else {
            let content = if truncated {
                extract_exact_full_file_apply_material(events.as_ref(), proposal, &run_id)?
                    .ok_or(RuntimeClientError::InvalidResponse)?
            } else {
                required_workspace_write_content(proposal, "content_preview")?
            };
            if display_usize(proposal, "content_chars")? != content.chars().count() {
                return Err(RuntimeClientError::InvalidResponse);
            }
            json!({"replacement_content": content})
        };
        let mut review_params = material
            .as_object()
            .cloned()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        review_params.insert("run_id".into(), Value::String(run_id));
        review_params.insert("proposal_id".into(), Value::String(proposal_id));
        // This is a read-only review, not an apply authorization. The external
        // policy inspects current content; the post-approval gate still binds
        // its validation to Runtime's actual preflight snapshot before apply.
        validator.validate_for_stage(
            &inspected,
            &Value::Object(review_params),
            "before_authorization",
        )
    }

    fn follow_objective_proposal_apply_route_if_available(
        &self,
        result: Value,
        objective_scope: Option<&str>,
    ) -> Result<Value, RuntimeClientError> {
        let Some(inspect_params) = objective_proposal_inspect_params(&result)
            .map_err(|error| debug_invalid_response("objective_proposal_inspect_params", error))?
        else {
            return Ok(result);
        };
        let proposal = self.call_runtime_value(
            PROPOSAL_INSPECT_METHOD,
            Some(inspect_params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        let operation = inspected_proposal_operation(&proposal)?;
        let needs_material = operation == "patch_file"
            || (matches!(operation.as_str(), "create_file" | "replace_file")
                && object_field(&proposal, "proposal")?
                    .get("truncated")
                    .and_then(Value::as_bool)
                    == Some(true));
        let patch_material = if needs_material {
            let run_id = objective_proposal_apply_run_id(&result)?;
            Some(self.call_runtime_value(
                RUN_EVENTS_METHOD,
                Some(json!({ "run_id": run_id, "include_patch_material": true })),
                RuntimeRequestClass::ObjectiveExecution,
            )?)
        } else {
            None
        };
        let preparation = objective_proposal_apply_params_with_patch_material(
            &result,
            &proposal,
            patch_material.as_ref(),
            objective_scope,
        )
        .map_err(|error| debug_invalid_response("objective_proposal_apply_params", error))?;
        let params = match preparation {
            ObjectiveProposalApplyPreparation::Apply(params) => params,
            ObjectiveProposalApplyPreparation::Skip => return Ok(result),
            ObjectiveProposalApplyPreparation::Blocked(apply_result) => {
                let outcome =
                    classify_direct_proposal_apply_result(&apply_result).map_err(|error| {
                        debug_invalid_response("classify_dirty_workspace_proposal_apply", error)
                    })?;
                return merge_direct_proposal_apply_result(result, apply_result, outcome).map_err(
                    |error| debug_invalid_response("merge_dirty_workspace_proposal_apply", error),
                );
            }
        };

        if let Some(validator) = &self.proposal_validator {
            validator.validate(&proposal, &params)?;
        }
        let apply_result = self.call_runtime_value(
            PROPOSAL_APPLY_METHOD,
            Some(params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        let apply_result =
            canonicalize_direct_proposal_apply_result(apply_result).map_err(|error| {
                debug_invalid_response("canonicalize_direct_proposal_apply_result", error)
            })?;
        let outcome = classify_direct_proposal_apply_result(&apply_result).map_err(|error| {
            debug_invalid_response("classify_direct_proposal_apply_result", error)
        })?;
        merge_direct_proposal_apply_result(result, apply_result, outcome)
            .map_err(|error| debug_invalid_response("merge_direct_proposal_apply_result", error))
    }

    fn follow_objective_apply_verification_route_if_available(
        &self,
        result: Value,
    ) -> Result<Value, RuntimeClientError> {
        let Some(params) = objective_apply_verification_params(&result)? else {
            return Ok(result);
        };

        let verification_result = self.call_runtime_value(
            HEADLESS_CONTINUE_ONCE_METHOD,
            Some(params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_continue_once_result(&verification_result)?;
        validate_objective_apply_verification_result(&verification_result)?;
        merge_objective_continue_result(result, verification_result)
    }

    fn follow_objective_completion_acceptance_route_if_available(
        &self,
        result: Value,
    ) -> Result<Value, RuntimeClientError> {
        let Some(params) = objective_completion_acceptance_params(&result)? else {
            return Ok(result);
        };

        let completion_result = self.call_runtime_value(
            HEADLESS_CONTINUE_ONCE_METHOD,
            Some(params),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_continue_once_result(&completion_result)?;
        validate_objective_completion_acceptance_result(&completion_result)?;
        merge_objective_continue_result(result, completion_result)
    }

    fn close_and_finalize_objective_completion_if_available(
        &self,
        result: Value,
    ) -> Result<Value, RuntimeClientError> {
        let Some(target) = objective_completion_close_target(&result)? else {
            return Ok(result);
        };

        let close_route = self.call_runtime_value(
            HEADLESS_RUN_DRIVE_METHOD,
            Some(accepted_completion_route_params(&target, false, None)),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_run_drive_result(&close_route)?;
        validate_objective_completion_close_route(&close_route)?;
        let close_route = merge_objective_drive_result(&result, close_route)?;

        let closure = object_field(&close_route, "completion_closure")?;
        let closure_fingerprint = required_display_string(closure, "closure_fingerprint")?;
        validate_sha256_fingerprint(&closure_fingerprint)?;
        let mut finalization_target = target;
        finalization_target.expected_start_session_sequence = required_u64(
            close_route
                .as_object()
                .ok_or(RuntimeClientError::InvalidResponse)?,
            "end_session_sequence",
        )?;
        let finalized_route = self.call_runtime_value(
            HEADLESS_RUN_DRIVE_METHOD,
            Some(accepted_completion_route_params(
                &finalization_target,
                true,
                Some(&closure_fingerprint),
            )),
            RuntimeRequestClass::ObjectiveExecution,
        )?;
        validate_headless_run_drive_result(&finalized_route)?;
        validate_objective_completion_close_route(&finalized_route)?;
        validate_completion_finalization(&finalized_route)?;
        merge_objective_drive_result(&close_route, finalized_route)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeRequestClass {
    ReadOnly,
    ObjectiveExecution,
}

// Resume is an objective-continuation pipeline. Its initial task-list read
// reconstructs the route and can inspect a large durable headless state, so it
// must share the continuation budget rather than the interactive read-only
// budget used by `brownie task list`.
fn resume_task_list_request_class() -> RuntimeRequestClass {
    RuntimeRequestClass::ObjectiveExecution
}

fn env_timeout(name: &str, default_ms: u64) -> Duration {
    env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

fn read_bounded_response_line(stdout: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stdout.read(&mut byte)? {
            0 => break,
            _ => {
                buffer.push(byte[0]);
                if byte[0] == b'\n' || buffer.len() > MAX_RESPONSE_BYTES {
                    break;
                }
            }
        }
    }
    Ok(buffer)
}

#[cfg(test)]
fn parse_runtime_status_response(
    line: &str,
    expected_id: &Value,
) -> Result<RuntimeStatus, RuntimeClientError> {
    parse_runtime_status_result(parse_runtime_value_response(line, expected_id)?)
}

fn parse_runtime_value_response(
    line: &str,
    expected_id: &Value,
) -> Result<Value, RuntimeClientError> {
    let raw: Value = serde_json::from_str(line).map_err(|_| {
        debug_invalid_response_note("parse_runtime_value_response", "invalid json");
        RuntimeClientError::InvalidResponse
    })?;
    let response: JsonRpcResponse<Value> = serde_json::from_value(raw).map_err(|_| {
        debug_invalid_response_note("parse_runtime_value_response", "invalid json-rpc envelope");
        RuntimeClientError::InvalidResponse
    })?;

    if response.jsonrpc != JSONRPC_VERSION || response.id != *expected_id {
        debug_invalid_response_note(
            "parse_runtime_value_response",
            "json-rpc version or id mismatch",
        );
        return Err(RuntimeClientError::InvalidResponse);
    }

    match (response.result, response.error) {
        (Some(result), None) => Ok(result),
        (None, Some(error)) => {
            if env::var_os("BROWNIE_CLI_DEBUG_INVALID_RESPONSE").is_some() {
                eprintln!(
                    "brownie debug: runtime error {}: {}",
                    error.code, error.message
                );
            }
            Err(RuntimeClientError::RuntimeError)
        }
        _ => Err(RuntimeClientError::InvalidResponse),
    }
}

fn parse_runtime_status_result(result: Value) -> Result<RuntimeStatus, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let valid_keys = ["name", "version", "status"];
    if object.len() != valid_keys.len()
        || object.keys().any(|key| !valid_keys.contains(&key.as_str()))
    {
        return Err(RuntimeClientError::InvalidResponse);
    }

    for key in ["name", "version"] {
        let Some(value) = object.get(key).and_then(Value::as_str) else {
            return Err(RuntimeClientError::InvalidResponse);
        };
        if value.is_empty() || value.chars().count() > MAX_STATUS_FIELD_CHARS {
            return Err(RuntimeClientError::InvalidResponse);
        }
    }

    let Some(status) = object.get("status").and_then(Value::as_str) else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    if !matches!(status, "Ready" | "Starting" | "Stopping" | "Error") {
        return Err(RuntimeClientError::InvalidResponse);
    }

    serde_json::from_value::<RuntimeStatus>(Value::Object(object.clone()))
        .map_err(|_| RuntimeClientError::InvalidResponse)
}

fn json_result(command: &str, key: &str, result: Value) -> Result<String, RuntimeClientError> {
    let mut payload = serde_json::Map::new();
    payload.insert("ok".to_string(), Value::Bool(true));
    payload.insert("command".to_string(), Value::String(command.to_string()));
    payload.insert(
        "exit_code".to_string(),
        Value::Number(serde_json::Number::from(0_u8)),
    );
    if let Some(automation) = result
        .as_object()
        .and_then(|object| object.get("automation"))
        .cloned()
    {
        payload.insert("automation".to_string(), automation);
    }
    payload.insert(key.to_string(), result);
    bounded_output(format!("{}\n", Value::Object(payload)))
}

fn attest_phase_loop_claim_id(payload: Value) -> Result<Value, RuntimeClientError> {
    let Some(claim_id) = env::var_os(PHASE_LOOP_CLAIM_ID_ENV) else {
        // The controller deliberately rejects an omitted attestation.  Keep
        // the payload unaugmented so that an absent claim cannot be turned
        // into an implicit or synthetic identity here.
        return Ok(payload);
    };
    let claim_id = claim_id
        .into_string()
        .map_err(|_| RuntimeClientError::InvalidResponse)?;
    if claim_id.is_empty() || claim_id.chars().count() > MAX_TEXT_FIELD_CHARS {
        return Err(RuntimeClientError::InvalidResponse);
    }

    let admission_path =
        env::var_os(PHASE_LOOP_ADMISSION_FILE_ENV).ok_or(RuntimeClientError::InvalidResponse)?;
    let admission_text =
        std::fs::read_to_string(admission_path).map_err(|_| RuntimeClientError::InvalidResponse)?;
    let admission: Value =
        serde_json::from_str(&admission_text).map_err(|_| RuntimeClientError::InvalidResponse)?;
    let admitted_claim_id = admission
        .get("claim_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let admitted_snapshot = admission
        .as_object()
        .and_then(|object| {
            Some((
                object.get("selected_todo_id")?.clone(),
                object.get("selected_todo_sha256")?.clone(),
                object.get("queue_generation")?.clone(),
                object.get("queue_fingerprint")?.clone(),
            ))
        })
        .ok_or(RuntimeClientError::InvalidResponse)?;
    attest_phase_loop_claim_id_payload(payload, &claim_id, admitted_claim_id, &admitted_snapshot)
}

fn canonicalize_attested_todo_id(value: &str) -> Result<String, RuntimeClientError> {
    if value.is_empty() {
        return Err(RuntimeClientError::InvalidResponse);
    }
    if value.chars().count() <= MAX_ATTESTED_TODO_ID_CHARS {
        return Ok(value.to_string());
    }
    let prefix: String = value.chars().take(ATTESTED_TODO_ID_PREFIX_CHARS).collect();
    let canonical = format!("{}~{}", prefix, sha256_fingerprint(value.as_bytes()));
    if canonical.chars().count() > MAX_ATTESTED_TODO_ID_CHARS {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(canonical)
}

fn attest_phase_loop_claim_id_payload(
    mut payload: Value,
    claim_id: &str,
    admitted_claim_id: &str,
    admitted_snapshot: &(Value, Value, Value, Value),
) -> Result<Value, RuntimeClientError> {
    if claim_id.is_empty()
        || claim_id.chars().count() > MAX_TEXT_FIELD_CHARS
        || admitted_claim_id.is_empty()
        || claim_id != admitted_claim_id
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let object = payload
        .as_object_mut()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let selected_todo_id = admitted_snapshot
        .0
        .as_str()
        .ok_or(RuntimeClientError::InvalidResponse)
        .and_then(canonicalize_attested_todo_id)?;
    let selected_todo_id = Value::String(selected_todo_id);
    object.insert(
        "phase_loop_claim_id".to_string(),
        Value::String(claim_id.to_string()),
    );
    if let Some(automation) = object.get_mut("automation").and_then(Value::as_object_mut) {
        automation.insert(
            "phase_loop_claim_id".to_string(),
            Value::String(claim_id.to_string()),
        );
        automation.insert(
            "phase_loop_selected_todo_id".to_string(),
            selected_todo_id.clone(),
        );
        automation.insert(
            "phase_loop_selected_todo_sha256".to_string(),
            admitted_snapshot.1.clone(),
        );
        automation.insert(
            "phase_loop_queue_generation".to_string(),
            admitted_snapshot.2.clone(),
        );
        automation.insert(
            "phase_loop_queue_fingerprint".to_string(),
            admitted_snapshot.3.clone(),
        );
    }
    object.insert("phase_loop_selected_todo_id".to_string(), selected_todo_id);
    object.insert(
        "phase_loop_selected_todo_sha256".to_string(),
        admitted_snapshot.1.clone(),
    );
    object.insert(
        "phase_loop_queue_generation".to_string(),
        admitted_snapshot.2.clone(),
    );
    object.insert(
        "phase_loop_queue_fingerprint".to_string(),
        admitted_snapshot.3.clone(),
    );
    Ok(payload)
}

fn bounded_output(output: String) -> Result<String, RuntimeClientError> {
    if output.chars().count() > MAX_RENDERED_OUTPUT_CHARS {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(output)
}

fn status_payload(status: &RuntimeStatus) -> Result<Value, RuntimeClientError> {
    let value = serde_json::to_value(status).map_err(|_| RuntimeClientError::InvalidResponse)?;
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut payload = serde_json::Map::new();
    for key in ["name", "version", "status"] {
        if let Some(value) = object.get(key) {
            payload.insert(key.to_string(), bounded_json_string(value)?);
        }
    }
    Ok(Value::Object(payload))
}

fn task_inspect_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let task = object_field(result, "task")?;
    let run = object_field(result, "run")?;
    let progress = optional_object_field(run, "progress_snapshot");

    let mut payload = serde_json::Map::new();
    payload.insert("task".to_string(), project_task_row(task)?);
    payload.insert("run".to_string(), project_run_summary(run, progress)?);
    Ok(Value::Object(payload))
}

fn run_inspect_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let run = object_field(result, "run")?;
    let progress = optional_object_field(run, "progress_snapshot");
    project_run_summary(run, progress)
}

fn recovery_probe_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let admission_state = display_string(object, "admission_state")?;
    let recovery_recommendation = display_string(object, "recovery_recommendation")?;
    let mut payload = serde_json::Map::new();
    for key in [
        "admission_state",
        "session_id",
        "drive_id",
        "journey_id",
        "objective_fingerprint",
        "recovery_recommendation",
    ] {
        payload.insert(
            key.to_string(),
            bounded_json_string(object.get(key).ok_or(RuntimeClientError::InvalidResponse)?)?,
        );
    }
    for key in ["task_id", "run_id", "journey_fingerprint"] {
        if let Some(value) = object.get(key) {
            payload.insert(key.to_string(), bounded_json_optional_string(value)?);
        } else {
            payload.insert(key.to_string(), Value::Null);
        }
    }
    let next_invocation = match admission_state.as_str() {
        "persisted" => recovery_scoped_resume_next_invocation(object)?,
        "not_persisted" => json!({
            "command": "run",
            "arguments": ["<original-objective>"]
        }),
        "unknown" => Value::Null,
        _ => return Err(RuntimeClientError::InvalidResponse),
    };
    let controller_action = match admission_state.as_str() {
        "persisted" => "resume",
        "not_persisted" => "run",
        "unknown" => "return_to_supervisor",
        _ => return Err(RuntimeClientError::InvalidResponse),
    };
    payload.insert("controller_action".to_string(), json!(controller_action));
    payload.insert("next_invocation".to_string(), next_invocation.clone());
    payload.insert(
        "automation".to_string(),
        json!({
            "schema_version": 1,
            "outcome_scope": "recovery_probe",
            "status": admission_state,
            "class": "recovery_probe",
            "outcome_source": "runtime",
            "admission_state": admission_state,
            "task_id": object.get("task_id").cloned().unwrap_or(Value::Null),
            "run_id": object.get("run_id").cloned().unwrap_or(Value::Null),
            "journey_id": object.get("journey_id").cloned().unwrap_or(Value::Null),
            "controller_action": controller_action,
            "recovery_recommendation": recovery_recommendation,
            "next_invocation": next_invocation,
        }),
    );
    Ok(Value::Object(payload))
}

fn recovery_scoped_resume_next_invocation(
    object: &serde_json::Map<String, Value>,
) -> Result<Value, RuntimeClientError> {
    let session_id = required_display_string(object, "session_id")?;
    let journey_id = required_display_string(object, "journey_id")?;
    let task_id = object
        .get("task_id")
        .filter(|value| !value.is_null())
        .map(bounded_string)
        .transpose()?
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let run_id = object
        .get("run_id")
        .filter(|value| !value.is_null())
        .map(bounded_string)
        .transpose()?
        .ok_or(RuntimeClientError::InvalidResponse)?;
    Ok(json!({
        "command": "resume",
        "arguments": [
            "--session-id",
            session_id,
            "--journey-id",
            journey_id,
            "--task-id",
            task_id,
            "--run-id",
            run_id
        ],
        "scope": {
            "session_id": session_id,
            "journey_id": journey_id,
            "task_id": task_id,
            "run_id": run_id
        }
    }))
}

fn task_list_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let tasks = object
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let progress = object_field(result, "progress_overview")?;

    let mut payload = serde_json::Map::new();
    payload.insert(
        "task_count".to_string(),
        Value::Number(serde_json::Number::from(display_usize_or(
            progress,
            "task_count",
            tasks.len(),
        )?)),
    );
    payload.insert(
        "runnable_count".to_string(),
        Value::Number(serde_json::Number::from(display_usize_or(
            progress,
            "runnable_count",
            array_len(progress, "runnable_task_ids")?,
        )?)),
    );
    payload.insert(
        "blocked_count".to_string(),
        Value::Number(serde_json::Number::from(display_usize_or(
            progress,
            "blocked_count",
            array_len(progress, "blocked_task_ids")?,
        )?)),
    );
    payload.insert(
        "terminal_count".to_string(),
        Value::Number(serde_json::Number::from(display_usize_or(
            progress,
            "terminal_count",
            array_len(progress, "terminal_task_ids")?,
        )?)),
    );
    let parent_join_ready_ids =
        optional_array_field_checked(progress, "parent_join_ready_task_ids")?;
    let parent_join_ready_count = display_usize_or(
        progress,
        "parent_join_ready_count",
        parent_join_ready_ids.map(Vec::len).unwrap_or(0),
    )?;
    payload.insert(
        "parent_join_ready_count".to_string(),
        Value::Number(serde_json::Number::from(parent_join_ready_count)),
    );
    if let Some(value) = progress.get("source_fingerprint") {
        payload.insert(
            "source_fingerprint".to_string(),
            bounded_json_string(value)?,
        );
    }
    if let Some(value) = progress.get("aggregate_sequence") {
        payload.insert(
            "aggregate_sequence".to_string(),
            Value::Number(required_number(value)?),
        );
    }
    if let Some(counts) = optional_object_field_checked(progress, "status_counts")? {
        payload.insert("status_counts".to_string(), project_usize_object(counts)?);
    }
    payload.insert(
        "stage_counts".to_string(),
        project_progress_groups(progress, "stage_counts", &["current_stage"])?,
    );
    payload.insert(
        "next_action_sets".to_string(),
        project_progress_groups(progress, "next_action_sets", &["next_action"])?,
    );
    payload.insert(
        "blocked_sets".to_string(),
        project_progress_groups(progress, "blocked_sets", &["current_stage", "next_action"])?,
    );
    payload.insert(
        "headless_route_candidates".to_string(),
        project_route_candidates(progress)?,
    );
    payload.insert("tasks".to_string(), project_task_rows(tasks)?);
    payload.insert(
        "truncated".to_string(),
        json!({
            "tasks": display_usize_or(progress, "task_count", tasks.len())? > tasks.len() || tasks.len() > MAX_TASK_LIST_ROWS,
            "stage_counts": capped_array_len(progress, "stage_counts")? > MAX_TASK_LIST_GROUP_ROWS,
            "next_action_sets": capped_array_len(progress, "next_action_sets")? > MAX_TASK_LIST_GROUP_ROWS,
            "blocked_sets": capped_array_len(progress, "blocked_sets")? > MAX_TASK_LIST_GROUP_ROWS,
            "headless_route_candidates": capped_array_len(progress, "headless_route_candidates")? > MAX_HEADLESS_ROUTE_ROWS
        }),
    );
    Ok(Value::Object(payload))
}

fn mode_list_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let modes = object
        .get("modes")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut projected = Vec::new();
    for mode in modes.iter().take(MAX_MODE_LIST_ROWS) {
        let mode = mode
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let permissions = mode
            .get("permissions")
            .and_then(Value::as_object)
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let mut projected_mode = serde_json::Map::new();
        for key in ["mode_id", "display_name", "role_definition"] {
            let value = mode.get(key).ok_or(RuntimeClientError::InvalidResponse)?;
            projected_mode.insert(key.to_string(), bounded_json_string(value)?);
        }
        let mut projected_permissions = serde_json::Map::new();
        for key in [
            "read_only",
            "workspace_write",
            "process_exec",
            "network_access",
            "llm_provider_access",
            "service_control",
            "destructive",
            "can_spawn_subtasks",
            "codebase_index",
        ] {
            projected_permissions.insert(
                key.to_string(),
                Value::Bool(display_bool(permissions, key)?),
            );
        }
        projected_mode.insert(
            "permissions".to_string(),
            Value::Object(projected_permissions),
        );
        projected.push(Value::Object(projected_mode));
    }
    Ok(json!({
        "mode_count": modes.len(),
        "modes": projected,
        "truncated": modes.len() > MAX_MODE_LIST_ROWS
    }))
}

fn project_task_rows(tasks: &[Value]) -> Result<Value, RuntimeClientError> {
    let mut rows = Vec::new();
    for task in tasks.iter().take(MAX_TASK_LIST_ROWS) {
        rows.push(project_task_row(
            task.as_object()
                .ok_or(RuntimeClientError::InvalidResponse)?,
        )?);
    }
    Ok(Value::Array(rows))
}

fn project_task_row(task: &serde_json::Map<String, Value>) -> Result<Value, RuntimeClientError> {
    let mut row = serde_json::Map::new();
    for key in ["task_id", "run_id", "status"] {
        let value = task.get(key).ok_or(RuntimeClientError::InvalidResponse)?;
        row.insert(key.to_string(), bounded_json_string(value)?);
    }
    Ok(Value::Object(row))
}

fn project_run_summary(
    run: &serde_json::Map<String, Value>,
    progress: Option<&serde_json::Map<String, Value>>,
) -> Result<Value, RuntimeClientError> {
    let mut payload = serde_json::Map::new();
    for key in ["run_id", "task_id", "status"] {
        if let Some(value) = run.get(key) {
            payload.insert(key.to_string(), bounded_json_optional_string(value)?);
        }
    }
    if let Some(progress) = progress {
        for (source_key, target_key) in [
            ("current_stage", "current_stage"),
            ("next_action", "next_action"),
        ] {
            if let Some(value) = progress.get(source_key) {
                payload.insert(target_key.to_string(), bounded_json_string(value)?);
            }
        }
    }
    if let Some(value) = run.get("event_count") {
        payload.insert(
            "event_count".to_string(),
            Value::Number(required_number(value)?),
        );
    }
    Ok(Value::Object(payload))
}

fn project_usize_object(
    object: &serde_json::Map<String, Value>,
) -> Result<Value, RuntimeClientError> {
    let mut payload = serde_json::Map::new();
    for (key, value) in object {
        payload.insert(key.clone(), Value::Number(required_number(value)?));
    }
    Ok(Value::Object(payload))
}

fn project_progress_groups(
    progress: &serde_json::Map<String, Value>,
    key: &str,
    string_keys: &[&str],
) -> Result<Value, RuntimeClientError> {
    let Some(groups) = optional_array_field_checked(progress, key)? else {
        return Ok(Value::Array(Vec::new()));
    };
    let mut projected = Vec::new();
    for group in groups.iter().take(MAX_TASK_LIST_GROUP_ROWS) {
        let group = group
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let mut payload = serde_json::Map::new();
        for string_key in string_keys {
            let value = group
                .get(*string_key)
                .ok_or(RuntimeClientError::InvalidResponse)?;
            payload.insert((*string_key).to_string(), bounded_json_string(value)?);
        }
        let task_count = display_count(group, "task_count", "task_ids")?;
        payload.insert(
            "task_count".to_string(),
            Value::Number(serde_json::Number::from(task_count)),
        );
        projected.push(Value::Object(payload));
    }
    Ok(Value::Array(projected))
}

fn project_route_candidates(
    progress: &serde_json::Map<String, Value>,
) -> Result<Value, RuntimeClientError> {
    let Some(candidates) = optional_array_field_checked(progress, "headless_route_candidates")?
    else {
        return Ok(Value::Array(Vec::new()));
    };
    let mut projected = Vec::new();
    for candidate in candidates.iter().take(MAX_HEADLESS_ROUTE_ROWS) {
        let candidate = candidate
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let mut payload = serde_json::Map::new();
        for key in ["kind", "next_action"] {
            let value = candidate
                .get(key)
                .ok_or(RuntimeClientError::InvalidResponse)?;
            payload.insert(key.to_string(), bounded_json_string(value)?);
        }
        payload.insert(
            "priority".to_string(),
            Value::Number(serde_json::Number::from(display_usize(
                candidate, "priority",
            )?)),
        );
        if let Some(value) = candidate.get("task_id") {
            payload.insert("task_id".to_string(), bounded_json_optional_string(value)?);
        }
        if let Some(value) = candidate.get("run_id") {
            payload.insert("run_id".to_string(), bounded_json_optional_string(value)?);
        }
        projected.push(Value::Object(payload));
    }
    Ok(Value::Array(projected))
}

fn capped_array_len(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<usize, RuntimeClientError> {
    Ok(optional_array_field_checked(object, key)?
        .map(Vec::len)
        .unwrap_or(0))
}

fn validate_task_inspect_result(result: &Value) -> Result<(), RuntimeClientError> {
    object_field(result, "task")?;
    object_field(result, "run")?;
    Ok(())
}

fn validate_run_inspect_result(result: &Value) -> Result<(), RuntimeClientError> {
    object_field(result, "run")?;
    Ok(())
}

fn validate_headless_run_recovery_probe_result(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let admission_state = required_display_string(object, "admission_state")?;
    if !matches!(
        admission_state.as_str(),
        "persisted" | "not_persisted" | "unknown"
    ) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "session_id",
        "drive_id",
        "journey_id",
        "objective_fingerprint",
        "recovery_recommendation",
    ] {
        required_display_string(object, key)?;
    }
    validate_sha256_fingerprint(&display_string(object, "objective_fingerprint")?)?;
    optional_bounded_string(object, "task_id")?;
    optional_bounded_string(object, "run_id")?;
    if let Some(value) = object
        .get("journey_fingerprint")
        .filter(|value| !value.is_null())
    {
        validate_sha256_fingerprint(&bounded_string(value)?)?;
    }
    if admission_state == "unknown"
        && (object
            .get("task_id")
            .filter(|value| !value.is_null())
            .is_some()
            || object
                .get("run_id")
                .filter(|value| !value.is_null())
                .is_some())
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(())
}

fn validate_task_list_result(result: &Value) -> Result<(), RuntimeClientError> {
    let tasks = result
        .as_object()
        .and_then(|object| object.get("tasks"))
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    for task in tasks {
        task.as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
    }
    let progress = object_field(result, "progress_overview")?;
    array_len(progress, "runnable_task_ids")?;
    array_len(progress, "blocked_task_ids")?;
    array_len(progress, "terminal_task_ids")?;
    if let Some(ids) = optional_array_field_checked(progress, "parent_join_ready_task_ids")? {
        validate_string_array(ids)?;
    }
    if let Some(counts) = optional_object_field_checked(progress, "status_counts")? {
        validate_usize_values(counts)?;
    }
    validate_progress_group_array(progress, "stage_counts")?;
    validate_progress_group_array(progress, "next_action_sets")?;
    validate_progress_group_array(progress, "blocked_sets")?;
    validate_progress_group_array(progress, "headless_route_candidates")?;
    Ok(())
}

fn validate_mode_list_result(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let modes = object
        .get("modes")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    for mode in modes.iter().take(MAX_MODE_LIST_ROWS) {
        let mode = mode
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        required_display_string(mode, "mode_id")?;
        required_display_string(mode, "display_name")?;
        required_display_string(mode, "role_definition")?;
        let permissions = mode
            .get("permissions")
            .and_then(Value::as_object)
            .ok_or(RuntimeClientError::InvalidResponse)?;
        for key in [
            "read_only",
            "workspace_write",
            "process_exec",
            "network_access",
            "llm_provider_access",
            "service_control",
            "destructive",
            "can_spawn_subtasks",
            "codebase_index",
        ] {
            required_bool(permissions, key)?;
        }
    }
    Ok(())
}

fn validate_headless_run_drive_result(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    for key in ["status", "session_id", "drive_id", "next_action"] {
        required_display_string(object, key)?;
    }
    if let Some(closure) = optional_object_field(object, "completion_closure") {
        required_display_string(closure, "status")?;
    }
    validate_optional_execution_outcome(object)?;
    Ok(())
}

fn is_headless_run_drive_result(result: &Value) -> bool {
    result
        .as_object()
        .map(|object| object.contains_key("drive_id"))
        .unwrap_or(false)
}

fn validate_headless_run_advance_result(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let status = required_display_string(object, "status")?;
    if !matches!(
        status.as_str(),
        "stale_progress" | "no_eligible_task" | "task_in_progress" | "task_executed"
    ) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "session_id",
        "advance_id",
        "stop_reason",
        "checkpoint_fingerprint",
        "next_action",
    ] {
        required_display_string(object, key)?;
    }
    validate_sha256_fingerprint(&display_string(object, "checkpoint_fingerprint")?)?;
    required_u64(object, "session_sequence")?;
    required_bool(object, "replayed")?;
    display_usize(object, "step_count")?;
    display_usize(object, "executed_count")?;
    display_usize(object, "replayed_count")?;
    let start_progress = object_field(result, "start_progress")?;
    validate_sha256_fingerprint(&required_display_string(
        start_progress,
        "progress_fingerprint",
    )?)?;
    required_u64(start_progress, "aggregate_sequence")?;
    if let Some(post_progress) = optional_object_field(object, "post_progress") {
        validate_sha256_fingerprint(&required_display_string(
            post_progress,
            "progress_fingerprint",
        )?)?;
        required_u64(post_progress, "aggregate_sequence")?;
    }
    let steps = optional_array_field_checked(object, "steps")?
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if steps.len() != display_usize(object, "step_count")? {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for step in steps {
        validate_headless_continue_step_result(step)?;
    }
    validate_optional_execution_outcome(object)?;
    Ok(())
}

fn validate_headless_continue_step_result(step: &Value) -> Result<(), RuntimeClientError> {
    let object = step
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let status = required_display_string(object, "status")?;
    if !matches!(
        status.as_str(),
        "stale_progress" | "no_eligible_task" | "task_in_progress" | "task_executed"
    ) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in ["current_progress_fingerprint", "next_action"] {
        required_display_string(object, key)?;
    }
    validate_sha256_fingerprint(&display_string(object, "current_progress_fingerprint")?)?;
    required_u64(object, "current_aggregate_sequence")?;
    optional_bounded_string(object, "decision_id")?;
    optional_bounded_string(object, "continuation_id")?;
    optional_bounded_string(object, "selected_task_id")?;
    optional_bounded_string(object, "selected_run_id")?;
    optional_bounded_string(object, "post_progress_fingerprint")?;
    optional_u64(object, "post_aggregate_sequence")?;
    display_usize(object, "candidate_count")?;
    required_bool(object, "replayed")?;
    Ok(())
}

fn validate_completion_acceptance_result(result: &Value) -> Result<(), RuntimeClientError> {
    let acceptance = object_field(result, "completion_acceptance")?;
    for key in [
        "acceptance_id",
        "task_id",
        "run_id",
        "status",
        "terminal_completion_fingerprint",
        "acceptance_fingerprint",
        "verifier_gate_status",
        "next_action",
    ] {
        required_display_string(acceptance, key)?;
    }
    if display_string(acceptance, "status")? != "AcceptedComplete" {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&display_string(
        acceptance,
        "terminal_completion_fingerprint",
    )?)?;
    validate_sha256_fingerprint(&display_string(acceptance, "acceptance_fingerprint")?)?;
    Ok(())
}

fn validate_accepted_completion_route(result: &Value) -> Result<(), RuntimeClientError> {
    let accepted = object_field(result, "accepted_completion")?;
    for key in [
        "task_id",
        "run_id",
        "acceptance_id",
        "status",
        "terminal_completion_fingerprint",
        "acceptance_fingerprint",
        "verifier_gate_status",
        "next_action",
    ] {
        required_display_string(accepted, key)?;
    }
    if display_string(accepted, "status")? != "AcceptedComplete" {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&display_string(
        accepted,
        "terminal_completion_fingerprint",
    )?)?;
    validate_sha256_fingerprint(&display_string(accepted, "acceptance_fingerprint")?)?;
    Ok(())
}

fn validate_completion_finalization(result: &Value) -> Result<(), RuntimeClientError> {
    let finalization = object_field(result, "completion_finalization")?;
    for key in [
        "finalization_fingerprint",
        "closure_fingerprint",
        "progress_fingerprint",
        "status",
        "next_action",
    ] {
        required_display_string(finalization, key)?;
    }
    if display_string(finalization, "status")? != "finalized" {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&display_string(finalization, "finalization_fingerprint")?)?;
    validate_sha256_fingerprint(&display_string(finalization, "closure_fingerprint")?)?;
    validate_sha256_fingerprint(&display_string(finalization, "progress_fingerprint")?)?;
    Ok(())
}

fn validate_headless_continue_once_result(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let status = required_display_string(object, "status")?;
    if !matches!(
        status.as_str(),
        "stale_progress" | "no_eligible_task" | "task_in_progress" | "task_executed"
    ) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "expected_progress_fingerprint",
        "current_progress_fingerprint",
        "next_action",
    ] {
        required_display_string(object, key)?;
    }
    required_u64(object, "expected_aggregate_sequence")?;
    required_u64(object, "current_aggregate_sequence")?;
    display_usize(object, "candidate_count")?;
    required_bool(object, "stale")?;
    required_bool(object, "replayed")?;
    optional_bounded_string(object, "decision_id")?;
    optional_bounded_string(object, "continuation_id")?;
    optional_bounded_string(object, "selected_task_id")?;
    optional_bounded_string(object, "selected_run_id")?;
    optional_bounded_string(object, "post_progress_fingerprint")?;
    optional_u64(object, "post_aggregate_sequence")?;
    if let Some(context) = optional_object_field(object, "selected_headless_journey_context") {
        validate_selected_headless_journey_context(context)?;
    }
    validate_optional_execution_outcome(object)?;
    Ok(())
}

fn validate_selected_headless_journey_context(
    context: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    if display_string(context, "kind")? != "headless_journey_context"
        || display_string(context, "selection_source")? != "continuation_scope"
        || display_string(context, "next_action")? != "drive_headless_journey"
        || context.contains_key("raw_prompt")
        || context.contains_key("provider_response")
        || context.contains_key("absolute_path")
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "journey_id",
        "session_id",
        "drive_id",
        "task_id",
        "run_id",
        "selected_task_id",
        "selected_run_id",
    ] {
        required_display_string(context, key)?;
    }
    for key in [
        "task_start_fingerprint",
        "start_progress_fingerprint",
        "journey_fingerprint",
    ] {
        validate_sha256_fingerprint(&required_display_string(context, key)?)?;
    }
    required_u64(context, "start_aggregate_sequence")?;
    required_bool(context, "has_session_checkpoint")?;
    optional_u64(context, "current_session_sequence")?;
    Ok(())
}

fn validate_optional_execution_outcome(
    object: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    if let Some(outcome) = optional_object_field_checked(object, "execution_outcome")? {
        validate_execution_outcome(outcome)?;
    }
    Ok(())
}

fn validate_execution_outcome(
    outcome: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    if outcome.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let outcome_scope = required_display_string(outcome, "outcome_scope")?;
    if !matches!(outcome_scope.as_str(), "objective" | "process") {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let class_name = required_display_string(outcome, "class")?;
    if !is_valid_execution_outcome_class(&class_name) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let status = required_display_string(outcome, "status")?;
    if status != class_name {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let controller_action = required_display_string(outcome, "controller_action")?;
    if !is_valid_controller_action(&controller_action) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "continuation_required",
        "completed",
        "blocked",
        "retryable",
        "terminal_failure",
    ] {
        required_bool(outcome, key)?;
    }
    required_display_string(outcome, "stop_reason")?;
    validate_next_invocation(outcome.get("next_invocation"), &controller_action)?;
    Ok(())
}

fn validate_next_invocation(
    next_invocation: Option<&Value>,
    controller_action: &str,
) -> Result<(), RuntimeClientError> {
    let Some(next_invocation) = next_invocation.filter(|value| !value.is_null()) else {
        return if controller_action == "resume" {
            Err(RuntimeClientError::InvalidResponse)
        } else {
            Ok(())
        };
    };
    let object = next_invocation
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let command = required_display_string(object, "command")?;
    if command != "resume" {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let arguments = object
        .get("arguments")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if !arguments.is_empty() {
        return Err(RuntimeClientError::InvalidResponse);
    }
    if controller_action != "resume" && controller_action != "retry" {
        return Err(RuntimeClientError::InvalidResponse);
    }
    if let Some(params) = object.get("params") {
        validate_next_invocation_params(params)?;
    }
    Ok(())
}

fn validate_next_invocation_params(value: &Value) -> Result<(), RuntimeClientError> {
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    required_bool(object, "authorize")?;
    let continuation_id = required_display_string(object, "continuation_id")?;
    if continuation_id.is_empty() || continuation_id.len() > 160 {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&required_display_string(
        object,
        "expected_progress_fingerprint",
    )?)?;
    required_u64(object, "expected_aggregate_sequence")?;
    validate_product_loop_stop_recovery_target(
        object
            .get("product_loop_stop_recovery_target")
            .ok_or(RuntimeClientError::InvalidResponse)?,
    )
}

fn validate_product_loop_stop_recovery_target(value: &Value) -> Result<(), RuntimeClientError> {
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    required_bool(object, "authorize_product_loop_stop_recovery")?;
    for key in [
        "session_id",
        "drive_id",
        "expected_stop_reason",
        "recovery_goal",
    ] {
        let value = required_display_string(object, key)?;
        if value.is_empty() || value.len() > 500 {
            return Err(RuntimeClientError::InvalidResponse);
        }
    }
    validate_sha256_fingerprint(&required_display_string(
        object,
        "expected_drive_fingerprint",
    )?)?;
    required_u64(object, "expected_end_session_sequence")?;
    if let Some(value) = object.get("expected_post_progress_fingerprint") {
        validate_sha256_fingerprint(&bounded_string(value)?)?;
    }
    if let Some(value) = object.get("expected_next_route_fingerprint") {
        validate_sha256_fingerprint(&bounded_string(value)?)?;
    }
    if let Some(value) = object.get("recovery_mode_id") {
        let mode_id = bounded_string(value)?;
        if mode_id.is_empty() || mode_id.len() > 96 {
            return Err(RuntimeClientError::InvalidResponse);
        }
    }
    Ok(())
}

fn is_valid_execution_outcome_class(value: &str) -> bool {
    matches!(
        value,
        "continuation_required"
            | "completed"
            | "blocked"
            | "stale_retry"
            | "no_actionable_work"
            | "waiting"
            | "recoverable_unknown_nonterminal"
            | "retryable_failure"
            | "terminal_failure"
    )
}

fn is_valid_controller_action(value: &str) -> bool {
    matches!(
        value,
        "resume" | "stop" | "wait" | "retry" | "return_to_supervisor"
    )
}

fn bounded_json_execution_outcome(value: &Value) -> Result<Value, RuntimeClientError> {
    let outcome = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    validate_execution_outcome(outcome)?;
    let mut projected = serde_json::Map::new();
    projected.insert(
        "schema_version".to_string(),
        Value::Number(serde_json::Number::from(1_u8)),
    );
    for key in [
        "outcome_scope",
        "class",
        "status",
        "controller_action",
        "stop_reason",
    ] {
        projected.insert(
            key.to_string(),
            bounded_json_string(
                outcome
                    .get(key)
                    .ok_or(RuntimeClientError::InvalidResponse)?,
            )?,
        );
    }
    for key in [
        "continuation_required",
        "completed",
        "blocked",
        "retryable",
        "terminal_failure",
    ] {
        projected.insert(key.to_string(), Value::Bool(required_bool(outcome, key)?));
    }
    if let Some(next_invocation) = outcome.get("next_invocation") {
        projected.insert(
            "next_invocation".to_string(),
            bounded_json_next_invocation(next_invocation)?,
        );
    }
    Ok(Value::Object(projected))
}

fn bounded_json_next_invocation(value: &Value) -> Result<Value, RuntimeClientError> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut projected = serde_json::Map::new();
    projected.insert(
        "command".to_string(),
        bounded_json_string(
            object
                .get("command")
                .ok_or(RuntimeClientError::InvalidResponse)?,
        )?,
    );
    projected.insert("arguments".to_string(), json!([]));
    if let Some(params) = object.get("params") {
        projected.insert(
            "params".to_string(),
            bounded_json_next_invocation_params(params)?,
        );
    }
    Ok(Value::Object(projected))
}

fn bounded_json_next_invocation_params(value: &Value) -> Result<Value, RuntimeClientError> {
    validate_next_invocation_params(value)?;
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    Ok(json!({
        "authorize": required_bool(object, "authorize")?,
        "continuation_id": bounded_json_string(
            object
                .get("continuation_id")
                .ok_or(RuntimeClientError::InvalidResponse)?
        )?,
        "expected_progress_fingerprint": bounded_json_string(
            object
                .get("expected_progress_fingerprint")
                .ok_or(RuntimeClientError::InvalidResponse)?
        )?,
        "expected_aggregate_sequence": bounded_json_optional_u64(
            object
                .get("expected_aggregate_sequence")
                .ok_or(RuntimeClientError::InvalidResponse)?
        )?,
        "product_loop_stop_recovery_target": bounded_json_product_loop_stop_recovery_target(
            object
                .get("product_loop_stop_recovery_target")
                .ok_or(RuntimeClientError::InvalidResponse)?
        )?
    }))
}

fn bounded_json_product_loop_stop_recovery_target(
    value: &Value,
) -> Result<Value, RuntimeClientError> {
    validate_product_loop_stop_recovery_target(value)?;
    let object = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut projected = serde_json::Map::new();
    projected.insert(
        "authorize_product_loop_stop_recovery".to_string(),
        Value::Bool(required_bool(
            object,
            "authorize_product_loop_stop_recovery",
        )?),
    );
    for key in [
        "session_id",
        "drive_id",
        "expected_drive_fingerprint",
        "expected_stop_reason",
        "recovery_goal",
    ] {
        projected.insert(
            key.to_string(),
            bounded_json_string(object.get(key).ok_or(RuntimeClientError::InvalidResponse)?)?,
        );
    }
    projected.insert(
        "expected_end_session_sequence".to_string(),
        bounded_json_optional_u64(
            object
                .get("expected_end_session_sequence")
                .ok_or(RuntimeClientError::InvalidResponse)?,
        )?,
    );
    for key in [
        "expected_post_progress_fingerprint",
        "expected_next_route_fingerprint",
        "recovery_mode_id",
    ] {
        if let Some(value) = object.get(key) {
            projected.insert(key.to_string(), bounded_json_string(value)?);
        }
    }
    Ok(Value::Object(projected))
}

fn render_recovery_probe_result(result: &Value) -> Result<String, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let admission_state = display_string(object, "admission_state")?;
    let session_id = display_string(object, "session_id")?;
    let drive_id = display_string(object, "drive_id")?;
    let journey_id = display_string(object, "journey_id")?;
    let recommendation = display_string(object, "recovery_recommendation")?;
    let task_id = display_optional_string(object, "task_id")?;
    let run_id = display_optional_string(object, "run_id")?;
    Ok(format!(
        "recovery\n  admission: {admission_state}\n  session: {session_id}\n  drive: {drive_id}\n  journey: {journey_id}\n  task: {task_id}\n  runtime_run: {run_id}\n  next: {recommendation}\n"
    ))
}

fn render_run_result(result: &Value) -> Result<String, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let session_id = display_string(object, "session_id")?;
    let status = display_string(object, "status")?;
    let drive_id = display_string(object, "drive_id")?;
    let next_action = display_string(object, "next_action")?;
    let closure_status = optional_object_field(object, "completion_closure")
        .map(|closure| display_string(closure, "status"))
        .transpose()?
        .unwrap_or_else(|| "none".to_string());
    let journey = optional_object_field(object, "journey")
        .or_else(|| optional_object_field(object, "journey_execution"));
    let accepted_completion = object.get("accepted_completion").and_then(Value::as_object);
    let journey_id = display_string_from_optional(journey, "journey_id")?;
    let task_id = display_string_from_optional(journey.or(accepted_completion), "task_id")?;
    let run_id = display_string_from_optional(journey.or(accepted_completion), "run_id")?;
    let completion = object
        .get("terminal_completion_evidence")
        .and_then(Value::as_object)
        .map(|evidence| display_string(evidence, "completion_summary_preview"))
        .transpose()?
        .unwrap_or_else(|| "none".to_string());
    let accepted = accepted_completion
        .map(|accepted| display_string(accepted, "status"))
        .transpose()?
        .unwrap_or_else(|| "none".to_string());
    let finalization = object
        .get("completion_finalization")
        .and_then(Value::as_object)
        .map(|finalization| display_string(finalization, "finalization_fingerprint"))
        .transpose()?
        .unwrap_or_else(|| "none".to_string());
    let applied = object
        .get("proposal_apply_result")
        .and_then(Value::as_object)
        .and_then(|proposal_apply| proposal_apply.get("apply_result"))
        .and_then(Value::as_object)
        .map(|apply| {
            Ok(format!(
                "{} {}",
                display_string(apply, "apply_status")?,
                display_string(apply, "post_write_sha256")?
            ))
        })
        .transpose()?
        .unwrap_or_else(|| "none".to_string());

    Ok(format!(
        "run {session_id}\n  status: {status}\n  drive: {drive_id}\n  journey: {journey_id}\n  task: {task_id}\n  runtime_run: {run_id}\n  closure: {closure_status}\n  applied: {applied}\n  accepted: {accepted}\n  finalization: {finalization}\n  next: {next_action}\n  completion: {completion}\n"
    ))
}

fn render_run_or_advance_result(result: &Value) -> Result<String, RuntimeClientError> {
    if is_headless_run_drive_result(result) {
        render_run_result(result)
    } else {
        render_resume_result(result)
    }
}

fn cli_run_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let journey = optional_object_field(object, "journey")
        .or_else(|| optional_object_field(object, "journey_execution"));
    let mut payload = serde_json::Map::new();
    for key in [
        "status",
        "session_id",
        "drive_id",
        "next_action",
        "stop_reason",
    ] {
        if let Some(value) = object.get(key) {
            payload.insert(key.to_string(), bounded_json_string(value)?);
        }
    }
    if let Some(closure) = optional_object_field(object, "completion_closure") {
        payload.insert(
            "completion_closure_status".to_string(),
            bounded_json_string(
                closure
                    .get("status")
                    .ok_or(RuntimeClientError::InvalidResponse)?,
            )?,
        );
        for key in [
            "terminal_task_count",
            "total_task_count",
            "runnable_task_count",
            "blocked_task_count",
            "route_candidate_count",
        ] {
            if let Some(value) = closure.get(key) {
                payload.insert(
                    format!("completion_closure_{key}"),
                    bounded_json_optional_u64(value)?,
                );
            }
        }
    }
    // Keep execution evidence when the drive itself reaches a terminal
    // closure. The top-level drive status may be `no_eligible_task` even
    // though an advance already ran the admitted task; dropping this field
    // makes the controller confuse a valid snapshot with a dispatch failure.
    let task_execution_confirmed = object
        .get("executed_count")
        .and_then(Value::as_u64)
        .map(|count| count > 0)
        .unwrap_or(false);
    // Preserve the count as well as the derived flag.  Downstream controllers
    // must distinguish a terminal no-eligible closure after work ran from an
    // unexecuted dispatch failure, and cannot audit that distinction from the
    // boolean alone.
    if let Some(executed_count) = object.get("executed_count") {
        payload.insert(
            "executed_count".to_string(),
            bounded_json_optional_u64(executed_count)?,
        );
    }
    payload.insert(
        "task_execution_confirmed".to_string(),
        Value::Bool(task_execution_confirmed),
    );
    if let Some(journey) = journey {
        for key in ["journey_id", "task_id", "run_id"] {
            if let Some(value) = journey.get(key) {
                payload.insert(key.to_string(), bounded_json_string(value)?);
            }
        }
    }
    if let Some(evidence) = object
        .get("terminal_completion_evidence")
        .and_then(Value::as_object)
    {
        if let Some(value) = evidence.get("completion_summary_preview") {
            payload.insert(
                "completion_summary_preview".to_string(),
                bounded_json_string(value)?,
            );
        }
        if let Some(value) = evidence.get("completion_result_fingerprint") {
            payload.insert(
                "completion_result_fingerprint".to_string(),
                bounded_json_string(value)?,
            );
        }
        for key in [
            "completion_summary_preview",
            "completion_result_fingerprint",
            "final_state",
            "task_status",
        ] {
            if let Some(value) = evidence.get(key) {
                payload.insert(
                    format!("terminal_completion_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    if let Some(outcome) = object.get("execution_outcome") {
        payload.insert(
            "execution_outcome".to_string(),
            bounded_json_execution_outcome(outcome)?,
        );
    }
    append_objective_route_evidence(&mut payload, object)?;
    add_external_loop_contract(&mut payload)?;
    Ok(Value::Object(payload))
}

fn append_objective_route_evidence(
    payload: &mut serde_json::Map<String, Value>,
    object: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    if let Some(preflight) = object
        .get("objective_proposal_authorization_preflight_result")
        .and_then(Value::as_object)
    {
        for key in ["status", "operation", "next_action"] {
            if let Some(value) = preflight.get(key) {
                payload.insert(
                    format!("objective_proposal_preflight_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    if let Some(apply) = object
        .get("proposal_apply_result")
        .and_then(Value::as_object)
        .and_then(|result| result.get("apply_result"))
        .and_then(Value::as_object)
    {
        for key in [
            "operation",
            "path",
            "apply_status",
            "next_action",
            "apply_reason",
        ] {
            if let Some(value) = apply.get(key) {
                let value = if key == "apply_reason" {
                    bounded_json_apply_rejection_reason(value)?
                } else {
                    bounded_json_string(value)?
                };
                payload.insert(format!("objective_apply_{key}"), value);
            }
        }
        if let Some(value) = apply.get("applied") {
            payload.insert(
                "objective_apply_applied".to_string(),
                Value::Bool(json_bool(value)?),
            );
        }
        for key in ["failed_checks", "blocked_checks"] {
            if let Some(value) = apply.get(key) {
                payload.insert(
                    format!("objective_apply_{key}"),
                    bounded_json_string_list(value, MAX_APPLY_CHECKS_TRANSPORT)?,
                );
            }
        }
        if let Some(value) = apply.get("authorization_consumed") {
            payload.insert(
                "objective_apply_authorization_consumed".to_string(),
                Value::Bool(json_bool(value)?),
            );
        }
    }
    if let Some(verification) = object
        .get("objective_apply_verification_result")
        .and_then(Value::as_object)
    {
        for key in ["verification_status", "operation", "next_action"] {
            if let Some(value) = verification.get(key) {
                payload.insert(
                    format!("objective_apply_verification_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    if let Some(completion) = object
        .get("objective_completion_acceptance_result")
        .and_then(Value::as_object)
    {
        for key in ["acceptance_status", "operation", "next_action"] {
            if let Some(value) = completion.get(key) {
                payload.insert(
                    format!("objective_completion_acceptance_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    if let Some(accepted) = object.get("accepted_completion").and_then(Value::as_object) {
        for key in [
            "task_id",
            "run_id",
            "acceptance_id",
            "status",
            "terminal_completion_fingerprint",
            "acceptance_fingerprint",
            "verifier_gate_status",
            "next_action",
        ] {
            if let Some(value) = accepted.get(key) {
                payload.insert(
                    format!("accepted_completion_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    if let Some(finalization) = object
        .get("completion_finalization")
        .and_then(Value::as_object)
    {
        for key in [
            "finalization_fingerprint",
            "closure_fingerprint",
            "status",
            "next_action",
        ] {
            if let Some(value) = finalization.get(key) {
                payload.insert(
                    format!("completion_finalization_{key}"),
                    bounded_json_string(value)?,
                );
            }
        }
    }
    Ok(())
}

fn cli_run_or_advance_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    if is_headless_run_drive_result(result) {
        cli_run_payload(result)
    } else {
        cli_resume_payload(result)
    }
}

fn render_resume_result(result: &Value) -> Result<String, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let status = display_string(object, "status")?;
    let step = resume_result_first_step(object);
    let continuation_id = display_optional_resume_string(object, step, "continuation_id")?;
    let task_id = display_optional_resume_string(object, step, "selected_task_id")?;
    let run_id = display_optional_resume_string(object, step, "selected_run_id")?;
    let candidate_count = display_resume_usize(object, step, "candidate_count")?;
    let stale = display_resume_stale(object)?;
    let replayed = display_bool(object, "replayed")?;
    let next_action = display_string(object, "next_action")?;
    let journey_context = optional_object_field(object, "selected_headless_journey_context");
    let session_id =
        display_string_from_optional(journey_context, "session_id").and_then(|value| {
            if value == "unknown" {
                display_string(object, "session_id")
            } else {
                Ok(value)
            }
        })?;
    let journey_id = display_string_from_optional(journey_context, "journey_id")?;

    Ok(format!(
        "resume\n  status: {status}\n  continuation: {continuation_id}\n  session: {session_id}\n  journey: {journey_id}\n  task: {task_id}\n  runtime_run: {run_id}\n  candidates: {candidate_count}\n  stale: {stale}\n  replayed: {replayed}\n  next: {next_action}\n"
    ))
}

fn cli_resume_payload(result: &Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut payload = if object.contains_key("drive_id") {
        match cli_run_payload(result)? {
            Value::Object(payload) => payload,
            _ => return Err(RuntimeClientError::InvalidResponse),
        }
    } else {
        serde_json::Map::new()
    };
    let step = resume_result_first_step(object);
    for key in [
        "status",
        "decision_id",
        "continuation_id",
        "selected_task_id",
        "selected_run_id",
        "next_action",
    ] {
        if let Some(value) = resume_result_field(object, step, key) {
            payload.insert(key.to_string(), bounded_json_optional_string(value)?);
        }
    }
    // Direct `headless.continue_once` responses keep the actual apply result
    // on the selected step.  Preserve the task-execution signal alongside
    // that step evidence so the controller can durably bind an applied
    // bounded target; do not infer it from a proposal alone.
    if !payload.contains_key("task_execution_confirmed") {
        let executed_count = resume_result_field(object, step, "executed_count")
            .map(bounded_json_optional_u64)
            .transpose()?;
        if let Some(count) = executed_count {
            let confirmed = count.as_u64().map(|value| value > 0).unwrap_or(false);
            payload.insert("executed_count".to_string(), count);
            payload.insert(
                "task_execution_confirmed".to_string(),
                Value::Bool(confirmed),
            );
        }
    }
    for key in [
        "candidate_count",
        "current_aggregate_sequence",
        "post_aggregate_sequence",
    ] {
        if let Some(value) = resume_result_field(object, step, key) {
            payload.insert(key.to_string(), bounded_json_optional_u64(value)?);
        }
    }
    payload.insert(
        "stale".to_string(),
        Value::Bool(display_resume_stale(object)?),
    );
    if let Some(value) = object.get("replayed") {
        payload.insert("replayed".to_string(), Value::Bool(json_bool(value)?));
    }
    if let Some(context) = optional_object_field(object, "selected_headless_journey_context") {
        for (source, target) in [
            ("journey_id", "headless_journey_id"),
            ("session_id", "headless_session_id"),
            ("task_id", "headless_root_task_id"),
            ("run_id", "headless_root_run_id"),
            ("selected_task_id", "headless_selected_task_id"),
            ("selected_run_id", "headless_selected_run_id"),
            ("journey_fingerprint", "headless_journey_fingerprint"),
        ] {
            if let Some(value) = context.get(source) {
                payload.insert(target.to_string(), bounded_json_string(value)?);
            }
        }
        if let Some(value) = context.get("current_session_sequence") {
            payload.insert(
                "headless_current_session_sequence".to_string(),
                bounded_json_optional_u64(value)?,
            );
        }
    }
    if !payload.contains_key("headless_session_id") {
        if let Some(value) = object.get("session_id") {
            payload.insert(
                "headless_session_id".to_string(),
                bounded_json_string(value)?,
            );
        }
    }
    if let Some(outcome) = object.get("execution_outcome") {
        payload.insert(
            "execution_outcome".to_string(),
            bounded_json_execution_outcome(outcome)?,
        );
    }
    append_objective_route_evidence(&mut payload, object)?;
    if let Some(step) = step {
        append_objective_route_evidence(&mut payload, step)?;
    }
    add_external_loop_contract(&mut payload)?;
    Ok(Value::Object(payload))
}

fn add_external_loop_contract(
    payload: &mut serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    promote_payload_alias(
        payload,
        "task_id",
        &[
            "selected_task_id",
            "headless_selected_task_id",
            "headless_root_task_id",
            "accepted_completion_task_id",
        ],
    );
    promote_payload_alias(
        payload,
        "run_id",
        &[
            "selected_run_id",
            "headless_selected_run_id",
            "headless_root_run_id",
            "accepted_completion_run_id",
        ],
    );
    promote_payload_alias(payload, "journey_id", &["headless_journey_id"]);
    ensure_payload_key(payload, "task_id");
    ensure_payload_key(payload, "run_id");
    ensure_payload_key(payload, "journey_id");

    let mut outcome = if let Some(outcome) = payload.get("execution_outcome") {
        automation_outcome_from_execution_outcome(outcome)?
    } else {
        automation_outcome_from_legacy_payload(payload)?
    };
    let failed_terminal_completion = payload_string(payload, "terminal_completion_final_state")
        .as_deref()
        == Some("Failed")
        || payload_string(payload, "terminal_completion_task_status").as_deref() == Some("Failed");
    let terminal_task_closure_without_completion = matches!(
        payload_string(payload, "completion_closure_status").as_deref(),
        Some("unknown_nonterminal" | "no_eligible_task")
    ) && payload
        .get("completion_closure_terminal_task_count")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        > 0
        && !outcome.completed;
    // A closure count is not failure evidence. It can be produced when a
    // bounded drive stops before persisting its completion result. Preserve
    // the runtime's resumable outcome in that case so the controller's retry
    // budget and redelegation policy can act; only an explicit Failed result
    // may terminalize the implementation claim.
    if terminal_task_closure_without_completion && !failed_terminal_completion {
        outcome.status = "continuation_required".to_string();
        outcome.class_name = "continuation_required".to_string();
        outcome.controller_action = "resume".to_string();
        outcome.continuation_required = true;
        outcome.completed = false;
        outcome.blocked = true;
        outcome.retryable = true;
        outcome.terminal_failure = false;
        outcome.stop_reason = "terminal_completion_evidence_missing".to_string();
        outcome.next_invocation = next_invocation_for_controller_action("resume");
        outcome.outcome_source = format!(
            "{}_terminal_completion_evidence_missing",
            outcome.outcome_source
        );
        payload.insert(
            "terminal_completion_evidence_missing".to_string(),
            Value::Bool(true),
        );
    }
    if failed_terminal_completion {
        outcome.status = "terminal_failure".to_string();
        outcome.class_name = "terminal_failure".to_string();
        outcome.controller_action = "stop".to_string();
        outcome.continuation_required = false;
        outcome.completed = false;
        outcome.blocked = true;
        outcome.retryable = false;
        outcome.terminal_failure = true;
        outcome.stop_reason = "terminal_task_failed".to_string();
        outcome.next_invocation = None;
        outcome.outcome_source = format!("{}_terminal_completion_evidence", outcome.outcome_source);
    }
    payload.insert(
        "continuation_required".to_string(),
        Value::Bool(outcome.continuation_required),
    );
    payload.insert("completed".to_string(), Value::Bool(outcome.completed));
    payload.insert("blocked".to_string(), Value::Bool(outcome.blocked));
    payload.insert("retryable".to_string(), Value::Bool(outcome.retryable));
    payload.insert(
        "terminal_failure".to_string(),
        Value::Bool(outcome.terminal_failure),
    );
    payload.insert(
        "controller_action".to_string(),
        Value::String(outcome.controller_action.clone()),
    );
    payload.insert(
        "stop_reason".to_string(),
        Value::String(outcome.stop_reason.clone()),
    );
    payload.insert(
        "stop_class".to_string(),
        Value::String(outcome.class_name.clone()),
    );
    if let Some(next_invocation) = outcome.next_invocation.clone() {
        payload.insert("next_invocation".to_string(), next_invocation);
    }
    payload.insert(
        "automation".to_string(),
        json!({
            "schema_version": 1,
            "outcome_scope": outcome.outcome_scope.clone(),
            "status": outcome.status.clone(),
            "class": outcome.class_name.clone(),
            "outcome_source": outcome.outcome_source.clone(),
            "task_id": payload.get("task_id").cloned().unwrap_or(Value::Null),
            "run_id": payload.get("run_id").cloned().unwrap_or(Value::Null),
            "journey_id": payload.get("journey_id").cloned().unwrap_or(Value::Null),
            "next_action": payload.get("next_action").cloned().unwrap_or(Value::Null),
            "stop_reason": outcome.stop_reason.clone(),
            "continuation_required": outcome.continuation_required,
            "completed": outcome.completed,
            "blocked": outcome.blocked,
            "retryable": outcome.retryable,
            "terminal_failure": outcome.terminal_failure,
            "controller_action": outcome.controller_action.clone(),
            "stop_class": outcome.class_name.clone(),
            "next_invocation": outcome.next_invocation.clone().unwrap_or(Value::Null)
        }),
    );
    payload.remove("execution_outcome");
    Ok(())
}

struct AutomationOutcome {
    outcome_scope: String,
    status: String,
    class_name: String,
    controller_action: String,
    continuation_required: bool,
    completed: bool,
    blocked: bool,
    retryable: bool,
    terminal_failure: bool,
    stop_reason: String,
    next_invocation: Option<Value>,
    outcome_source: String,
}

fn automation_outcome_from_execution_outcome(
    value: &Value,
) -> Result<AutomationOutcome, RuntimeClientError> {
    let outcome = value
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    validate_execution_outcome(outcome)?;
    let class_name = required_display_string(outcome, "class")?;
    let status = outcome
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(class_name.as_str())
        .to_string();
    Ok(AutomationOutcome {
        outcome_scope: required_display_string(outcome, "outcome_scope")?,
        status,
        class_name,
        controller_action: required_display_string(outcome, "controller_action")?,
        continuation_required: required_bool(outcome, "continuation_required")?,
        completed: required_bool(outcome, "completed")?,
        blocked: required_bool(outcome, "blocked")?,
        retryable: required_bool(outcome, "retryable")?,
        terminal_failure: required_bool(outcome, "terminal_failure")?,
        stop_reason: required_display_string(outcome, "stop_reason")?,
        next_invocation: outcome
            .get("next_invocation")
            .filter(|value| !value.is_null())
            .cloned(),
        outcome_source: "runtime".to_string(),
    })
}

fn automation_outcome_from_legacy_payload(
    payload: &serde_json::Map<String, Value>,
) -> Result<AutomationOutcome, RuntimeClientError> {
    let status = payload_string(payload, "status").ok_or(RuntimeClientError::InvalidResponse)?;
    let completed = payload_string(payload, "completion_finalization_status").as_deref()
        == Some("finalized")
        || (payload_string(payload, "completion_closure_status").as_deref() == Some("complete")
            && payload_string(payload, "accepted_completion_status").as_deref()
                == Some("AcceptedComplete"));
    let (class_name, controller_action, continuation_required, retryable, stop_reason) =
        if completed {
            (
                "completed",
                "stop",
                false,
                false,
                payload_string(payload, "stop_reason").unwrap_or_else(|| "complete".to_string()),
            )
        } else {
            match status.as_str() {
                "stale_progress" => (
                    "stale_retry",
                    "resume",
                    true,
                    true,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "stale_progress".to_string()),
                ),
                "no_eligible_task" => (
                    "no_actionable_work",
                    "stop",
                    false,
                    false,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "no_actionable_work".to_string()),
                ),
                "task_in_progress" => (
                    "waiting",
                    "wait",
                    false,
                    true,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "task_in_progress".to_string()),
                ),
                "task_executed" => (
                    "continuation_required",
                    "resume",
                    true,
                    true,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "bounded_progress".to_string()),
                ),
                // `proposal.apply` is an acknowledged, durable workspace
                // mutation.  It is intentionally followed by a separate
                // verification/acceptance turn, so it is neither a terminal
                // completion nor an invalid Runtime response.  Project it as
                // resumable progress; otherwise a successful apply is
                // collapsed into `runtime_invalid_response` and a supervisor
                // can roll the mutation back without ever running its
                // verification route.
                "objective_proposal_applied" => (
                    "continuation_required",
                    "resume",
                    true,
                    true,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "objective_proposal_applied".to_string()),
                ),
                // A controlled proposal.apply rejection is valid Runtime
                // evidence, not a malformed response.  Stop the current
                // continuation so the phase-loop can turn the exact target
                // and failed preflight checks into bounded repair feedback
                // rather than resuming the same candidate blindly.
                "objective_proposal_apply_rejected" => (
                    "repair_required",
                    "stop",
                    false,
                    true,
                    payload_string(payload, "stop_reason")
                        .unwrap_or_else(|| "objective_proposal_apply_rejected".to_string()),
                ),
                _ => return Err(RuntimeClientError::InvalidResponse),
            }
        };
    Ok(AutomationOutcome {
        outcome_scope: "objective".to_string(),
        status: class_name.to_string(),
        class_name: class_name.to_string(),
        controller_action: controller_action.to_string(),
        continuation_required,
        completed,
        blocked: false,
        retryable,
        terminal_failure: false,
        stop_reason,
        next_invocation: next_invocation_for_controller_action(controller_action),
        outcome_source: "legacy_cli_projection".to_string(),
    })
}

fn next_invocation_for_controller_action(controller_action: &str) -> Option<Value> {
    (controller_action == "resume").then(|| {
        json!({
            "command": "resume",
            "arguments": []
        })
    })
}

fn promote_payload_alias(
    payload: &mut serde_json::Map<String, Value>,
    target: &str,
    sources: &[&str],
) {
    if payload
        .get(target)
        .map(|value| !value.is_null())
        .unwrap_or(false)
    {
        return;
    }
    if let Some(value) = sources.iter().find_map(|source| {
        payload
            .get(*source)
            .filter(|value| !value.is_null())
            .cloned()
    }) {
        payload.insert(target.to_string(), value);
    }
}

fn ensure_payload_key(payload: &mut serde_json::Map<String, Value>, key: &str) {
    payload.entry(key.to_string()).or_insert(Value::Null);
}

fn payload_string(payload: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn resume_result_first_step(
    object: &serde_json::Map<String, Value>,
) -> Option<&serde_json::Map<String, Value>> {
    object
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|steps| steps.first())
        .and_then(Value::as_object)
}

fn resume_result_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    step: Option<&'a serde_json::Map<String, Value>>,
    key: &str,
) -> Option<&'a Value> {
    object
        .get(key)
        .or_else(|| step.and_then(|step| step.get(key)))
}

fn display_optional_resume_string(
    object: &serde_json::Map<String, Value>,
    step: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    match resume_result_field(object, step, key) {
        Some(Value::Null) | None => Ok("none".to_string()),
        Some(value) => bounded_string(value),
    }
}

fn display_resume_usize(
    object: &serde_json::Map<String, Value>,
    step: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Result<usize, RuntimeClientError> {
    match resume_result_field(object, step, key) {
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or(RuntimeClientError::InvalidResponse),
        None => Ok(0),
    }
}

fn display_resume_stale(
    object: &serde_json::Map<String, Value>,
) -> Result<bool, RuntimeClientError> {
    if object.contains_key("stale") {
        return display_bool(object, "stale");
    }
    Ok(display_string(object, "status")? == "stale_progress")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliResumeRouteCandidate {
    session_id: String,
    journey_id: String,
    task_id: String,
    run_id: String,
    next_session_sequence: u64,
    progress_fingerprint: String,
    aggregate_sequence: u64,
}

fn cli_task_list_params() -> Value {
    json!({
        "bounds": {
            "max_tasks": CLI_TASK_LIST_TRANSPORT_TASK_ROWS,
            "max_task_goal_chars": 0,
            "max_task_ids": CLI_TASK_LIST_TRANSPORT_IDS,
            "max_groups": MAX_TASK_LIST_GROUP_ROWS,
            "max_group_task_ids": CLI_TASK_LIST_TRANSPORT_GROUP_IDS,
            "max_headless_route_candidates": MAX_HEADLESS_ROUTE_ROWS,
            "max_nodes": 0,
            "max_edges": 0
        }
    })
}

fn cli_resume_task_list_params() -> Value {
    json!({
        "bounds": {
            "max_tasks": CLI_RESUME_TRANSPORT_TASK_ROWS,
            "max_task_goal_chars": 0,
            "max_task_ids": 0,
            "max_groups": 0,
            "max_group_task_ids": 0,
            "max_headless_route_candidates": CLI_RESUME_TRANSPORT_ROUTE_CANDIDATES,
            "max_nodes": 0,
            "max_edges": 0
        }
    })
}

fn cli_resume_advance_params(
    task_list: &Value,
    recovery_scope: Option<&ResumeScope>,
) -> Result<Option<(Value, CliResumeRouteCandidate)>, RuntimeClientError> {
    let Some(candidate) = cli_resume_selected_route_candidate(task_list)? else {
        return Ok(None);
    };
    if let Some(scope) = recovery_scope {
        if candidate.session_id != scope.session_id
            || candidate.journey_id != scope.journey_id
            || candidate.task_id != scope.task_id
            || candidate.run_id != scope.run_id
        {
            return Ok(None);
        }
    }
    let advance_id = stable_cli_resume_id(
        &candidate.progress_fingerprint,
        candidate.aggregate_sequence,
    );
    let params = json!({
        "authorize": true,
        "session_id": candidate.session_id.clone(),
        "advance_id": advance_id,
        "expected_session_sequence": candidate.next_session_sequence,
        "expected_progress_fingerprint": candidate.progress_fingerprint.clone(),
        "expected_aggregate_sequence": candidate.aggregate_sequence,
        "max_steps": CLI_RESUME_MAX_STEPS,
        "continuation_scope": {
            "session_id": candidate.session_id.clone(),
            "journey_id": candidate.journey_id.clone(),
            "task_id": candidate.task_id.clone(),
            "run_id": candidate.run_id.clone()
        }
    });
    Ok(Some((params, candidate)))
}

fn cli_resume_authorized_preflight_params(candidate: &CliResumeRouteCandidate) -> Value {
    let continuation_id = format!(
        "{}.objective-preflight",
        stable_cli_resume_id(
            &candidate.progress_fingerprint,
            candidate.aggregate_sequence
        )
    );
    json!({
        "authorize": true,
        "expected_progress_fingerprint": candidate.progress_fingerprint,
        "expected_aggregate_sequence": candidate.aggregate_sequence,
        "continuation_id": continuation_id,
        "max_steps": CLI_RESUME_MAX_STEPS,
        "continuation_scope": {
            "session_id": candidate.session_id,
            "journey_id": candidate.journey_id,
            "task_id": candidate.task_id,
            "run_id": candidate.run_id
        }
    })
}

fn requires_resumed_authorized_preflight(result: &Value) -> Result<bool, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if object.get("next_action").and_then(Value::as_str)
        != Some("apply_authorized_objective_proposal")
    {
        return Ok(false);
    }

    // If the normal route retained the preflight material, the regular apply
    // path can inspect it (or deliberately decline it for a safety reason).
    // Do not invoke that strict parser here: this predicate identifies the
    // exact lossy runtime projection whose missing material makes the parser
    // fail closed. All other shapes stay on the regular validation path.
    if object
        .get("objective_proposal_authorization_preflight_result")
        .is_some_and(|value| !value.is_null())
    {
        return Ok(false);
    }
    Ok(object
        .get("next_route")
        .and_then(Value::as_object)
        .and_then(|route| route.get("kind"))
        .and_then(Value::as_str)
        == Some("apply_authorized_objective_proposal_explicitly"))
}

fn resumed_cli_drive_params(advance_result: &Value) -> Result<Option<Value>, RuntimeClientError> {
    let object = advance_result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if display_string(object, "status")? != "task_executed" {
        return Ok(None);
    }
    let session_id = required_display_string(object, "session_id")?;
    let session_sequence = required_u64(object, "session_sequence")?;

    Ok(Some(json!({
        "authorize": true,
        "session_id": session_id,
        "drive_id": format!("{session_id}.resume.drive"),
        "expected_start_session_sequence": session_sequence,
        "max_advances": CLI_RUN_MAX_ADVANCES,
        "max_steps_per_advance": CLI_RUN_MAX_STEPS_PER_ADVANCE
    })))
}

fn cli_resume_selected_route_candidate(
    task_list: &Value,
) -> Result<Option<CliResumeRouteCandidate>, RuntimeClientError> {
    task_list
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let progress = object_field(task_list, "progress_overview")?;
    let progress_fingerprint = required_display_string(progress, "source_fingerprint")?;
    validate_sha256_fingerprint(&progress_fingerprint)?;
    let aggregate_sequence = required_u64(progress, "aggregate_sequence")?;
    let Some(candidate) = progress.get("selected_headless_route") else {
        return Ok(None);
    };
    if candidate.is_null() {
        return Ok(None);
    }
    let candidate = candidate
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(session_id) = candidate.get("session_id").and_then(Value::as_str) else {
        return Ok(None);
    };
    if !session_id.starts_with(CLI_RUN_SESSION_PREFIX) {
        return Ok(None);
    }
    let journey_id = required_display_string(candidate, "journey_id")?;
    let task_id = required_display_string(candidate, "task_id")?;
    let run_id = required_display_string(candidate, "run_id")?;
    let journey_fingerprint = required_display_string(candidate, "journey_fingerprint")?;
    validate_sha256_fingerprint(&journey_fingerprint)?;
    let next_session_sequence = required_u64(candidate, "next_session_sequence")?;
    if next_session_sequence == 0
        || required_display_string(candidate, "progress_fingerprint")? != progress_fingerprint
        || required_u64(candidate, "aggregate_sequence")? != aggregate_sequence
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(Some(CliResumeRouteCandidate {
        session_id: session_id.to_string(),
        journey_id,
        task_id,
        run_id,
        next_session_sequence,
        progress_fingerprint,
        aggregate_sequence,
    }))
}

fn cli_resume_params(
    task_list: &Value,
    recovery_scope: Option<&ResumeScope>,
) -> Result<Value, RuntimeClientError> {
    let progress = object_field(task_list, "progress_overview")?;
    let progress_fingerprint = required_display_string(progress, "source_fingerprint")?;
    let aggregate_sequence = required_u64(progress, "aggregate_sequence")?;
    let continuation_id = stable_cli_resume_id(&progress_fingerprint, aggregate_sequence);
    let continuation_scope = recovery_scope.map_or_else(
        || {
            json!({
                "session_id_prefix": CLI_RUN_SESSION_PREFIX,
                "latest_matching_session": true
            })
        },
        |scope| {
            json!({
                "session_id": scope.session_id,
                "journey_id": scope.journey_id,
                "task_id": scope.task_id,
                "run_id": scope.run_id
            })
        },
    );
    Ok(json!({
        "authorize": true,
        "expected_progress_fingerprint": progress_fingerprint,
        "expected_aggregate_sequence": aggregate_sequence,
        "continuation_id": continuation_id,
        "max_steps": CLI_RESUME_MAX_STEPS,
        "continuation_scope": continuation_scope
    }))
}

fn cli_run_drive_params(
    objective: &str,
    constraints: Option<&brownie_protocol::TaskExecutionConstraints>,
) -> Result<Value, RuntimeClientError> {
    let objective = objective.trim();
    validate_cli_objective(objective)?;
    let mut params = cli_run_drive_params_with_mode(objective, configured_cli_run_mode_id()?)?;
    if let Some(constraints) = constraints {
        constraints
            .validate()
            .map_err(|_| RuntimeClientError::InvalidResponse)?;
        params["journey_admission"]["task_start"]["execution_constraints"] =
            serde_json::to_value(constraints).map_err(|_| RuntimeClientError::InvalidResponse)?;
    }
    Ok(params)
}

fn cli_run_drive_params_with_mode(
    objective: &str,
    mode_id: Option<String>,
) -> Result<Value, RuntimeClientError> {
    let invocation_id = cli_run_invocation_id();
    let session_id = format!("{CLI_RUN_SESSION_PREFIX}{invocation_id}");
    let mut task_start = json!({
        "goal": objective
    });
    if let Some(mode_id) = mode_id {
        task_start["mode_id"] = Value::String(mode_id);
    }
    Ok(json!({
        "authorize": true,
        "session_id": session_id.clone(),
        "drive_id": format!("{session_id}.drive"),
        "expected_start_session_sequence": 0,
        "max_advances": CLI_RUN_MAX_ADVANCES,
        "max_steps_per_advance": CLI_RUN_MAX_STEPS_PER_ADVANCE,
        "journey_admission": {
            "journey_id": format!("{session_id}.journey"),
            "authorize_journey_start": true,
            "admission_id": format!("{session_id}.admission"),
            "task_start": task_start
        }
    }))
}

fn run_recovery_identity_from_params(
    params: &Value,
) -> Result<RunRecoveryIdentity, RuntimeClientError> {
    let object = params
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let admission = object
        .get("journey_admission")
        .and_then(Value::as_object)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let task_start = admission
        .get("task_start")
        .and_then(Value::as_object)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let goal = task_start
        .get("goal")
        .and_then(Value::as_str)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    Ok(RunRecoveryIdentity {
        session_id: required_display_string(object, "session_id")?,
        drive_id: required_display_string(object, "drive_id")?,
        journey_id: required_display_string(admission, "journey_id")?,
        objective_fingerprint: stable_cli_objective_fingerprint(goal),
    })
}

fn stable_cli_objective_fingerprint(objective: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"brownie-cli-objective-fingerprint-v1\0");
    hasher.update(objective.as_bytes());
    let digest = hasher.finalize();
    format!("sha256:{}", hex_prefix(&digest, 32))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletionAcceptanceTarget {
    session_id: String,
    task_id: String,
    run_id: String,
    terminal_completion_fingerprint: String,
    expected_start_session_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParentJoinRouteTarget {
    session_id: String,
    expected_start_session_sequence: u64,
    expected_progress_fingerprint: String,
    expected_aggregate_sequence: u64,
    parent_task_id: String,
    parent_run_id: String,
    child_completion_fingerprint: String,
    child_completion_child_count: u64,
    child_terminal_completed_count: u64,
    child_terminal_failed_count: u64,
}

fn parent_join_route_target(
    result: &Value,
) -> Result<Option<ParentJoinRouteTarget>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "run_parent_task_explicitly" {
        return Ok(None);
    }

    let Some(parent_join) = latest_parent_join_readiness_outcome(object) else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    if parent_join
        .get("parent_join_ready")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Err(RuntimeClientError::InvalidResponse);
    }

    let child_completion_fingerprint = display_string(parent_join, "child_completion_fingerprint")?;
    validate_sha256_fingerprint(&child_completion_fingerprint)?;

    Ok(Some(ParentJoinRouteTarget {
        session_id: display_string(object, "session_id")?,
        expected_start_session_sequence: required_u64(object, "end_session_sequence")?,
        expected_progress_fingerprint: display_string(route, "progress_fingerprint")?,
        expected_aggregate_sequence: required_u64(route, "aggregate_sequence")?,
        parent_task_id: display_string(parent_join, "parent_task_id")?,
        parent_run_id: display_string(parent_join, "parent_run_id")?,
        child_completion_fingerprint,
        child_completion_child_count: required_u64(parent_join, "child_completion_child_count")?,
        child_terminal_completed_count: required_u64(
            parent_join,
            "child_terminal_completed_count",
        )?,
        child_terminal_failed_count: required_u64(parent_join, "child_terminal_failed_count")?,
    }))
}

fn latest_parent_join_readiness_outcome(
    object: &serde_json::Map<String, Value>,
) -> Option<&serde_json::Map<String, Value>> {
    object
        .get("advances")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .filter_map(|advance| advance.get("steps").and_then(Value::as_array))
        .flat_map(|steps| steps.iter().rev())
        .find_map(|step| {
            step.get("parent_join_readiness_outcome")
                .and_then(Value::as_object)
        })
}

fn parent_join_followup_drive_params(target: &ParentJoinRouteTarget, route_index: u8) -> Value {
    json!({
        "authorize": true,
        "session_id": target.session_id.as_str(),
        "drive_id": format!("{}.parent.{}.drive", target.session_id, route_index + 1),
        "expected_start_session_sequence": target.expected_start_session_sequence,
        "max_advances": CLI_RUN_MAX_ADVANCES,
        "max_steps_per_advance": CLI_RUN_MAX_STEPS_PER_ADVANCE,
        "parent_join_run_target": {
            "authorize_parent_join_run": true,
            "parent_task_id": target.parent_task_id.as_str(),
            "parent_run_id": target.parent_run_id.as_str(),
            "expected_child_completion_fingerprint": target.child_completion_fingerprint.as_str(),
            "expected_child_completion_child_count": target.child_completion_child_count,
            "expected_terminal_completed_child_count": target.child_terminal_completed_count,
            "expected_terminal_failed_child_count": target.child_terminal_failed_count
        }
    })
}

fn objective_proposal_authorization_preflight_params(
    result: &Value,
) -> Result<Option<Value>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "review_and_authorize_objective_proposal" {
        return Ok(None);
    }

    let candidate = object_field(result, "objective_proposal_candidate")?;
    if display_string(candidate, "status")? != "ready_for_review"
        || !matches!(
            display_string(candidate, "operation")?.as_str(),
            "replace_file" | "create_file" | "patch_file"
        )
        || display_string(candidate, "validation_status")? != "Valid"
        || display_string(candidate, "approval_status")? != "Pending"
        || display_string(candidate, "next_action")? != "review_and_authorize_objective_proposal"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    if display_usize(candidate, "candidate_count")? == 0 {
        return Err(RuntimeClientError::InvalidResponse);
    }

    let journey = object_field(result, "journey")?;
    let progress = object_field(result, "post_progress")?;
    let candidate_fingerprint = required_display_string(candidate, "candidate_fingerprint")?;
    validate_sha256_fingerprint(&candidate_fingerprint)?;
    let objective_context_fingerprint =
        required_display_string(candidate, "objective_context_fingerprint")?;
    validate_sha256_fingerprint(&objective_context_fingerprint)?;
    let selected_context_fingerprint =
        required_display_string(candidate, "selected_context_fingerprint")?;
    validate_sha256_fingerprint(&selected_context_fingerprint)?;
    let path_fingerprint = required_display_string(candidate, "path_fingerprint")?;
    validate_sha256_fingerprint(&path_fingerprint)?;

    let progress_fingerprint = required_display_string(progress, "progress_fingerprint")?;
    validate_sha256_fingerprint(&progress_fingerprint)?;
    let aggregate_sequence = required_u64(progress, "aggregate_sequence")?;
    let session_id = required_display_string(candidate, "session_id")?;
    let continuation_id =
        stable_cli_objective_route_id("objective.auth", &session_id, &candidate_fingerprint);
    let authorization_token_fingerprint =
        stable_cli_objective_authorization_token_fingerprint(&candidate_fingerprint);

    Ok(Some(json!({
        "authorize": true,
        "continuation_id": continuation_id,
        "expected_progress_fingerprint": progress_fingerprint,
        "expected_aggregate_sequence": aggregate_sequence,
        "objective_proposal_authorization_preflight_target": {
            "authorize_objective_proposal_preflight": true,
            "journey_id": required_display_string(candidate, "journey_id")?,
            "session_id": session_id,
            "source_drive_id": required_display_string(candidate, "drive_id")?,
            "expected_journey_fingerprint": required_display_string(journey, "journey_fingerprint")?,
            "expected_candidate_fingerprint": candidate_fingerprint,
            "expected_objective_context_fingerprint": objective_context_fingerprint,
            "expected_selected_context_fingerprint": selected_context_fingerprint,
            "expected_task_id": required_display_string(candidate, "task_id")?,
            "expected_run_id": required_display_string(candidate, "run_id")?,
            "expected_proposal_id": required_display_string(candidate, "proposal_id")?,
            "expected_source_event_id": required_display_string(candidate, "source_event_id")?,
            "expected_source_event_kind": required_display_string(candidate, "source_event_kind")?,
            "expected_operation": required_display_string(candidate, "operation")?,
            "expected_path_fingerprint": path_fingerprint,
            "expected_validation_status": required_display_string(candidate, "validation_status")?,
            "expected_approval_status": required_display_string(candidate, "approval_status")?,
            "authorization_token_fingerprint": authorization_token_fingerprint,
        }
    })))
}

fn objective_proposal_inspect_params(result: &Value) -> Result<Option<Value>, RuntimeClientError> {
    if result
        .get("objective_proposal_authorization_preflight_result")
        .is_some_and(|value| !value.is_null())
    {
        let authorization =
            object_field(result, "objective_proposal_authorization_preflight_result")?;
        return Ok(Some(json!({
            "run_id": required_display_string(authorization, "run_id")?,
            "proposal_id": required_display_string(authorization, "proposal_id")?,
        })));
    }
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "apply_authorized_objective_proposal_explicitly" {
        return Ok(None);
    }
    let authorization = object_field(result, "objective_proposal_authorization_preflight_result")?;
    Ok(Some(json!({
        "run_id": required_display_string(authorization, "run_id")?,
        "proposal_id": required_display_string(authorization, "proposal_id")?,
    })))
}

fn objective_proposal_apply_run_id(result: &Value) -> Result<String, RuntimeClientError> {
    let authorization = object_field(result, "objective_proposal_authorization_preflight_result")?;
    required_display_string(authorization, "run_id")
}

fn inspected_proposal_operation(proposal_inspect: &Value) -> Result<String, RuntimeClientError> {
    let proposal = object_field(proposal_inspect, "proposal")?;
    required_display_string(proposal, "operation")
}

fn objective_scope_allows_proposal_path(
    objective_scope: Option<&str>,
    proposal_path: &str,
) -> Result<bool, RuntimeClientError> {
    let Some(objective) = objective_scope else {
        return Ok(true);
    };
    let allowed_paths = objective_scoped_target_paths(objective)?;
    if allowed_paths.is_empty() {
        return Ok(true);
    }
    let proposal_path = normalize_objective_scoped_path(proposal_path);
    Ok(allowed_paths.iter().any(|path| path == &proposal_path))
}

fn objective_scoped_target_paths(objective: &str) -> Result<Vec<String>, RuntimeClientError> {
    let mut paths = Vec::new();
    for marker in [
        "Create only `",
        "Patch only `",
        "Replace only `",
        "Create or update only `",
        // Objectives also use the direct-target form: "In `path` only, ...".
        // Treat it as an apply boundary so a model cannot redirect a bounded
        // repair into an unrelated workspace write.
        "In `",
    ] {
        let mut rest = objective;
        while let Some(start) = rest.find(marker) {
            let after_marker = &rest[start + marker.len()..];
            let Some(end) = after_marker.find('`') else {
                return Err(RuntimeClientError::InvalidResponse);
            };
            let path = normalize_objective_scoped_path(&after_marker[..end]);
            if !path.is_empty() && !paths.contains(&path) {
                paths.push(path);
            }
            rest = &after_marker[end + 1..];
        }
    }
    Ok(paths)
}

fn normalize_objective_scoped_path(path: &str) -> String {
    path.trim()
        .trim_start_matches("./")
        .replace('\\', "/")
        .to_string()
}

enum ObjectiveProposalApplyPreparation {
    Apply(Value),
    Skip,
    // A pre-existing target change must never turn a durable authorization
    // into an ordinary successful continuation. The caller reports this as a
    // bounded pre-write denial without issuing proposal.apply.
    Blocked(Value),
}

impl ObjectiveProposalApplyPreparation {
    #[cfg(test)]
    fn into_apply_params(self) -> Option<Value> {
        match self {
            Self::Apply(params) => Some(params),
            Self::Skip | Self::Blocked(_) => None,
        }
    }
}

fn objective_proposal_apply_params_with_patch_material(
    result: &Value,
    proposal_inspect: &Value,
    patch_material_events: Option<&Value>,
    objective_scope: Option<&str>,
) -> Result<ObjectiveProposalApplyPreparation, RuntimeClientError> {
    let authorization = match result.get("objective_proposal_authorization_preflight_result") {
        Some(value) if !value.is_null() => {
            object_field(result, "objective_proposal_authorization_preflight_result")?
        }
        _ => return Ok(ObjectiveProposalApplyPreparation::Skip),
    };
    let proposal = object_field(proposal_inspect, "proposal")?;

    let proposal_id = required_display_string(authorization, "proposal_id")?;
    if required_display_string(proposal, "proposal_id")? != proposal_id {
        debug_invalid_response_note("objective_proposal_apply_params", "proposal_id mismatch");
        return Err(RuntimeClientError::InvalidResponse);
    }
    let proposal_path = required_display_string(proposal, "path")?;
    if !objective_scope_allows_proposal_path(objective_scope, &proposal_path)? {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "proposal path is outside objective-scoped target paths; skipping automatic apply",
        );
        return Ok(ObjectiveProposalApplyPreparation::Skip);
    }
    let operation = display_string(proposal, "operation")?;
    if !matches!(
        operation.as_str(),
        "replace_file" | "create_file" | "patch_file"
    ) {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "operation is not replace_file, create_file, or patch_file",
        );
        return Err(RuntimeClientError::InvalidResponse);
    }
    if display_string(proposal, "validation_status")? != "Valid" {
        debug_invalid_response_note("objective_proposal_apply_params", "proposal is not valid");
        return Err(RuntimeClientError::InvalidResponse);
    }
    if display_string(proposal, "approval_status")? != "Approved" {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "proposal is not approved",
        );
        return Err(RuntimeClientError::InvalidResponse);
    }
    let truncated = json_bool(
        proposal
            .get("truncated")
            .ok_or(RuntimeClientError::InvalidResponse)?,
    )?;
    let recovered_content =
        if truncated && matches!(operation.as_str(), "create_file" | "replace_file") {
            extract_exact_full_file_apply_material(
                patch_material_events,
                proposal,
                &required_display_string(authorization, "run_id")?,
            )?
        } else {
            None
        };
    if truncated && recovered_content.is_none() {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "truncated proposal has no original tool input matching its exact byte fingerprint",
        );
        return Ok(ObjectiveProposalApplyPreparation::Skip);
    }
    if json_bool(
        proposal
            .get("diff_redacted")
            .ok_or(RuntimeClientError::InvalidResponse)?,
    )? {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "proposal diff is redacted",
        );
        return Err(RuntimeClientError::InvalidResponse);
    }
    if !workspace_path_is_clean_for_automatic_apply(&proposal_path) {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "proposal target is dirty, untracked, or workspace status is unavailable; returning an explicit pre-write block",
        );
        return Ok(ObjectiveProposalApplyPreparation::Blocked(json!({
            "apply_result": {
                "operation": operation,
                "path": proposal_path,
                "apply_status": "Denied",
                "apply_reason": "automatic proposal.apply refused because the target is dirty, untracked, or its Git status is unavailable",
                "applied": false,
                "authorization_consumed": false,
                "failed_checks": [],
                "blocked_checks": ["workspace_target_clean_for_automatic_apply"]
            }
        })));
    }
    let apply_material = if matches!(operation.as_str(), "replace_file" | "create_file") {
        let replacement_content = match recovered_content {
            Some(content) => content,
            None => {
                required_workspace_write_content(proposal, "content_preview").inspect_err(|_| {
                    debug_invalid_response_note(
                        "objective_proposal_apply_params",
                        "proposal content_preview invalid",
                    )
                })?
            }
        };
        if display_usize(proposal, "content_chars")? != replacement_content.chars().count() {
            debug_invalid_response_note(
                "objective_proposal_apply_params",
                "content length mismatch",
            );
            return Err(RuntimeClientError::InvalidResponse);
        }
        if operation == "create_file" {
            json!({
                "expected_target_absent": true,
                "replacement_content": replacement_content
            })
        } else {
            json!({ "replacement_content": replacement_content })
        }
    } else {
        let Some(events) = patch_material_events else {
            debug_invalid_response_note(
                "objective_proposal_apply_params",
                "patch material events are missing",
            );
            return Err(RuntimeClientError::InvalidResponse);
        };
        extract_patch_file_apply_material(events, proposal).inspect_err(|_| {
            debug_invalid_response_note(
                "objective_proposal_apply_params",
                "patch material invalid or missing",
            );
        })?
    };
    let snapshot = match optional_object_field(proposal, "latest_snapshot")
        .or_else(|| optional_object_field(authorization, "preflight_snapshot"))
    {
        Some(snapshot) => snapshot,
        None => {
            debug_invalid_response_note("objective_proposal_apply_params", "snapshot is missing");
            return Err(RuntimeClientError::InvalidResponse);
        }
    };
    let expected_target_sha256 = if operation == "create_file" {
        None
    } else {
        let expected_target_sha256 =
            required_display_string(snapshot, "file_sha256").inspect_err(|_| {
                debug_invalid_response_note(
                    "objective_proposal_apply_params",
                    "snapshot file_sha256 missing",
                );
            })?;
        validate_sha256_fingerprint(&expected_target_sha256)?;
        Some(expected_target_sha256)
    };
    let apply_plan = match optional_object_field(proposal, "latest_apply_plan")
        .or_else(|| optional_object_field(authorization, "apply_plan"))
    {
        Some(apply_plan) => apply_plan,
        None => {
            debug_invalid_response_note("objective_proposal_apply_params", "apply plan is missing");
            return Err(RuntimeClientError::InvalidResponse);
        }
    };
    if display_string(apply_plan, "status")? != "Ready" {
        debug_invalid_response_note("objective_proposal_apply_params", "apply plan is not ready");
        return Err(RuntimeClientError::InvalidResponse);
    }

    let run_id = required_display_string(authorization, "run_id").inspect_err(|_| {
        debug_invalid_response_note(
            "objective_proposal_apply_params",
            "authorization run_id missing",
        );
    })?;
    let mut params = json!({
        "run_id": run_id,
        "proposal_id": proposal_id,
        "authorize": true,
    })
    .as_object()
    .cloned()
    .expect("objective proposal apply params object");
    let material = apply_material
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    for (key, value) in material {
        params.insert(key.clone(), value.clone());
    }
    if let Some(expected_target_sha256) = expected_target_sha256 {
        params.insert(
            "expected_target_sha256".to_string(),
            Value::String(expected_target_sha256),
        );
    }
    Ok(ObjectiveProposalApplyPreparation::Apply(Value::Object(
        params,
    )))
}

// Recover bounded original tool input, never interpret a partial preview as content.
// Runtime still independently verifies the approval, byte digest and target on apply.
fn extract_exact_full_file_apply_material(
    run_events: Option<&Value>,
    proposal: &serde_json::Map<String, Value>,
    expected_run_id: &str,
) -> Result<Option<String>, RuntimeClientError> {
    let Some(run_events) = run_events else {
        return Ok(None);
    };
    if run_events.get("run_id").and_then(Value::as_str) != Some(expected_run_id) {
        return Ok(None);
    }
    let Some(diff) = proposal.get("diff_preview").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(fingerprint) = diff
        .strip_prefix("# proposed_content_sha256: ")
        .and_then(|rest| rest.split_once('\n').map(|(value, _)| value))
    else {
        return Ok(None);
    };
    if validate_sha256_fingerprint(fingerprint).is_err() {
        return Ok(None);
    }
    let expected_path = required_display_string(proposal, "path")?;
    let expected_operation = required_display_string(proposal, "operation")?;
    let expected_chars = display_usize(proposal, "content_chars")?;
    let Some(events) = run_events.get("events").and_then(Value::as_array) else {
        return Ok(None);
    };
    let expected_id = required_display_string(proposal, "proposal_id")?;
    for event in events.iter().rev() {
        if event.get("kind").and_then(Value::as_str) != Some("WorkspacePatchProposed") {
            continue;
        }
        let Some(payload) = event.get("payload") else {
            continue;
        };
        if payload.get("proposal_id").and_then(Value::as_str) != Some(expected_id.as_str())
            || payload.get("path").and_then(Value::as_str) != Some(expected_path.as_str())
            || payload.get("operation").and_then(Value::as_str) != Some(expected_operation.as_str())
        {
            continue;
        }
        let Some(content) = payload.get("replacement_content").and_then(Value::as_str) else {
            continue;
        };
        if content.chars().count() == expected_chars
            && is_safe_workspace_write_material(content)
            && format!("sha256:{:x}", Sha256::digest(content.as_bytes())) == fingerprint
        {
            return Ok(Some(content.to_owned()));
        }
    }
    Ok(None)
}

fn workspace_path_is_clean_for_automatic_apply(path: &str) -> bool {
    workspace_path_is_clean_for_automatic_apply_in(std::path::Path::new("."), path)
}

fn workspace_path_is_clean_for_automatic_apply_in(workspace: &std::path::Path, path: &str) -> bool {
    let output = match Command::new("git")
        .current_dir(workspace)
        .args([
            "--literal-pathspecs",
            "status",
            "--porcelain=v1",
            "--ignored=matching",
            "--untracked-files=all",
            "--",
            path,
        ])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return false,
    };
    git_status_porcelain_is_clean(&output.stdout)
}

fn git_status_porcelain_is_clean(output: &[u8]) -> bool {
    output.iter().all(u8::is_ascii_whitespace)
}

fn extract_patch_file_apply_material(
    run_events: &Value,
    proposal: &serde_json::Map<String, Value>,
) -> Result<Value, RuntimeClientError> {
    let expected_proposal_id = required_display_string(proposal, "proposal_id")?;
    let expected_path = required_display_string(proposal, "path")?;
    let expected_content_chars = display_usize(proposal, "content_chars")?;
    let expected_hunk_count = display_usize(proposal, "hunk_count")?;
    let expected_hunk_fingerprint = required_display_string(proposal, "hunk_fingerprint")?;
    validate_sha256_fingerprint(&expected_hunk_fingerprint)?;

    let object = run_events
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let events = object
        .get("events")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut saw_workspace_patch_proposed = false;
    let mut saw_matching_workspace_patch_proposed = false;
    let mut saw_workspace_patch_proposed_material = false;
    for event in events.iter().rev() {
        let Some(event_object) = event.as_object() else {
            return Err(RuntimeClientError::InvalidResponse);
        };
        let kind = required_display_string(event_object, "kind")?;
        if kind == "WorkspacePatchProposed" {
            saw_workspace_patch_proposed = true;
            let Some(payload) = event_object.get("payload").and_then(Value::as_object) else {
                continue;
            };
            if payload.get("proposal_id").and_then(Value::as_str)
                != Some(expected_proposal_id.as_str())
                || payload.get("path").and_then(Value::as_str) != Some(expected_path.as_str())
                || payload.get("operation").and_then(Value::as_str) != Some("patch_file")
            {
                continue;
            }
            saw_matching_workspace_patch_proposed = true;
            let mut input = serde_json::Map::new();
            input.insert(
                "operation".to_string(),
                Value::String("patch_file".to_string()),
            );
            input.insert("path".to_string(), Value::String(expected_path.clone()));
            if let Some(patch_hunks) = payload.get("patch_hunks") {
                saw_workspace_patch_proposed_material = true;
                input.insert("hunks".to_string(), patch_hunks.clone());
            } else if let (Some(old_text), Some(new_text)) = (
                payload.get("patch_old_text").and_then(Value::as_str),
                payload.get("patch_new_text").and_then(Value::as_str),
            ) {
                saw_workspace_patch_proposed_material = true;
                input.insert("old_text".to_string(), Value::String(old_text.to_string()));
                input.insert("new_text".to_string(), Value::String(new_text.to_string()));
            }
            if let Some(material) = patch_file_apply_material_from_input(
                &input,
                expected_hunk_count,
                expected_content_chars,
                &expected_hunk_fingerprint,
            )? {
                return Ok(material);
            }
            continue;
        }
        if kind != "LlmResponseReceived" && kind != "SecondPassLlmResponseReceived" {
            continue;
        }
        let Some(payload) = event_object.get("payload").and_then(Value::as_object) else {
            continue;
        };
        let Some(content_preview) = payload.get("content_preview").and_then(Value::as_str) else {
            continue;
        };
        for block in brownie_tool_intent_blocks(content_preview) {
            let Ok(intent) = serde_json::from_str::<Value>(&block) else {
                continue;
            };
            let Some(requests) = intent.get("tool_requests").and_then(Value::as_array) else {
                continue;
            };
            for request in requests {
                let Some(request) = request.as_object() else {
                    continue;
                };
                if request.get("tool_id").and_then(Value::as_str) != Some("workspace.write") {
                    continue;
                }
                let Some(input) = request.get("input").and_then(Value::as_object) else {
                    continue;
                };
                if input.get("path").and_then(Value::as_str) != Some(expected_path.as_str())
                    || input.get("operation").and_then(Value::as_str) != Some("patch_file")
                {
                    continue;
                }
                if let Some(material) = patch_file_apply_material_from_input(
                    input,
                    expected_hunk_count,
                    expected_content_chars,
                    &expected_hunk_fingerprint,
                )? {
                    return Ok(material);
                }
            }
        }
    }
    debug_invalid_response_note(
        "extract_patch_file_apply_material",
        &format!(
            "no material matched: events={} saw_workspace_patch_proposed={} saw_matching_workspace_patch_proposed={} saw_workspace_patch_proposed_material={} expected_hunk_count={} expected_content_chars={} expected_hunk_fingerprint={}",
            events.len(),
            saw_workspace_patch_proposed,
            saw_matching_workspace_patch_proposed,
            saw_workspace_patch_proposed_material,
            expected_hunk_count,
            expected_content_chars,
            expected_hunk_fingerprint
        ),
    );
    Err(RuntimeClientError::InvalidResponse)
}

fn brownie_tool_intent_blocks(content: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut rest = content;
    const START: &str = "```brownie-tool-intent";
    const END: &str = "```";
    while let Some(start) = rest.find(START) {
        let after_start = &rest[start + START.len()..];
        let after_newline = match after_start.find('\n') {
            Some(index) => &after_start[index + 1..],
            None => break,
        };
        let Some(end) = after_newline.find(END) else {
            break;
        };
        blocks.push(after_newline[..end].trim().to_string());
        rest = &after_newline[end + END.len()..];
    }
    blocks
}

fn patch_file_apply_material_from_input(
    input: &serde_json::Map<String, Value>,
    expected_hunk_count: usize,
    expected_content_chars: usize,
    expected_hunk_fingerprint: &str,
) -> Result<Option<Value>, RuntimeClientError> {
    if let Some(hunks_value) = input.get("hunks") {
        if input.get("old_text").is_some() || input.get("new_text").is_some() {
            return Ok(None);
        }
        let Some(hunks) = hunks_value.as_array() else {
            return Ok(None);
        };
        if !(1..=5).contains(&hunks.len()) || hunks.len() != expected_hunk_count {
            return Ok(None);
        }
        let mut checked_hunks = Vec::with_capacity(hunks.len());
        for hunk in hunks {
            let Some(hunk) = hunk.as_object() else {
                return Ok(None);
            };
            let Some(old_text) = hunk.get("old_text").and_then(Value::as_str) else {
                return Ok(None);
            };
            let Some(new_text) = hunk.get("new_text").and_then(Value::as_str) else {
                return Ok(None);
            };
            if !is_safe_workspace_write_material(old_text)
                || !is_safe_workspace_write_material(new_text)
                || old_text.is_empty()
            {
                return Ok(None);
            }
            let occurrence = match hunk.get("occurrence") {
                Some(Value::Number(value)) => {
                    let Some(value) = value.as_u64() else {
                        return Ok(None);
                    };
                    if value == 0 {
                        return Ok(None);
                    }
                    Some(value as usize)
                }
                Some(Value::Null) | None => None,
                Some(_) => return Ok(None),
            };
            checked_hunks.push((old_text.to_string(), new_text.to_string(), occurrence));
        }
        if patch_material_content_chars(&checked_hunks) != expected_content_chars
            || patch_hunks_fingerprint_cli(&checked_hunks) != expected_hunk_fingerprint
        {
            debug_invalid_response_note(
                "patch_file_apply_material_from_input",
                &format!(
                    "hunks material mismatch: actual_content_chars={} expected_content_chars={} actual_hunk_fingerprint={} expected_hunk_fingerprint={}",
                    patch_material_content_chars(&checked_hunks),
                    expected_content_chars,
                    patch_hunks_fingerprint_cli(&checked_hunks),
                    expected_hunk_fingerprint
                ),
            );
            return Ok(None);
        }
        return Ok(Some(json!({
            "patch_hunks": checked_hunks
                .into_iter()
                .map(|(old_text, new_text, occurrence)| json!({
                    "old_text": old_text,
                    "new_text": new_text,
                    "occurrence": occurrence,
                }))
                .collect::<Vec<_>>()
        })));
    }

    let Some(old_text) = input.get("old_text").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(new_text) = input.get("new_text").and_then(Value::as_str) else {
        return Ok(None);
    };
    if expected_hunk_count != 1
        || old_text.is_empty()
        || !is_safe_workspace_write_material(old_text)
        || !is_safe_workspace_write_material(new_text)
    {
        return Ok(None);
    }
    let hunks = vec![(old_text.to_string(), new_text.to_string(), None)];
    if patch_material_content_chars(&hunks) != expected_content_chars
        || patch_hunks_fingerprint_cli(&hunks) != expected_hunk_fingerprint
    {
        return Ok(None);
    }
    Ok(Some(json!({
        "patch_old_text": old_text,
        "patch_new_text": new_text,
    })))
}

fn is_safe_workspace_write_material(value: &str) -> bool {
    value.chars().count() <= MAX_WORKSPACE_WRITE_CONTENT_CHARS && !value.contains('\0')
}

fn patch_material_content_chars(hunks: &[(String, String, Option<usize>)]) -> usize {
    hunks
        .iter()
        .map(|(old_text, new_text, _)| old_text.chars().count() + new_text.chars().count())
        .sum()
}

fn patch_hunks_fingerprint_cli(hunks: &[(String, String, Option<usize>)]) -> String {
    if hunks.len() == 1 && hunks[0].2.is_none() {
        return patch_hunk_fingerprint_cli(&hunks[0].0, &hunks[0].1);
    }
    let canonical_hunks = hunks
        .iter()
        .map(|(old_text, new_text, occurrence)| {
            json!({
                "old_text_chars": old_text.chars().count(),
                "old_text_sha256": sha256_fingerprint(old_text.as_bytes()),
                "new_text_chars": new_text.chars().count(),
                "new_text_sha256": sha256_fingerprint(new_text.as_bytes()),
                "occurrence": occurrence,
            })
        })
        .collect::<Vec<_>>();
    let canonical = json!({
        "version": "patch_file_multi_hunk_v1",
        "hunks": canonical_hunks,
    });
    sha256_fingerprint(canonical.to_string().as_bytes())
}

fn patch_hunk_fingerprint_cli(old_text: &str, new_text: &str) -> String {
    let canonical = json!({
        "version": "patch_file_single_hunk_v1",
        "old_text_chars": old_text.chars().count(),
        "old_text_sha256": sha256_fingerprint(old_text.as_bytes()),
        "new_text_chars": new_text.chars().count(),
        "new_text_sha256": sha256_fingerprint(new_text.as_bytes()),
    });
    sha256_fingerprint(canonical.to_string().as_bytes())
}

fn sha256_fingerprint(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    format!("sha256:{}", hex_prefix(&digest, 32))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectProposalApplyOutcome {
    Applied,
    Rejected,
}

fn classify_direct_proposal_apply_result(
    result: &Value,
) -> Result<DirectProposalApplyOutcome, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let apply = object_field_from_value(object, "apply_result")?;
    let apply_status = display_string(apply, "apply_status")?;
    let applied = display_bool(apply, "applied")?;
    let authorization_consumed = display_bool(apply, "authorization_consumed")?;
    let failed_checks = apply
        .get("failed_checks")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let blocked_checks: &[Value] = apply
        .get("blocked_checks")
        .map(|checks| {
            checks
                .as_array()
                .map(Vec::as_slice)
                .ok_or(RuntimeClientError::InvalidResponse)
        })
        .transpose()?
        .unwrap_or(&[]);
    validate_direct_proposal_apply_checks(failed_checks)?;
    validate_direct_proposal_apply_checks(blocked_checks)?;
    let has_expired_authorization = failed_checks.iter().any(|check| {
        check
            .as_str()
            .is_some_and(|value| value == "approval_not_expired")
    });
    if apply_status == "Denied" && !applied && !authorization_consumed && has_expired_authorization
    {
        return Err(RuntimeClientError::ProposalApplyAuthorizationExpired);
    }
    if apply_status == "Denied" && !applied && !authorization_consumed {
        if failed_checks.is_empty() && blocked_checks.is_empty() {
            return Err(RuntimeClientError::InvalidResponse);
        }
        if !matches!(
            required_display_string(apply, "operation")?.as_str(),
            "replace_file" | "create_file" | "patch_file"
        ) {
            return Err(RuntimeClientError::InvalidResponse);
        }
        required_display_string(apply, "path")?;
        required_apply_rejection_reason(apply)?;
        return Ok(DirectProposalApplyOutcome::Rejected);
    }
    if !matches!(
        display_string(apply, "operation")?.as_str(),
        "replace_file" | "create_file" | "patch_file"
    ) || apply_status != "Applied"
        || !applied
        || !authorization_consumed
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&required_display_string(apply, "post_write_sha256")?)?;
    Ok(DirectProposalApplyOutcome::Applied)
}

fn validate_direct_proposal_apply_checks(checks: &[Value]) -> Result<(), RuntimeClientError> {
    if checks.len() > MAX_APPLY_CHECKS_TRANSPORT {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for check in checks {
        bounded_string(check)?;
    }
    Ok(())
}

#[cfg(test)]
fn validate_direct_proposal_apply_result(result: &Value) -> Result<(), RuntimeClientError> {
    match classify_direct_proposal_apply_result(result)? {
        DirectProposalApplyOutcome::Applied => Ok(()),
        DirectProposalApplyOutcome::Rejected => Err(RuntimeClientError::InvalidResponse),
    }
}

/// Normalizes the two documented `proposal.apply` result envelopes used by
/// Runtime versions into the wrapper consumed by the objective route.
///
/// Runtime may return either `{ "apply_result": { ... } }` or the apply
/// result object directly. The latter is not an arbitrary fallback: it must
/// contain every field required to classify an apply outcome before it is
/// wrapped. This keeps malformed responses fail-closed while allowing expiry
/// recovery to see the same canonical result as a successful apply.
fn canonicalize_direct_proposal_apply_result(result: Value) -> Result<Value, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if object
        .get("apply_result")
        .and_then(Value::as_object)
        .is_some()
    {
        return Ok(result);
    }
    if [
        "operation",
        "apply_status",
        "applied",
        "authorization_consumed",
        "failed_checks",
    ]
    .into_iter()
    .all(|field| object.contains_key(field))
    {
        return Ok(json!({ "apply_result": result }));
    }
    Err(RuntimeClientError::InvalidResponse)
}

fn merge_direct_proposal_apply_result(
    original: Value,
    proposal_apply: Value,
    outcome: DirectProposalApplyOutcome,
) -> Result<Value, RuntimeClientError> {
    let mut object = original
        .as_object()
        .cloned()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    object.insert("proposal_apply_result".to_string(), proposal_apply);
    // The direct `proposal.apply` result is newer than the drive's retained
    // execution outcome.  A pre-write denial must supersede a stale resume
    // outcome, otherwise the controller would repeat the rejected candidate
    // instead of materializing exact-target repair feedback.
    if outcome == DirectProposalApplyOutcome::Rejected {
        object.remove("execution_outcome");
    }
    let (status, reason) = match outcome {
        DirectProposalApplyOutcome::Applied => (
            "objective_proposal_applied",
            "objective proposal applied through Runtime proposal.apply",
        ),
        DirectProposalApplyOutcome::Rejected => (
            "objective_proposal_apply_rejected",
            "Runtime rejected the proposal before any workspace write; create bounded repair feedback from the reported target and failed checks.",
        ),
    };
    object.insert("status".to_string(), Value::String(status.to_string()));
    object.insert(
        "next_route".to_string(),
        json!({
            "kind": "inspect_progress_overview",
            "next_action": "inspect_progress_overview",
            "reason": reason,
        }),
    );
    object.insert(
        "next_action".to_string(),
        Value::String("inspect_progress_overview".to_string()),
    );
    object.insert("stop_reason".to_string(), Value::String(status.to_string()));
    Ok(Value::Object(object))
}

fn debug_invalid_response(stage: &str, error: RuntimeClientError) -> RuntimeClientError {
    if env::var_os("BROWNIE_CLI_DEBUG_INVALID_RESPONSE").is_some() {
        eprintln!("brownie debug: invalid response at {stage}: {error:?}");
    }
    error
}

fn debug_invalid_response_note(stage: &str, note: &str) {
    if env::var_os("BROWNIE_CLI_DEBUG_INVALID_RESPONSE").is_some() {
        eprintln!("brownie debug: {stage}: {note}");
    }
}

fn objective_apply_verification_params(
    result: &Value,
) -> Result<Option<Value>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "verify_objective_apply_explicitly" {
        return Ok(None);
    }
    let authorization = object_field(result, "objective_proposal_authorization_preflight_result")?;
    let proposal_apply = object_field(result, "proposal_apply_result")?;
    let apply = object_field_from_value(proposal_apply, "apply_result")?;
    let progress_fingerprint = required_display_string(route, "progress_fingerprint")?;
    validate_sha256_fingerprint(&progress_fingerprint)?;
    let apply_fingerprint = required_display_string(route, "apply_fingerprint")?;
    validate_sha256_fingerprint(&apply_fingerprint)?;
    let post_write_sha256 = required_display_string(apply, "post_write_sha256")?;
    validate_sha256_fingerprint(&post_write_sha256)?;
    if display_string(apply, "apply_status")? != "Applied"
        || !display_bool(apply, "applied")?
        || !display_bool(apply, "authorization_consumed")?
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let session_id = required_display_string(authorization, "session_id")?;
    let continuation_id =
        stable_cli_objective_route_id("objective.verify", &session_id, &apply_fingerprint);

    Ok(Some(json!({
        "authorize": true,
        "continuation_id": continuation_id,
        "expected_progress_fingerprint": progress_fingerprint,
        "expected_aggregate_sequence": required_u64(route, "aggregate_sequence")?,
        "objective_apply_verification_target": {
            "authorize_objective_apply_verification": true,
            "objective_apply_continuation_id": required_display_string(object, "objective_continue_continuation_id")?,
            "expected_objective_apply_decision_id": required_display_string(object, "objective_continue_decision_id")?,
            "journey_id": required_display_string(authorization, "journey_id")?,
            "session_id": session_id,
            "source_drive_id": required_display_string(authorization, "source_drive_id")?,
            "expected_task_id": required_display_string(authorization, "task_id")?,
            "expected_run_id": required_display_string(authorization, "run_id")?,
            "expected_proposal_id": required_display_string(authorization, "proposal_id")?,
            "expected_apply_id": required_display_string(apply, "apply_id")?,
            "expected_operation": required_display_string(apply, "operation")?,
            "expected_apply_status": required_display_string(apply, "apply_status")?,
            "expected_authorization_consumed": display_bool(apply, "authorization_consumed")?,
            "expected_path_fingerprint": required_display_string(authorization, "path_fingerprint")?,
            "expected_apply_fingerprint": apply_fingerprint,
            "expected_post_write_sha256": post_write_sha256,
        }
    })))
}

fn validate_objective_apply_verification_result(result: &Value) -> Result<(), RuntimeClientError> {
    let verification = object_field(result, "objective_apply_verification_result")?;
    if display_string(verification, "verification_status")? != "verified"
        || !is_objective_workspace_operation(&display_string(verification, "operation")?)
        || display_string(verification, "route_kind")? != "accept_objective_completion_explicitly"
        || display_string(verification, "next_action")? != "accept_objective_completion"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "path_fingerprint",
        "apply_fingerprint",
        "expected_post_write_sha256",
        "current_target_sha256",
        "verification_fingerprint",
    ] {
        validate_sha256_fingerprint(&required_display_string(verification, key)?)?;
    }
    if required_display_string(verification, "expected_post_write_sha256")?
        != required_display_string(verification, "current_target_sha256")?
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let route = object_field(result, "next_route")?;
    if display_string(route, "kind")? != "accept_objective_completion_explicitly"
        || display_string(route, "next_action")? != "accept_objective_completion"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(())
}

fn is_objective_workspace_operation(operation: &str) -> bool {
    matches!(operation, "replace_file" | "patch_file")
}

fn objective_completion_acceptance_params(
    result: &Value,
) -> Result<Option<Value>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "accept_objective_completion_explicitly" {
        return Ok(None);
    }
    let authorization = object_field(result, "objective_proposal_authorization_preflight_result")?;
    let proposal_apply = object_field(result, "proposal_apply_result")?;
    let apply = object_field_from_value(proposal_apply, "apply_result")?;
    let verification = object_field(result, "objective_apply_verification_result")?;
    let progress_fingerprint = required_display_string(route, "progress_fingerprint")?;
    validate_sha256_fingerprint(&progress_fingerprint)?;
    let apply_fingerprint = required_display_string(verification, "apply_fingerprint")?;
    validate_sha256_fingerprint(&apply_fingerprint)?;
    let verification_fingerprint =
        required_display_string(verification, "verification_fingerprint")?;
    validate_sha256_fingerprint(&verification_fingerprint)?;
    let post_write_sha256 = required_display_string(verification, "expected_post_write_sha256")?;
    validate_sha256_fingerprint(&post_write_sha256)?;
    let current_target_sha256 = required_display_string(verification, "current_target_sha256")?;
    validate_sha256_fingerprint(&current_target_sha256)?;
    if display_string(verification, "verification_status")? != "verified"
        || display_string(verification, "route_kind")? != "accept_objective_completion_explicitly"
        || display_string(verification, "next_action")? != "accept_objective_completion"
        || display_string(apply, "apply_status")? != "Applied"
        || !display_bool(apply, "applied")?
        || !display_bool(apply, "authorization_consumed")?
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let session_id = required_display_string(authorization, "session_id")?;
    let continuation_id =
        stable_cli_objective_route_id("objective.complete", &session_id, &verification_fingerprint);

    Ok(Some(json!({
        "authorize": true,
        "continuation_id": continuation_id,
        "expected_progress_fingerprint": progress_fingerprint,
        "expected_aggregate_sequence": required_u64(route, "aggregate_sequence")?,
        "objective_completion_acceptance_target": {
            "authorize_objective_completion_acceptance": true,
            "objective_apply_verification_continuation_id": required_display_string(object, "objective_continue_continuation_id")?,
            "expected_objective_apply_verification_decision_id": required_display_string(object, "objective_continue_decision_id")?,
            "journey_id": required_display_string(authorization, "journey_id")?,
            "session_id": session_id,
            "source_drive_id": required_display_string(authorization, "source_drive_id")?,
            "expected_task_id": required_display_string(authorization, "task_id")?,
            "expected_run_id": required_display_string(authorization, "run_id")?,
            "expected_proposal_id": required_display_string(authorization, "proposal_id")?,
            "expected_apply_id": required_display_string(apply, "apply_id")?,
            "expected_operation": required_display_string(apply, "operation")?,
            "expected_apply_status": required_display_string(apply, "apply_status")?,
            "expected_authorization_consumed": display_bool(apply, "authorization_consumed")?,
            "expected_path_fingerprint": required_display_string(authorization, "path_fingerprint")?,
            "expected_apply_fingerprint": apply_fingerprint,
            "expected_post_write_sha256": post_write_sha256,
            "expected_current_target_sha256": current_target_sha256,
            "expected_verification_status": required_display_string(verification, "verification_status")?,
            "expected_verification_route_kind": required_display_string(verification, "route_kind")?,
            "expected_verification_fingerprint": verification_fingerprint,
        }
    })))
}

fn validate_objective_completion_acceptance_result(
    result: &Value,
) -> Result<(), RuntimeClientError> {
    let completion = object_field(result, "objective_completion_acceptance_result")?;
    if display_string(completion, "acceptance_status")? != "accepted"
        || !is_objective_workspace_operation(&display_string(completion, "operation")?)
        || display_string(completion, "verification_status")? != "verified"
        || display_string(completion, "next_action")? != "close_headless_run"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    for key in [
        "path_fingerprint",
        "apply_fingerprint",
        "expected_post_write_sha256",
        "current_target_sha256",
        "verification_fingerprint",
        "acceptance_fingerprint",
    ] {
        validate_sha256_fingerprint(&required_display_string(completion, key)?)?;
    }
    if required_display_string(completion, "expected_post_write_sha256")?
        != required_display_string(completion, "current_target_sha256")?
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let route = object_field(result, "next_route")?;
    if display_string(route, "kind")? != "refresh_progress_overview"
        || display_string(route, "next_action")? != "close_headless_run"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(())
}

fn objective_completion_close_target(
    result: &Value,
) -> Result<Option<CompletionAcceptanceTarget>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(completion) = optional_object_field(object, "objective_completion_acceptance_result")
    else {
        return Ok(None);
    };
    let Some(route) = optional_object_field(object, "next_route") else {
        return Ok(None);
    };
    if display_string(route, "kind")? != "refresh_progress_overview"
        || display_string(route, "next_action")? != "close_headless_run"
    {
        return Ok(None);
    }
    if display_string(completion, "acceptance_status")? != "accepted"
        || display_string(completion, "verification_status")? != "verified"
        || display_string(completion, "next_action")? != "close_headless_run"
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    let session_id = required_display_string(completion, "session_id")?;
    let task_id = required_display_string(completion, "task_id")?;
    let run_id = required_display_string(completion, "run_id")?;
    let terminal_completion_fingerprint =
        required_display_string(completion, "acceptance_fingerprint")?;
    validate_sha256_fingerprint(&terminal_completion_fingerprint)?;
    let expected_start_session_sequence = required_u64(object, "end_session_sequence")?;

    Ok(Some(CompletionAcceptanceTarget {
        session_id,
        task_id,
        run_id,
        terminal_completion_fingerprint,
        expected_start_session_sequence,
    }))
}

fn validate_objective_completion_close_route(result: &Value) -> Result<(), RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let closure = object_field(result, "completion_closure")?;
    let next_action = display_string(object, "next_action")?;
    if display_string(closure, "status")? != "complete"
        || !matches!(
            next_action.as_str(),
            "close_headless_run" | "inspect_progress_overview"
        )
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    validate_sha256_fingerprint(&required_display_string(closure, "closure_fingerprint")?)?;
    validate_sha256_fingerprint(&required_display_string(closure, "progress_fingerprint")?)?;
    if let Some(fingerprint) = closure.get("terminal_completion_fingerprint") {
        validate_sha256_fingerprint(&bounded_string(fingerprint)?)?;
    }
    if let Some(route) = optional_object_field(object, "next_route") {
        let route_kind = display_string(route, "kind")?;
        if !matches!(
            route_kind.as_str(),
            "refresh_progress_overview" | "inspect_progress_overview" | "no_eligible_task"
        ) {
            return Err(RuntimeClientError::InvalidResponse);
        }
    }
    if let Some(accepted) = optional_object_field(object, "accepted_completion") {
        validate_sha256_fingerprint(&required_display_string(
            accepted,
            "terminal_completion_fingerprint",
        )?)?;
    }
    Ok(())
}

fn merge_objective_drive_result(
    previous: &Value,
    drive: Value,
) -> Result<Value, RuntimeClientError> {
    let previous = previous
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut drive = drive
        .as_object()
        .cloned()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    for key in [
        "journey",
        "journey_execution",
        "selected_headless_journey_context",
        "terminal_completion_evidence",
        "objective_proposal_authorization_preflight_result",
        "proposal_apply_result",
        "objective_apply_verification_result",
        "objective_completion_acceptance_result",
        "objective_continue_decision_id",
        "objective_continue_continuation_id",
        "objective_continue_post_progress_fingerprint",
        "objective_continue_post_aggregate_sequence",
    ] {
        if let Some(value) = previous.get(key) {
            drive.insert(key.to_string(), value.clone());
        }
    }
    Ok(Value::Object(drive))
}

fn merge_resume_drive_result(advance: &Value, drive: Value) -> Result<Value, RuntimeClientError> {
    let advance = advance
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut drive = drive
        .as_object()
        .cloned()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let step = resume_result_first_step(advance);

    for key in [
        "decision_id",
        "continuation_id",
        "selected_task_id",
        "selected_run_id",
        "candidate_count",
        "current_aggregate_sequence",
        "post_aggregate_sequence",
    ] {
        if drive.get(key).is_none() {
            if let Some(value) = resume_result_field(advance, step, key) {
                drive.insert(key.to_string(), value.clone());
            }
        }
    }
    if drive.get("stale").is_none() {
        drive.insert("stale".to_string(), Value::Bool(false));
    }
    if drive.get("selected_headless_journey_context").is_none() {
        if let Some(value) = advance.get("selected_headless_journey_context") {
            drive.insert(
                "selected_headless_journey_context".to_string(),
                value.clone(),
            );
        }
    }
    Ok(Value::Object(drive))
}

fn attach_resume_route_candidate_context(
    result: Value,
    candidate: &CliResumeRouteCandidate,
) -> Result<Value, RuntimeClientError> {
    let mut object = result
        .as_object()
        .cloned()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if object.get("selected_headless_journey_context").is_none() {
        object.insert(
            "selected_headless_journey_context".to_string(),
            json!({
                "kind": "headless_journey_context",
                "selection_source": "headless_route_candidate",
                "journey_id": candidate.journey_id,
                "session_id": candidate.session_id,
                "task_id": candidate.task_id,
                "run_id": candidate.run_id,
                "selected_task_id": candidate.task_id,
                "selected_run_id": candidate.run_id,
                "current_session_sequence": candidate.next_session_sequence
            }),
        );
    }
    Ok(Value::Object(object))
}

fn merge_objective_continue_result(
    original: Value,
    continuation: Value,
) -> Result<Value, RuntimeClientError> {
    let mut object = original
        .as_object()
        .cloned()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let continuation = continuation
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if let Some(value) = continuation.get("objective_proposal_authorization_preflight_result") {
        object.insert(
            "objective_proposal_authorization_preflight_result".to_string(),
            value.clone(),
        );
    }
    if let Some(value) = continuation.get("proposal_apply_result") {
        object.insert("proposal_apply_result".to_string(), value.clone());
    }
    if let Some(value) = continuation.get("objective_apply_verification_result") {
        object.insert(
            "objective_apply_verification_result".to_string(),
            value.clone(),
        );
    }
    if let Some(value) = continuation.get("objective_completion_acceptance_result") {
        object.insert(
            "objective_completion_acceptance_result".to_string(),
            value.clone(),
        );
    }
    if let Some(value) = continuation.get("next_route") {
        object.insert("next_route".to_string(), value.clone());
    }
    if let Some(value) = continuation.get("selected_headless_journey_context") {
        object.insert(
            "selected_headless_journey_context".to_string(),
            value.clone(),
        );
    }
    let continuation_next_action = continuation
        .get("next_action")
        .map(bounded_json_string)
        .transpose()?;
    if let Some(value) = continuation_next_action.as_ref() {
        object.insert("next_action".to_string(), value.clone());
    }
    for (source_key, target_key) in [
        ("decision_id", "objective_continue_decision_id"),
        ("continuation_id", "objective_continue_continuation_id"),
        (
            "post_progress_fingerprint",
            "objective_continue_post_progress_fingerprint",
        ),
        (
            "post_aggregate_sequence",
            "objective_continue_post_aggregate_sequence",
        ),
    ] {
        if let Some(value) = continuation.get(source_key) {
            object.insert(target_key.to_string(), value.clone());
        }
    }
    let stop_reason = match continuation_next_action.as_ref().and_then(Value::as_str) {
        Some("close_headless_run") => "objective_completion_accepted",
        Some("accept_objective_completion") => "objective_apply_verified",
        Some("verify_objective_apply") => "objective_proposal_apply_ready_for_verification",
        Some("apply_authorized_objective_proposal") => {
            "objective_proposal_authorization_preflight_ready"
        }
        _ => "objective_route_followed",
    };
    object.insert(
        "stop_reason".to_string(),
        Value::String(stop_reason.to_string()),
    );
    Ok(Value::Object(object))
}

fn completion_acceptance_target(
    result: &Value,
) -> Result<Option<CompletionAcceptanceTarget>, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let Some(closure) = optional_object_field(object, "completion_closure") else {
        return Ok(None);
    };
    let closure_status = display_string(closure, "status")?;
    if closure_status != "complete"
        || object.get("accepted_completion").is_some()
        || object.get("completion_finalization").is_some()
        || object
            .get("objective_completion_acceptance_result")
            .is_some()
    {
        return Ok(None);
    }

    let terminal = object
        .get("terminal_completion_evidence")
        .and_then(Value::as_object)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let terminal_completion_fingerprint =
        display_string(terminal, "completion_result_fingerprint")?;
    validate_sha256_fingerprint(&terminal_completion_fingerprint)?;

    let journey = optional_object_field(object, "journey")
        .or_else(|| optional_object_field(object, "journey_execution"))
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let session_id = display_string(object, "session_id")?;
    let task_id = display_string(journey, "task_id")?;
    let run_id = display_string(journey, "run_id")?;
    let expected_start_session_sequence = required_u64(object, "end_session_sequence")?;

    Ok(Some(CompletionAcceptanceTarget {
        session_id,
        task_id,
        run_id,
        terminal_completion_fingerprint,
        expected_start_session_sequence,
    }))
}

fn task_run_completion_acceptance_params(target: &CompletionAcceptanceTarget) -> Value {
    json!({
        "task_id": target.task_id.as_str(),
        "completion_acceptance": {
            "authorize_completion_acceptance": true,
            "source_run_id": target.run_id.as_str(),
            "acceptance_id": format!("{}.ok", target.session_id),
            "expected_completion_result_fingerprint": target.terminal_completion_fingerprint.as_str(),
        }
    })
}

fn accepted_completion_route_params(
    target: &CompletionAcceptanceTarget,
    authorize_completion_finalization: bool,
    expected_completion_closure_fingerprint: Option<&str>,
) -> Value {
    let drive_suffix = if authorize_completion_finalization {
        "finalize"
    } else {
        "done"
    };
    let mut params = json!({
        "authorize": true,
        "session_id": target.session_id.as_str(),
        "drive_id": format!("{}.{}", target.session_id, drive_suffix),
        "expected_start_session_sequence": target.expected_start_session_sequence,
        "max_advances": 1,
        "max_steps_per_advance": 1
    });

    if authorize_completion_finalization {
        params["authorize_completion_finalization"] = Value::Bool(true);
    }
    if let Some(fingerprint) = expected_completion_closure_fingerprint {
        params["expected_completion_closure_fingerprint"] = Value::String(fingerprint.to_string());
    }
    params
}

fn validate_cli_objective(objective: &str) -> Result<(), RuntimeClientError> {
    if objective.is_empty() {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(())
}

fn configured_cli_run_mode_id() -> Result<Option<String>, RuntimeClientError> {
    let Some(mode_id) = env::var(CLI_RUN_MODE_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    if mode_id.chars().count() > CLI_RUN_MAX_MODE_ID_CHARS
        || !mode_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
    {
        return Err(RuntimeClientError::InvalidRunModeConfig);
    }
    Ok(Some(mode_id))
}

fn cli_run_invocation_id() -> String {
    Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(20)
        .collect()
}

fn stable_cli_resume_id(progress_fingerprint: &str, aggregate_sequence: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"brownie-cli-resume-v1\\0");
    hasher.update(progress_fingerprint.as_bytes());
    hasher.update(b"\\0");
    hasher.update(aggregate_sequence.to_string().as_bytes());
    let digest = hasher.finalize();
    format!("cli.resume.{}", hex_prefix(&digest, 16))
}

fn stable_cli_objective_route_id(kind: &str, session_id: &str, route_fingerprint: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"brownie-cli-objective-route-v1\\0");
    hasher.update(kind.as_bytes());
    hasher.update(b"\\0");
    hasher.update(session_id.as_bytes());
    hasher.update(b"\\0");
    hasher.update(route_fingerprint.as_bytes());
    let digest = hasher.finalize();
    format!("cli.obj.{}", hex_prefix(&digest, 16))
}

fn stable_cli_objective_authorization_token_fingerprint(route_fingerprint: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"brownie-cli-objective-authorization-v1\\0");
    hasher.update(route_fingerprint.as_bytes());
    let digest = hasher.finalize();
    format!("sha256:{}", hex_prefix(&digest, 32))
}

fn hex_prefix(bytes: &[u8], len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(len * 2);
    for byte in bytes.iter().take(len) {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn render_task_inspect(result: &Value) -> Result<String, RuntimeClientError> {
    let task = object_field(result, "task")?;
    let run = object_field(result, "run")?;
    let progress = optional_object_field(run, "progress_snapshot");

    let task_id = display_string(task, "task_id")?;
    let run_id = display_string(task, "run_id")?;
    let status = display_string(task, "status")?;
    let stage = display_string_from_optional(progress, "current_stage")?;
    let next_action = display_string_from_optional(progress, "next_action")?;

    Ok(format!(
        "task {task_id}\n  status: {status}\n  run: {run_id}\n  stage: {stage}\n  next: {next_action}\n"
    ))
}

fn render_run_inspect(result: &Value) -> Result<String, RuntimeClientError> {
    let run = object_field(result, "run")?;
    let progress = optional_object_field(run, "progress_snapshot");

    let run_id = display_string(run, "run_id")?;
    let task_id = display_optional_string(run, "task_id")?;
    let status = display_optional_string(run, "status")?;
    let stage = display_string_from_optional(progress, "current_stage")?;
    let next_action = display_string_from_optional(progress, "next_action")?;
    let event_count = display_usize(run, "event_count")?;

    Ok(format!(
        "run {run_id}\n  task: {task_id}\n  status: {status}\n  stage: {stage}\n  next: {next_action}\n  events: {event_count}\n"
    ))
}

fn render_task_list(result: &Value) -> Result<String, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let tasks = object
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let progress = object_field(result, "progress_overview")?;

    let task_count = display_usize_or(progress, "task_count", tasks.len())?;
    let runnable_count = display_usize_or(
        progress,
        "runnable_count",
        array_len(progress, "runnable_task_ids")?,
    )?;
    let blocked_count = display_usize_or(
        progress,
        "blocked_count",
        array_len(progress, "blocked_task_ids")?,
    )?;
    let terminal_count = display_usize_or(
        progress,
        "terminal_count",
        array_len(progress, "terminal_task_ids")?,
    )?;
    let parent_join_ready_ids =
        optional_array_field_checked(progress, "parent_join_ready_task_ids")?;
    let parent_join_ready_count = display_usize_or(
        progress,
        "parent_join_ready_count",
        parent_join_ready_ids.map(Vec::len).unwrap_or(0),
    )?;

    let mut output = format!(
        "tasks {task_count}\n  runnable: {runnable_count}\n  blocked: {blocked_count}\n  terminal: {terminal_count}\n  parent_join_ready: {parent_join_ready_count}\n"
    );
    render_status_counts(&mut output, progress)?;
    render_stage_counts(&mut output, progress)?;
    render_next_action_sets(&mut output, progress)?;
    render_blocked_sets(&mut output, progress)?;
    render_headless_route_candidates(&mut output, progress)?;
    output.push_str("  task rows:\n");
    for task in tasks.iter().take(MAX_TASK_LIST_ROWS) {
        let task = task
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let task_id = display_string(task, "task_id")?;
        let run_id = display_string(task, "run_id")?;
        let status = display_string(task, "status")?;
        output.push_str(&format!("  {task_id} {status} {run_id}\n"));
    }
    if tasks.len() > MAX_TASK_LIST_ROWS {
        output.push_str(&format!(
            "  ... {} more\n",
            tasks.len() - MAX_TASK_LIST_ROWS
        ));
    }
    Ok(output)
}

fn render_status_counts(
    output: &mut String,
    progress: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    let Some(counts) = optional_object_field_checked(progress, "status_counts")? else {
        return Ok(());
    };
    let keys = [
        "created",
        "queued",
        "running",
        "completed",
        "failed",
        "cancelled",
    ];
    let mut parts = Vec::new();
    for key in keys {
        if counts.contains_key(key) {
            parts.push(format!("{key}:{}", display_usize(counts, key)?));
        }
    }
    if !parts.is_empty() {
        output.push_str(&format!("  status_counts: {}\n", parts.join(" ")));
    }
    Ok(())
}

fn render_stage_counts(
    output: &mut String,
    progress: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    let Some(stages) = optional_array_field_checked(progress, "stage_counts")? else {
        return Ok(());
    };
    if stages.is_empty() {
        return Ok(());
    }
    output.push_str("  stages:\n");
    for stage in stages.iter().take(MAX_TASK_LIST_GROUP_ROWS) {
        let stage = stage
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let current_stage = display_string(stage, "current_stage")?;
        let task_count = display_usize_or(stage, "task_count", 0)?;
        output.push_str(&format!("    {current_stage}: {task_count}\n"));
    }
    render_truncation(
        output,
        "stage groups",
        stages.len(),
        MAX_TASK_LIST_GROUP_ROWS,
    );
    Ok(())
}

fn render_next_action_sets(
    output: &mut String,
    progress: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    let Some(sets) = optional_array_field_checked(progress, "next_action_sets")? else {
        return Ok(());
    };
    if sets.is_empty() {
        return Ok(());
    }
    output.push_str("  next actions:\n");
    for set in sets.iter().take(MAX_TASK_LIST_GROUP_ROWS) {
        let set = set.as_object().ok_or(RuntimeClientError::InvalidResponse)?;
        let next_action = display_string(set, "next_action")?;
        let task_count = display_count(set, "task_count", "task_ids")?;
        output.push_str(&format!("    {next_action}: {task_count}\n"));
    }
    render_truncation(
        output,
        "next action groups",
        sets.len(),
        MAX_TASK_LIST_GROUP_ROWS,
    );
    Ok(())
}

fn render_blocked_sets(
    output: &mut String,
    progress: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    let Some(sets) = optional_array_field_checked(progress, "blocked_sets")? else {
        return Ok(());
    };
    if sets.is_empty() {
        return Ok(());
    }
    output.push_str("  blocked groups:\n");
    for set in sets.iter().take(MAX_TASK_LIST_GROUP_ROWS) {
        let set = set.as_object().ok_or(RuntimeClientError::InvalidResponse)?;
        let current_stage = display_string(set, "current_stage")?;
        let next_action = display_string(set, "next_action")?;
        let task_count = display_count(set, "task_count", "task_ids")?;
        output.push_str(&format!(
            "    {current_stage} -> {next_action}: {task_count}\n"
        ));
    }
    render_truncation(
        output,
        "blocked groups",
        sets.len(),
        MAX_TASK_LIST_GROUP_ROWS,
    );
    Ok(())
}

fn render_headless_route_candidates(
    output: &mut String,
    progress: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    let Some(candidates) = optional_array_field_checked(progress, "headless_route_candidates")?
    else {
        return Ok(());
    };
    if candidates.is_empty() {
        return Ok(());
    }
    output.push_str("  headless routes:\n");
    for candidate in candidates.iter().take(MAX_HEADLESS_ROUTE_ROWS) {
        let candidate = candidate
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let priority = display_usize(candidate, "priority")?;
        let kind = display_string(candidate, "kind")?;
        let next_action = display_string(candidate, "next_action")?;
        let task_id = display_optional_string(candidate, "task_id")?;
        output.push_str(&format!(
            "    p{priority} {kind} {next_action} task:{task_id}\n"
        ));
    }
    render_truncation(
        output,
        "headless route candidates",
        candidates.len(),
        MAX_HEADLESS_ROUTE_ROWS,
    );
    Ok(())
}

fn render_mode_list(result: &Value) -> Result<String, RuntimeClientError> {
    let object = result
        .as_object()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let modes = object
        .get("modes")
        .and_then(Value::as_array)
        .ok_or(RuntimeClientError::InvalidResponse)?;
    let mut output = format!("modes {}\n", modes.len());
    for mode in modes.iter().take(MAX_MODE_LIST_ROWS) {
        let mode = mode
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
        let mode_id = display_string(mode, "mode_id")?;
        let display_name = display_string(mode, "display_name")?;
        let role = display_string(mode, "role_definition")?;
        let permissions = mode
            .get("permissions")
            .and_then(Value::as_object)
            .ok_or(RuntimeClientError::InvalidResponse)?;
        output.push_str(&format!("  {mode_id} {display_name}\n"));
        output.push_str(&format!("    role: {role}\n"));
        output.push_str(&format!(
            "    permissions: read_only={} workspace_write={} process_exec={} network_access={} llm_provider_access={} service_control={} destructive={} can_spawn_subtasks={} codebase_index={}\n",
            display_bool(permissions, "read_only")?,
            display_bool(permissions, "workspace_write")?,
            display_bool(permissions, "process_exec")?,
            display_bool(permissions, "network_access")?,
            display_bool(permissions, "llm_provider_access")?,
            display_bool(permissions, "service_control")?,
            display_bool(permissions, "destructive")?,
            display_bool(permissions, "can_spawn_subtasks")?,
            display_bool(permissions, "codebase_index")?
        ));
    }
    render_truncation(&mut output, "modes", modes.len(), MAX_MODE_LIST_ROWS);
    Ok(output)
}

fn object_field<'a>(
    value: &'a Value,
    key: &str,
) -> Result<&'a serde_json::Map<String, Value>, RuntimeClientError> {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .and_then(Value::as_object)
        .ok_or(RuntimeClientError::InvalidResponse)
}

fn optional_object_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    object.get(key).and_then(Value::as_object)
}

fn object_field_from_value<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a serde_json::Map<String, Value>, RuntimeClientError> {
    object
        .get(key)
        .and_then(Value::as_object)
        .ok_or(RuntimeClientError::InvalidResponse)
}

fn optional_array_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a Vec<Value>> {
    object.get(key).and_then(Value::as_array)
}

fn optional_object_field_checked<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a serde_json::Map<String, Value>>, RuntimeClientError> {
    match object.get(key) {
        Some(Value::Null) | None => Ok(None),
        Some(value) => value
            .as_object()
            .map(Some)
            .ok_or(RuntimeClientError::InvalidResponse),
    }
}

fn optional_array_field_checked<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Vec<Value>>, RuntimeClientError> {
    match object.get(key) {
        Some(Value::Null) | None => Ok(None),
        Some(value) => value
            .as_array()
            .map(Some)
            .ok_or(RuntimeClientError::InvalidResponse),
    }
}

fn validate_string_array(values: &[Value]) -> Result<(), RuntimeClientError> {
    for value in values {
        bounded_string(value)?;
    }
    Ok(())
}

fn validate_usize_values(
    object: &serde_json::Map<String, Value>,
) -> Result<(), RuntimeClientError> {
    for value in object.values() {
        required_number(value)?;
    }
    Ok(())
}

fn validate_progress_group_array(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<(), RuntimeClientError> {
    let Some(groups) = optional_array_field_checked(object, key)? else {
        return Ok(());
    };
    for group in groups {
        group
            .as_object()
            .ok_or(RuntimeClientError::InvalidResponse)?;
    }
    Ok(())
}

fn display_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    let Some(value) = object.get(key) else {
        return Ok("unknown".to_string());
    };
    bounded_string(value)
}

fn required_display_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    let Some(value) = object.get(key) else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    bounded_string(value)
}

fn required_apply_rejection_reason(
    object: &serde_json::Map<String, Value>,
) -> Result<String, RuntimeClientError> {
    let Some(value) = object.get("apply_reason") else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    bounded_apply_rejection_reason(value)
}

fn display_optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    match object.get(key) {
        Some(Value::Null) | None => Ok("none".to_string()),
        Some(value) => bounded_string(value),
    }
}

fn optional_bounded_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<(), RuntimeClientError> {
    match object.get(key) {
        Some(Value::Null) | None => Ok(()),
        Some(value) => bounded_string(value).map(|_| ()),
    }
}

fn display_string_from_optional(
    object: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    match object {
        Some(object) => display_string(object, key),
        None => Ok("unknown".to_string()),
    }
}

fn bounded_string(value: &Value) -> Result<String, RuntimeClientError> {
    let value = value.as_str().ok_or(RuntimeClientError::InvalidResponse)?;
    if value.is_empty()
        || value.chars().count() > MAX_TEXT_FIELD_CHARS
        || value.contains('\n')
        || value.contains('\r')
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(value.to_string())
}

fn required_workspace_write_content(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, RuntimeClientError> {
    let Some(value) = object.get(key).and_then(Value::as_str) else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    if value.chars().count() > MAX_WORKSPACE_WRITE_CONTENT_CHARS || value.contains('\0') {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(value.to_string())
}

fn validate_sha256_fingerprint(value: &str) -> Result<(), RuntimeClientError> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(RuntimeClientError::InvalidResponse);
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(())
}

fn bounded_json_string(value: &Value) -> Result<Value, RuntimeClientError> {
    bounded_string(value).map(Value::String)
}

fn bounded_apply_rejection_reason(value: &Value) -> Result<String, RuntimeClientError> {
    let value = value.as_str().ok_or(RuntimeClientError::InvalidResponse)?;
    if value.is_empty()
        || value.chars().count() > MAX_APPLY_REJECTION_REASON_CHARS
        || value.contains('\n')
        || value.contains('\r')
    {
        return Err(RuntimeClientError::InvalidResponse);
    }
    Ok(value.to_string())
}

fn bounded_json_apply_rejection_reason(value: &Value) -> Result<Value, RuntimeClientError> {
    bounded_apply_rejection_reason(value).map(Value::String)
}

fn bounded_json_string_list(value: &Value, max_items: usize) -> Result<Value, RuntimeClientError> {
    let values = value
        .as_array()
        .ok_or(RuntimeClientError::InvalidResponse)?;
    if values.len() > max_items {
        return Err(RuntimeClientError::InvalidResponse);
    }
    values
        .iter()
        .map(bounded_json_string)
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn bounded_json_optional_string(value: &Value) -> Result<Value, RuntimeClientError> {
    match value {
        Value::Null => Ok(Value::Null),
        _ => bounded_json_string(value),
    }
}

fn bounded_json_optional_u64(value: &Value) -> Result<Value, RuntimeClientError> {
    match value {
        Value::Null => Ok(Value::Null),
        _ => Ok(Value::Number(required_number(value)?)),
    }
}

fn required_number(value: &Value) -> Result<serde_json::Number, RuntimeClientError> {
    value
        .as_u64()
        .map(serde_json::Number::from)
        .ok_or(RuntimeClientError::InvalidResponse)
}

fn required_u64(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<u64, RuntimeClientError> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or(RuntimeClientError::InvalidResponse)
}

fn optional_u64(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<(), RuntimeClientError> {
    match object.get(key) {
        Some(Value::Null) | None => Ok(()),
        Some(value) if value.as_u64().is_some() => Ok(()),
        Some(_) => Err(RuntimeClientError::InvalidResponse),
    }
}

fn display_bool(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<bool, RuntimeClientError> {
    object
        .get(key)
        .map(json_bool)
        .ok_or(RuntimeClientError::InvalidResponse)?
}

fn required_bool(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<bool, RuntimeClientError> {
    display_bool(object, key)
}

fn json_bool(value: &Value) -> Result<bool, RuntimeClientError> {
    value.as_bool().ok_or(RuntimeClientError::InvalidResponse)
}

fn display_usize(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<usize, RuntimeClientError> {
    display_usize_or(object, key, 0)
}

fn display_usize_or(
    object: &serde_json::Map<String, Value>,
    key: &str,
    default: usize,
) -> Result<usize, RuntimeClientError> {
    match object.get(key) {
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or(RuntimeClientError::InvalidResponse),
        None => Ok(default),
    }
}

fn display_count(
    object: &serde_json::Map<String, Value>,
    count_key: &str,
    ids_key: &str,
) -> Result<usize, RuntimeClientError> {
    match object.get(count_key) {
        Some(_) => display_usize(object, count_key),
        None => optional_array_field(object, ids_key)
            .map(Vec::len)
            .ok_or(RuntimeClientError::InvalidResponse),
    }
}

fn array_len(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<usize, RuntimeClientError> {
    object
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or(RuntimeClientError::InvalidResponse)
}

fn render_truncation(output: &mut String, label: &str, len: usize, limit: usize) {
    if len > limit {
        output.push_str(&format!("    ... {} more {label}\n", len - limit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn external_validator_requires_success_and_exact_input_receipt() {
        let script = "import sys,json,hashlib; b=sys.stdin.buffer.read(); print(json.dumps({'schema_version':1,'valid':True,'request_sha256':'sha256:'+hashlib.sha256(b).hexdigest()}))";
        let mut validator = ExternalProposalValidator {
            schema_version: 1,
            program: "/usr/bin/python3".into(),
            args: vec!["-c".into(), script.into()],
            context: json!({"policy":"fixture"}),
        };
        assert!(validator
            .validate(&json!({"proposal_id":"p"}), &json!({"run_id":"r"}))
            .is_ok());
        for script in [
            "print('{\"schema_version\":1,\"valid\":true,\"request_sha256\":\"sha256:old\"}')",
            "import sys; sys.stdin.buffer.read(); print('{}')",
            "import sys; sys.stdin.buffer.read(); sys.exit(1)",
            "import sys; sys.stdin.buffer.read(); print('x'*65537)",
        ] {
            validator.args = vec!["-c".into(), script.into()];
            assert!(validator.validate(&json!({}), &json!({})).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_validator_timeout_is_bounded_even_when_it_does_not_read_input() {
        let validator = ExternalProposalValidator {
            schema_version: 1,
            program: "/usr/bin/python3".into(),
            args: vec!["-c".into(), "import time; time.sleep(30)".into()],
            context: Value::Null,
        };
        let start = std::time::Instant::now();
        assert!(matches!(
            validator.validate(&json!({"content":"x".repeat(200_000)}), &json!({})),
            Err(RuntimeClientError::TimedOut)
        ));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn external_validator_precedes_authorization_and_rejects_substituted_proposals() {
        use std::os::unix::fs::PermissionsExt;
        for (valid, substitute_path) in [(false, false), (true, false), (true, true)] {
            let root =
                std::env::temp_dir().join(format!("brownie-review-validator-{}", Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let calls = root.join("calls.jsonl");
            let observed = root.join("validated.json");
            let script = root.join("runtime.py");
            let target = format!("review-validator-{}.txt", Uuid::new_v4());
            let proposal = json!({"proposal": {
                "proposal_id":"proposal_1", "path":if substitute_path {"other.txt"} else {&target},
                "operation":"create_file", "content_preview":"new\n", "content_chars":4,
                "truncated":false, "validation_status":"Valid", "approval_status":"Pending", "diff_redacted":false
            }});
            std::fs::write(&script, format!(
                "#!/usr/bin/python3\nimport sys,json\np=json.loads({})\nfor line in sys.stdin:\n r=json.loads(line)\n with open({},'a') as f: f.write(json.dumps(r)+'\\n')\n out=p if r['method']=='proposal.inspect' else {{'next_action':'apply_authorized_objective_proposal','objective_proposal_authorization_preflight_result':{{'proposal_id':'proposal_1','run_id':'run_1'}}}}\n print(json.dumps({{'jsonrpc':'2.0','id':r['id'],'result':out}}),flush=True)\n",
                serde_json::to_string(&proposal.to_string()).unwrap(), serde_json::to_string(&calls.to_string_lossy()).unwrap()
            )).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut client = RuntimeClient::new(RuntimeClientConfig::with_runtime_path(script));
            client.proposal_validator = Some(ExternalProposalValidator {
                schema_version: 1,
                program: "/usr/bin/python3".into(),
                args: vec!["-c".into(), format!(
                    "import sys,json,hashlib; b=sys.stdin.buffer.read(); open({},'wb').write(b); print(json.dumps({{'schema_version':1,'valid':{},'applied':False,'request_sha256':'sha256:'+hashlib.sha256(b).hexdigest()}}))",
                    serde_json::to_string(&observed.to_string_lossy()).unwrap(), if valid {"True"} else {"False"}
                )],
                context: json!({"bound":"review-fixture"}),
            });
            let mut drive = objective_preflight_drive_fixture();
            drive["objective_proposal_candidate"]["operation"] = json!("create_file");
            drive["objective_proposal_candidate"]["path_fingerprint"] =
                json!(format!("sha256:{:x}", Sha256::digest(target.as_bytes())));
            let result = client.follow_objective_proposal_preflight_route_if_available(drive);
            assert_eq!(result.is_ok(), valid && !substitute_path, "{result:?}");
            let calls = std::fs::read_to_string(&calls).unwrap();
            assert!(calls.contains("proposal.inspect"));
            assert_eq!(
                calls.contains("headless.continue_once"),
                valid && !substitute_path,
                "{calls}"
            );
            assert!(!calls.contains("proposal.apply"));
            if substitute_path {
                assert!(!observed.exists());
            } else {
                let input: Value =
                    serde_json::from_slice(&std::fs::read(&observed).unwrap()).unwrap();
                assert_eq!(input["validation_stage"], "before_authorization");
                assert_eq!(input["apply_params"]["proposal_id"], "proposal_1");
                assert_eq!(input["apply_params"]["run_id"], "run_1");
                assert_eq!(input["apply_params"]["replacement_content"], "new\n");
                assert!(input["apply_params"].get("authorize").is_none());
            }
            assert!(!std::path::Path::new(&target).exists());
            drop(client);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_validator_denial_prevents_the_actual_apply_rpc() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("brownie-validator-rpc-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let target = format!("validator-test-{}.txt", Uuid::new_v4());
        let calls = root.join("calls.jsonl");
        let observed = root.join("validated.json");
        let script = root.join("runtime.py");
        let proposal = json!({"proposal": {
            "proposal_id":"p1", "path":target, "operation":"create_file",
            "content_preview":"new\n", "content_chars":4, "truncated":false,
            "validation_status":"Valid", "approval_status":"Approved", "diff_redacted":false,
            "latest_snapshot":{}, "latest_apply_plan":{"status":"Ready"}
        }});
        std::fs::write(&script, format!(
            "#!/usr/bin/python3\nimport sys,json\np=json.loads({})\nfor line in sys.stdin:\n r=json.loads(line)\n with open({},'a') as f: f.write(json.dumps(r)+'\\n')\n print(json.dumps({{'jsonrpc':'2.0','id':r['id'],'result':p}}),flush=True)\n",
            serde_json::to_string(&proposal.to_string()).unwrap(), serde_json::to_string(&calls.to_string_lossy()).unwrap()
        )).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut client = RuntimeClient::new(RuntimeClientConfig::with_runtime_path(script));
        client.proposal_validator = Some(ExternalProposalValidator {
            schema_version: 1,
            program: "/usr/bin/python3".into(),
            args: vec![
                "-c".into(),
                format!(
                    "import sys; b=sys.stdin.buffer.read(); open({},'wb').write(b); sys.exit(1)",
                    serde_json::to_string(&observed.to_string_lossy()).unwrap()
                ),
            ],
            context: json!({"bound":"fixture"}),
        });
        let result = client.follow_objective_proposal_apply_route_if_available(json!({
            "objective_proposal_authorization_preflight_result":{"proposal_id":"p1","run_id":"r1"}
        }), None);
        assert!(matches!(result, Err(RuntimeClientError::InvalidResponse)));
        let input: Value = serde_json::from_slice(&std::fs::read(&observed).unwrap()).unwrap();
        assert_eq!(input["apply_params"]["proposal_id"], "p1");
        assert_eq!(input["apply_params"]["replacement_content"], "new\n");
        let calls = std::fs::read_to_string(&calls).unwrap();
        assert!(calls.contains("proposal.inspect"));
        assert!(!calls.contains("proposal.apply"));
        assert!(!std::path::Path::new(&target).exists());
        drop(client);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn execution_constraints_are_bound_to_task_start_not_goal_text() {
        let constraints = brownie_protocol::TaskExecutionConstraints {
            write_paths: Some(vec!["notes.txt".into()]),
            max_workspace_reads: Some(0),
            requires_workspace_write_proposal: true,
            ..Default::default()
        };
        let params = cli_run_drive_params("Result", Some(&constraints)).unwrap();
        assert_eq!(params["journey_admission"]["task_start"]["goal"], "Result");
        assert_eq!(
            params["journey_admission"]["task_start"]["execution_constraints"],
            serde_json::to_value(constraints).unwrap()
        );
    }

    #[test]
    fn objective_scope_recognizes_direct_target_only_clause() {
        let objective = "In `scripts/release-local-artifact.mjs` only, restore the export.";

        assert!(objective_scope_allows_proposal_path(
            Some(objective),
            "scripts/release-local-artifact.mjs"
        )
        .unwrap());
        assert!(!objective_scope_allows_proposal_path(Some(objective), "README.md").unwrap());
        assert!(
            !objective_scope_allows_proposal_path(Some(objective), ".brownie/todo.md").unwrap()
        );
    }

    #[test]
    fn delegated_controller_repair_cannot_apply_an_unrelated_workspace_mutation() {
        let objective = "Repair the phase-loop controller. Patch only `phase-loop.sh`; do not modify README, TODO, release metadata, or product functionality.";

        assert!(objective_scope_allows_proposal_path(Some(objective), "phase-loop.sh").unwrap());
        assert!(!objective_scope_allows_proposal_path(Some(objective), "README.md").unwrap());
        assert!(!objective_scope_allows_proposal_path(
            Some(objective),
            "crates/brownie-runtime/src/lib.rs"
        )
        .unwrap());
    }

    #[test]
    fn boundary_names_runtime_authority_without_policy_copy() {
        let client = RuntimeClient::default();
        assert_eq!(client.boundary().authority, RuntimeAuthority::RustRuntime);
        assert_eq!(
            client.boundary().transport,
            RuntimeTransport::JsonRpcHostProcess
        );
    }

    #[test]
    fn rejects_mismatched_runtime_response_id() {
        let error = parse_runtime_status_response(
            r#"{"jsonrpc":"2.0","id":2,"result":{"name":"brownie-runtime","version":"0.1.0","status":"Ready"}}"#,
            &json!(1),
        )
        .unwrap_err();
        assert_eq!(error, RuntimeClientError::InvalidResponse);
    }

    #[test]
    fn accepts_bounded_runtime_status_response() {
        let status = parse_runtime_status_response(
            r#"{"jsonrpc":"2.0","id":1,"result":{"name":"brownie-runtime","version":"0.1.0","status":"Ready"}}"#,
            &json!(1),
        )
        .unwrap();
        assert_eq!(status.name, "brownie-runtime");
        assert_eq!(status.status, brownie_protocol::RuntimeState::Ready);
    }

    #[test]
    fn default_transport_timeouts_separate_read_only_and_objective_execution() {
        let client = RuntimeClient::new(RuntimeClientConfig::with_runtime_path(PathBuf::from(
            "brownie-runtime",
        )));
        assert_eq!(
            client.timeout_for(RuntimeRequestClass::ReadOnly),
            Duration::from_millis(DEFAULT_READ_ONLY_TIMEOUT_MS)
        );
        assert_eq!(
            client.timeout_for(RuntimeRequestClass::ObjectiveExecution),
            Duration::from_millis(DEFAULT_OBJECTIVE_EXECUTION_TIMEOUT_MS)
        );
    }

    #[test]
    fn resume_task_list_uses_objective_execution_timeout_class() {
        assert_eq!(
            resume_task_list_request_class(),
            RuntimeRequestClass::ObjectiveExecution
        );
    }

    #[test]
    fn cli_run_params_are_fixed_headless_drive_without_mode_policy() {
        let params = cli_run_drive_params_with_mode("summarize this repository", None).unwrap();
        assert_eq!(params["authorize"], true);
        assert_eq!(params["expected_start_session_sequence"], 0);
        assert_eq!(params["max_advances"], 3);
        assert_eq!(params["max_steps_per_advance"], 1);
        assert_eq!(params["journey_admission"]["authorize_journey_start"], true);
        assert_eq!(
            params["journey_admission"]["task_start"]["goal"],
            "summarize this repository"
        );
        assert!(params["journey_admission"]["task_start"]
            .get("mode_id")
            .is_none());
        assert!(params["session_id"]
            .as_str()
            .unwrap()
            .starts_with("cli.run."));
        assert_ne!(
            params["session_id"],
            cli_run_drive_params_with_mode("summarize this repository", None).unwrap()
                ["session_id"]
        );
        assert!(params["drive_id"].as_str().unwrap().ends_with(".drive"));
        assert!(params["journey_admission"]["journey_id"]
            .as_str()
            .unwrap()
            .ends_with(".journey"));
    }

    #[test]
    fn cli_run_params_include_configured_mode_hint() {
        let params =
            cli_run_drive_params_with_mode("Hello", Some("provider-runner".to_string())).unwrap();
        assert_eq!(params["journey_admission"]["task_start"]["goal"], "Hello");
        assert_eq!(
            params["journey_admission"]["task_start"]["mode_id"],
            "provider-runner"
        );
    }

    fn objective_preflight_drive_fixture() -> Value {
        json!({
            "status": "task_executed",
            "session_id": "cli.run.abc",
            "drive_id": "cli.run.abc.drive",
            "next_action": "review_and_authorize_objective_proposal",
            "stop_reason": "objective_proposal_candidate_ready",
            "end_session_sequence": 1,
            "post_progress": {
                "progress_fingerprint": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "aggregate_sequence": 7
            },
            "journey": {
                "journey_id": "cli.run.abc.journey",
                "task_id": "task_1",
                "run_id": "run_1",
                "journey_fingerprint": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            },
            "next_route": {
                "kind": "review_and_authorize_objective_proposal",
                "task_id": "task_1",
                "run_id": "run_1",
                "proposal_id": "proposal_1",
                "progress_fingerprint": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "aggregate_sequence": 7,
                "next_action": "review_and_authorize_objective_proposal",
                "reason": "ready"
            },
            "objective_proposal_candidate": {
                "status": "ready_for_review",
                "journey_id": "cli.run.abc.journey",
                "task_id": "task_1",
                "run_id": "run_1",
                "session_id": "cli.run.abc",
                "drive_id": "cli.run.abc.drive",
                "objective_context_fingerprint": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                "selected_context_fingerprint": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                "candidate_count": 1,
                "proposal_id": "proposal_1",
                "source_event_id": "event_1",
                "source_event_kind": "WorkspacePatchProposed",
                "operation": "replace_file",
                "path_fingerprint": "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                "validation_status": "Valid",
                "approval_status": "Pending",
                "candidate_fingerprint": "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                "replayed": false,
                "next_action": "review_and_authorize_objective_proposal"
            }
        })
    }

    #[test]
    fn cli_run_objective_proposal_preflight_params_use_runtime_route_evidence() {
        let drive = objective_preflight_drive_fixture();

        let params = objective_proposal_authorization_preflight_params(&drive)
            .unwrap()
            .expect("preflight params");
        let second = objective_proposal_authorization_preflight_params(&drive)
            .unwrap()
            .expect("stable preflight params");
        assert_eq!(params, second);
        assert_eq!(params["authorize"], true);
        assert_eq!(params["expected_aggregate_sequence"], 7);
        assert_eq!(
            params["expected_progress_fingerprint"],
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert!(params.get("mode_id").is_none());
        assert!(params.get("replacement_content").is_none());
        assert!(params.get("objective_proposal_apply_target").is_none());
        let target = &params["objective_proposal_authorization_preflight_target"];
        assert_eq!(target["authorize_objective_proposal_preflight"], true);
        assert_eq!(target["expected_operation"], "replace_file");
        assert_eq!(target["expected_validation_status"], "Valid");
        assert_eq!(target["expected_approval_status"], "Pending");
        assert_eq!(
            target["expected_candidate_fingerprint"],
            "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
        );
        validate_sha256_fingerprint(
            target["authorization_token_fingerprint"]
                .as_str()
                .expect("token fingerprint"),
        )
        .unwrap();
    }

    #[test]
    fn cli_run_objective_proposal_apply_params_use_runtime_preflight_and_inspect_evidence() {
        let authorized: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.abc",
                "drive_id":"cli.run.abc.drive",
                "next_action":"apply_authorized_objective_proposal",
                "stop_reason":"objective_proposal_authorization_preflight_ready",
                "end_session_sequence":1,
                "objective_continue_decision_id":"headless_decision_1",
                "objective_continue_continuation_id":"cli.obj.auth",
                "objective_continue_post_progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "objective_continue_post_aggregate_sequence":8,
                "journey":{"journey_id":"cli.run.abc.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"apply_authorized_objective_proposal_explicitly","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_1","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"apply_authorized_objective_proposal","reason":"ready"},
                "objective_proposal_authorization_preflight_result":{
                    "status":"authorized_preflight_ready",
                    "journey_id":"cli.run.abc.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.abc",
                    "source_drive_id":"cli.run.abc.drive",
                    "proposal_id":"proposal_1",
                    "source_event_id":"event_1",
                    "source_event_kind":"WorkspacePatchProposed",
                    "operation":"replace_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "objective_context_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "selected_context_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "candidate_fingerprint":"sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "authorization_token_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "validation_status":"Valid",
                    "approval_status":"Approved",
                    "preflight_snapshot":{"proposal_id":"proposal_1","snapshot_id":"snapshot_1","path":"README.md","canonical_path_hash":"sha256:2222222222222222222222222222222222222222222222222222222222222222","file_exists":true,"file_kind":"regular_file","file_size_bytes":15,"file_modified_unix_ms":1,"file_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","captured_at":"2026-08-27T00:00:00Z","stale":false,"stale_reason":null},
                    "apply_plan":{"proposal_id":"proposal_1","plan_id":"plan_1","status":"Ready","checklist":[]},
                    "authorization_preflight_fingerprint":"sha256:4444444444444444444444444444444444444444444444444444444444444444",
                    "replayed":false,
                    "next_action":"apply_authorized_objective_proposal"
                }
            }"#,
        )
        .unwrap();
        let proposal: Value = serde_json::from_str(
            r#"{
                "proposal":{
                    "proposal_id":"proposal_1",
                    "path":"README.md",
                    "operation":"replace_file",
                    "content_preview":"new README content\n",
                    "content_chars":19,
                    "truncated":false,
                    "validation_status":"Valid",
                    "validation_reason":null,
                    "diff_preview":"--- README.md",
                    "diff_truncated":false,
                    "diff_redacted":false,
                    "approval_status":"Approved",
                    "approval_reason":null,
                    "approval_reason_redacted":false,
                    "approved_at":"2026-08-27T00:00:00Z",
                    "rejected_at":null,
                    "latest_apply_plan":null,
                    "latest_snapshot":null
                }
            }"#,
        )
        .unwrap();

        let inspect_params = objective_proposal_inspect_params(&authorized)
            .unwrap()
            .expect("inspect params");
        assert_eq!(inspect_params["run_id"], "run_1");
        assert_eq!(inspect_params["proposal_id"], "proposal_1");

        let params =
            objective_proposal_apply_params_with_patch_material(&authorized, &proposal, None, None)
                .unwrap()
                .into_apply_params()
                .expect("apply params");
        let second =
            objective_proposal_apply_params_with_patch_material(&authorized, &proposal, None, None)
                .unwrap()
                .into_apply_params()
                .expect("stable apply params");
        assert_eq!(params, second);
        assert_eq!(params["authorize"], true);
        assert!(params.get("mode_id").is_none());
        assert!(params.get("objective_proposal_apply_target").is_none());
        assert_eq!(params["run_id"], "run_1");
        assert_eq!(params["proposal_id"], "proposal_1");
        assert_eq!(
            params["expected_target_sha256"],
            "sha256:3333333333333333333333333333333333333333333333333333333333333333"
        );
        assert_eq!(params["replacement_content"], "new README content\n");
    }

    #[test]
    fn cli_run_objective_proposal_apply_params_support_create_file() {
        let authorized: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.create",
                "drive_id":"cli.run.create.drive",
                "next_action":"apply_authorized_objective_proposal",
                "stop_reason":"objective_proposal_authorization_preflight_ready",
                "end_session_sequence":1,
                "objective_continue_decision_id":"headless_decision_1",
                "objective_continue_continuation_id":"cli.obj.auth",
                "objective_continue_post_progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "objective_continue_post_aggregate_sequence":8,
                "journey":{"journey_id":"cli.run.create.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"apply_authorized_objective_proposal_explicitly","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_create","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"apply_authorized_objective_proposal","reason":"ready"},
                "objective_proposal_authorization_preflight_result":{
                    "status":"authorized_preflight_ready",
                    "journey_id":"cli.run.create.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.create",
                    "source_drive_id":"cli.run.create.drive",
                    "proposal_id":"proposal_create",
                    "source_event_id":"event_1",
                    "source_event_kind":"WorkspacePatchProposed",
                    "operation":"create_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "objective_context_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "selected_context_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "candidate_fingerprint":"sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "authorization_token_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "validation_status":"Valid",
                    "approval_status":"Approved",
                    "preflight_snapshot":{"proposal_id":"proposal_create","snapshot_id":"snapshot_1","path":"notes/new.md","canonical_path_hash":"sha256:2222222222222222222222222222222222222222222222222222222222222222","file_exists":false,"file_kind":"absent","file_size_bytes":0,"file_modified_unix_ms":null,"file_sha256":null,"captured_at":"2026-08-27T00:00:00Z","stale":false,"stale_reason":null},
                    "apply_plan":{"proposal_id":"proposal_create","plan_id":"plan_1","status":"Ready","checklist":[]},
                    "authorization_preflight_fingerprint":"sha256:4444444444444444444444444444444444444444444444444444444444444444",
                    "replayed":false,
                    "next_action":"apply_authorized_objective_proposal"
                }
            }"#,
        )
        .unwrap();
        let proposal: Value = serde_json::from_str(
            r#"{
                "proposal":{
                    "proposal_id":"proposal_create",
                    "path":"notes/new.md",
                    "operation":"create_file",
                    "content_preview":"created content\n",
                    "content_chars":16,
                    "truncated":false,
                    "validation_status":"Valid",
                    "validation_reason":null,
                    "diff_preview":"--- a/notes/new.md\n+++ b/notes/new.md",
                    "diff_truncated":false,
                    "diff_redacted":false,
                    "approval_status":"Approved",
                    "approval_reason":null,
                    "approval_reason_redacted":false,
                    "approved_at":"2026-08-27T00:00:00Z",
                    "rejected_at":null,
                    "latest_apply_plan":null,
                    "latest_snapshot":null
                }
            }"#,
        )
        .unwrap();

        let params =
            objective_proposal_apply_params_with_patch_material(&authorized, &proposal, None, None)
                .unwrap()
                .into_apply_params()
                .expect("create apply params");
        assert_eq!(params["authorize"], true);
        assert_eq!(params["run_id"], "run_1");
        assert_eq!(params["proposal_id"], "proposal_create");
        assert_eq!(params["expected_target_absent"], true);
        assert_eq!(params["replacement_content"], "created content\n");
        assert!(params.get("expected_target_sha256").is_none());

        // Exercise the actual apply preparation with the new private short preview.
        let mut shortened = proposal.clone();
        shortened["proposal"]["content_preview"] = json!("created content");
        shortened["proposal"]["truncated"] = json!(true);
        shortened["proposal"]["diff_preview"] = json!(format!(
            "# proposed_content_sha256: sha256:{:x}\n--- a/notes/new.md\n+++ b/notes/new.md",
            Sha256::digest(b"created content\n")
        ));
        let events = json!({"run_id":"run_1","events":[{"kind":"WorkspacePatchProposed",
            "payload":{"proposal_id":"proposal_create","path":"notes/new.md","operation":"create_file","replacement_content":"created content\n"}}]});
        let recovered = objective_proposal_apply_params_with_patch_material(
            &authorized,
            &shortened,
            Some(&events),
            None,
        )
        .unwrap()
        .into_apply_params()
        .unwrap();
        assert_eq!(recovered["replacement_content"], "created content\n");
        assert_eq!(recovered["expected_target_absent"], true);
        assert!(objective_proposal_apply_params_with_patch_material(
            &authorized,
            &shortened,
            None,
            None
        )
        .unwrap()
        .into_apply_params()
        .is_none());
        let mut wrong_run = events.clone();
        wrong_run["run_id"] = json!("other_run");
        assert!(objective_proposal_apply_params_with_patch_material(
            &authorized,
            &shortened,
            Some(&wrong_run),
            None
        )
        .unwrap()
        .into_apply_params()
        .is_none());
        assert!(objective_proposal_apply_params_with_patch_material(
            &authorized,
            &shortened,
            Some(&events),
            Some("Create only `other.txt`.")
        )
        .unwrap()
        .into_apply_params()
        .is_none());

        let scoped_params = objective_proposal_apply_params_with_patch_material(
            &authorized,
            &proposal,
            None,
            Some("Create only `./notes/new.md` and do not read or modify other files."),
        )
        .unwrap()
        .into_apply_params()
        .expect("scoped create apply params");
        assert_eq!(scoped_params["proposal_id"], "proposal_create");

        let skipped = objective_proposal_apply_params_with_patch_material(
            &authorized,
            &proposal,
            None,
            Some("Create only `.brownie/release-evidence/pr435-hygiene-evidence.json`."),
        )
        .unwrap();
        assert!(skipped.into_apply_params().is_none());
    }

    #[test]
    fn cli_run_validates_direct_create_file_apply_result() {
        let apply_result = json!({
            "proposal": {
                "proposal_id": "proposal_create",
                "path": "notes/new.md",
                "operation": "create_file"
            },
            "apply_result": {
                "proposal_id": "proposal_create",
                "apply_id": "apply_create",
                "apply_status": "Applied",
                "apply_reason": "created",
                "authorization_id": "auth_create",
                "authorization_consumed": true,
                "applied": true,
                "operation": "create_file",
                "atomic_replacement_completed": false,
                "atomic_create_completed": true,
                "atomic_delete_completed": false,
                "path": "notes/new.md",
                "expected_target_sha256": null,
                "expected_target_absent": true,
                "pre_write_target_sha256": null,
                "pre_write_target_exists": false,
                "post_write_sha256": "sha256:6666666666666666666666666666666666666666666666666666666666666666",
                "post_delete_target_exists": null,
                "content_chars": 12,
                "content_bytes": 12,
                "checked_at": "2026-08-27T00:00:00Z",
                "applied_at": "2026-08-27T00:00:00Z",
                "temp_file_cleaned": true,
                "check_count": 1,
                "failed_checks": [],
                "blocked_checks": [],
                "checklist": []
            }
        });

        validate_direct_proposal_apply_result(&apply_result).expect("valid create apply");
    }

    #[test]
    fn direct_proposal_apply_reports_expired_authorization_without_collapsing_it_to_invalid_response(
    ) {
        let apply_result = json!({
            "apply_result": {
                "operation": "create_file",
                "apply_status": "Denied",
                "applied": false,
                "authorization_consumed": false,
                "failed_checks": ["approval_not_expired"]
            }
        });

        assert_eq!(
            validate_direct_proposal_apply_result(&apply_result),
            Err(RuntimeClientError::ProposalApplyAuthorizationExpired)
        );
    }

    #[test]
    fn direct_proposal_apply_classifies_prewrite_rejection_for_targeted_repair() {
        let apply_result = json!({
            "apply_result": {
                "operation": "patch_file",
                "path": "package.json",
                "apply_status": "Denied",
                "apply_reason": "Structured content preflight rejected `package.json` because the candidate JSON is not parseable.",
                "applied": false,
                "authorization_consumed": false,
                "failed_checks": ["structured_content_parseable"],
                "blocked_checks": []
            }
        });

        assert_eq!(
            classify_direct_proposal_apply_result(&apply_result),
            Ok(DirectProposalApplyOutcome::Rejected)
        );
        assert_eq!(
            validate_direct_proposal_apply_result(&apply_result),
            Err(RuntimeClientError::InvalidResponse)
        );
    }

    #[test]
    fn direct_proposal_apply_projects_a_bounded_long_rejection_reason() {
        let path = format!("fixtures/{}/package.json", "nested/".repeat(22));
        let reason = format!(
            "Structured content preflight rejected `{path}` because the candidate JSON is not parseable: {}",
            "trailing-content ".repeat(24).trim_end()
        );
        assert!(reason.chars().count() > MAX_TEXT_FIELD_CHARS);
        assert!(reason.chars().count() <= MAX_APPLY_REJECTION_REASON_CHARS);
        let apply_result = json!({
            "apply_result": {
                "operation": "patch_file",
                "path": path,
                "apply_status": "Denied",
                "apply_reason": reason,
                "applied": false,
                "authorization_consumed": false,
                "failed_checks": ["structured_content_parseable"],
                "blocked_checks": []
            }
        });

        assert_eq!(
            classify_direct_proposal_apply_result(&apply_result),
            Ok(DirectProposalApplyOutcome::Rejected)
        );
        let result = merge_direct_proposal_apply_result(
            json!({
                "status": "task_executed",
                "session_id": "cli.run.long-rejection",
                "drive_id": "cli.run.long-rejection.drive",
                "next_action": "apply_authorized_objective_proposal",
                "stop_reason": "objective_proposal_authorization_preflight_ready"
            }),
            apply_result,
            DirectProposalApplyOutcome::Rejected,
        )
        .expect("long bounded rejection remains a control result");
        let payload = cli_run_payload(&result).expect("controller projection");

        assert_eq!(payload["objective_apply_apply_reason"], reason);
        assert_eq!(payload["controller_action"], "stop");
        assert!(payload.get("next_invocation").is_none());
    }

    #[test]
    fn direct_proposal_apply_normalizes_flat_expired_authorization_result() {
        let apply_result = json!({
            "operation": "create_file",
            "apply_status": "Denied",
            "applied": false,
            "authorization_consumed": false,
            "failed_checks": ["approval_not_expired"]
        });

        let canonical = canonicalize_direct_proposal_apply_result(apply_result)
            .expect("flat apply result is canonicalized");
        assert!(canonical["apply_result"].is_object());
        assert_eq!(
            validate_direct_proposal_apply_result(&canonical),
            Err(RuntimeClientError::ProposalApplyAuthorizationExpired)
        );
    }

    #[test]
    fn direct_proposal_apply_normalizes_flat_applied_result() {
        let apply_result = json!({
            "operation": "create_file",
            "apply_status": "Applied",
            "applied": true,
            "authorization_consumed": true,
            "failed_checks": [],
            "post_write_sha256": "sha256:6666666666666666666666666666666666666666666666666666666666666666"
        });

        let canonical = canonicalize_direct_proposal_apply_result(apply_result)
            .expect("flat apply result is canonicalized");
        validate_direct_proposal_apply_result(&canonical).expect("valid flat apply result");
    }

    #[test]
    fn direct_proposal_apply_rejects_flat_result_without_required_outcome_fields() {
        let apply_result = json!({
            "operation": "create_file",
            "apply_status": "Denied",
            "applied": false,
            "authorization_consumed": false
        });

        assert_eq!(
            canonicalize_direct_proposal_apply_result(apply_result),
            Err(RuntimeClientError::InvalidResponse)
        );
    }

    #[test]
    fn cli_run_projects_prewrite_rejection_for_controller_repair() {
        let apply_result = json!({
            "apply_result": {
                "operation": "patch_file",
                "path": "package.json",
                "apply_status": "Denied",
                "apply_reason": "Structured content preflight rejected `package.json` because the candidate JSON is not parseable.",
                "applied": false,
                "authorization_consumed": false,
                "failed_checks": ["structured_content_parseable"],
                "blocked_checks": []
            }
        });
        let result = merge_direct_proposal_apply_result(
            json!({
                "status": "task_executed",
                "session_id": "cli.run.rejected",
                "drive_id": "cli.run.rejected.drive",
                "next_action": "apply_authorized_objective_proposal",
                "stop_reason": "objective_proposal_authorization_preflight_ready",
                "execution_outcome": {
                    "schema_version": 1,
                    "outcome_scope": "objective",
                    "class": "continuation_required",
                    "status": "continuation_required",
                    "controller_action": "resume",
                    "continuation_required": true,
                    "completed": false,
                    "blocked": false,
                    "retryable": true,
                    "terminal_failure": false,
                    "stop_reason": "budget_exhausted",
                    "next_invocation": {"command": "resume", "arguments": []}
                }
            }),
            apply_result,
            DirectProposalApplyOutcome::Rejected,
        )
        .expect("rejection is an acknowledged control result");

        assert!(result.get("execution_outcome").is_none());
        let payload = cli_run_payload(&result).expect("controller projection");
        assert_eq!(payload["status"], "objective_proposal_apply_rejected");
        assert_eq!(payload["objective_apply_path"], "package.json");
        assert_eq!(
            payload["objective_apply_failed_checks"],
            json!(["structured_content_parseable"])
        );
        assert_eq!(payload["objective_apply_authorization_consumed"], false);
        assert_eq!(payload["controller_action"], "stop");
        assert_eq!(payload["stop_class"], "repair_required");
        assert_eq!(payload["continuation_required"], false);
        assert_eq!(payload["retryable"], true);
        assert!(payload.get("next_invocation").is_none());
        assert!(payload["automation"]["next_invocation"].is_null());
    }

    #[test]
    fn cli_run_objective_proposal_apply_params_restore_patch_file_material_from_run_events() {
        let patch_old_text = "# PHASE_LOOP_PR_DRAFT=0";
        let patch_new_text =
            "# PHASE_LOOP_PR_DRAFT=0\n# PHASE_LOOP_OPERATIONAL_PR_TEST=verified-by-brownie";
        let hunk_fingerprint = patch_hunk_fingerprint_cli(patch_old_text, patch_new_text);
        let content_chars = patch_old_text.chars().count() + patch_new_text.chars().count();
        let authorized: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.patch",
                "drive_id":"cli.run.patch.drive",
                "next_action":"apply_authorized_objective_proposal",
                "stop_reason":"objective_proposal_authorization_preflight_ready",
                "end_session_sequence":1,
                "objective_continue_decision_id":"headless_decision_1",
                "objective_continue_continuation_id":"cli.obj.auth",
                "objective_continue_post_progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "objective_continue_post_aggregate_sequence":8,
                "journey":{"journey_id":"cli.run.patch.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"apply_authorized_objective_proposal_explicitly","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_1","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"apply_authorized_objective_proposal","reason":"ready"},
                "objective_proposal_authorization_preflight_result":{
                    "status":"authorized_preflight_ready",
                    "journey_id":"cli.run.patch.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.patch",
                    "source_drive_id":"cli.run.patch.drive",
                    "proposal_id":"proposal_1",
                    "source_event_id":"event_1",
                    "source_event_kind":"WorkspacePatchProposed",
                    "operation":"patch_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "objective_context_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "selected_context_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "candidate_fingerprint":"sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "authorization_token_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "validation_status":"Valid",
                    "approval_status":"Approved",
                    "preflight_snapshot":{"proposal_id":"proposal_1","snapshot_id":"snapshot_1","path":"phase-loop.env.example","canonical_path_hash":"sha256:2222222222222222222222222222222222222222222222222222222222222222","file_exists":true,"file_kind":"regular_file","file_size_bytes":15,"file_modified_unix_ms":1,"file_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","captured_at":"2026-08-27T00:00:00Z","stale":false,"stale_reason":null},
                    "apply_plan":{"proposal_id":"proposal_1","plan_id":"plan_1","status":"Ready","checklist":[]},
                    "authorization_preflight_fingerprint":"sha256:4444444444444444444444444444444444444444444444444444444444444444",
                    "replayed":false,
                    "next_action":"apply_authorized_objective_proposal"
                }
            }"#,
        )
        .unwrap();
        let proposal = json!({
            "proposal": {
                "proposal_id": "proposal_1",
                "path": "phase-loop.env.example",
                "operation": "patch_file",
                "content_preview": "[patch_file single_hunk old_chars=23 new_chars=76]",
                "content_chars": content_chars,
                "truncated": false,
                "validation_status": "Valid",
                "validation_reason": null,
                "diff_preview": "--- a/phase-loop.env.example\n+++ b/phase-loop.env.example\n@@ patch_file single_hunk old_chars=23 new_chars=76 @@\n[patch hunk elided]\n",
                "diff_truncated": false,
                "diff_redacted": false,
                "hunk_count": 1,
                "hunk_fingerprint": hunk_fingerprint,
                "approval_status": "Approved",
                "approval_reason": null,
                "approval_reason_redacted": false,
                "approved_at": "2026-08-27T00:00:00Z",
                "rejected_at": null,
                "latest_apply_plan": null,
                "latest_snapshot": null
            }
        });
        let run_events = json!({
            "run_id": "run_1",
            "events": [{
                "event_id": "event_llm",
                "task_id": "task_1",
                "run_id": "run_1",
                "kind": "LlmResponseReceived",
                "timestamp": "2026-08-27T00:00:00Z",
                "payload": {
                    "provider": "OpenAiCompatible",
                    "response_preview_chars": 2000,
                    "content_preview": format!(
                        "```brownie-tool-intent\n{{\"tool_requests\":[{{\"tool_id\":\"workspace.write\",\"reason\":\"Patch target.\",\"input\":{{\"path\":\"phase-loop.env.example\",\"operation\":\"patch_file\",\"old_text\":{},\"new_text\":{}}}}}]}}\n```",
                        serde_json::to_string(patch_old_text).unwrap(),
                        serde_json::to_string(patch_new_text).unwrap()
                    )
                }
            }]
        });

        let params = objective_proposal_apply_params_with_patch_material(
            &authorized,
            &proposal,
            Some(&run_events),
            None,
        )
        .unwrap()
        .into_apply_params()
        .expect("apply params");
        assert_eq!(params["authorize"], true);
        assert_eq!(params["run_id"], "run_1");
        assert_eq!(params["proposal_id"], "proposal_1");
        assert_eq!(params["patch_old_text"], patch_old_text);
        assert_eq!(params["patch_new_text"], patch_new_text);
        assert!(params.get("replacement_content").is_none());

        let occurrence_old_text = "- [ ] duplicate: task\n  body\n";
        let occurrence_hunks = vec![(occurrence_old_text.to_string(), String::new(), Some(2))];
        let occurrence_fingerprint = patch_hunks_fingerprint_cli(&occurrence_hunks);
        let occurrence_chars = patch_material_content_chars(&occurrence_hunks);
        let occurrence_proposal = json!({
            "proposal": {
                "proposal_id": "proposal_1",
                "path": "phase-loop.env.example",
                "operation": "patch_file",
                "content_preview": "[patch_file single_hunk old_chars=29 new_chars=0]",
                "content_chars": occurrence_chars,
                "truncated": false,
                "validation_status": "Valid",
                "validation_reason": null,
                "diff_preview": "--- a/phase-loop.env.example\n+++ b/phase-loop.env.example\n@@ patch_file single_hunk old_chars=29 new_chars=0 @@\n[patch hunk elided]\n",
                "diff_truncated": false,
                "diff_redacted": false,
                "hunk_count": 1,
                "hunk_fingerprint": occurrence_fingerprint,
                "approval_status": "Approved",
                "approval_reason": null,
                "approval_reason_redacted": false,
                "approved_at": "2026-08-27T00:00:00Z",
                "rejected_at": null,
                "latest_apply_plan": null,
                "latest_snapshot": null
            }
        });
        let occurrence_run_events = json!({
            "run_id": "run_1",
            "events": [{
                "event_id": "event_proposal",
                "task_id": "task_1",
                "run_id": "run_1",
                "kind": "WorkspacePatchProposed",
                "timestamp": "2026-08-27T00:00:00Z",
                "payload": {
                    "proposal_id": "proposal_1",
                    "tool_id": "workspace.write",
                    "path": "phase-loop.env.example",
                    "operation": "patch_file",
                    "content_preview": "[patch_file single_hunk old_chars=29 new_chars=0]",
                    "content_chars": occurrence_chars,
                    "truncated": false,
                    "validation_status": "Valid",
                    "validation_reason": null,
                    "diff_preview": "--- a/phase-loop.env.example\n+++ b/phase-loop.env.example\n@@ patch_file single_hunk old_chars=29 new_chars=0 @@\n[patch hunk elided]\n",
                    "diff_truncated": false,
                    "diff_redacted": false,
                    "hunk_count": 1,
                    "hunk_fingerprint": occurrence_fingerprint,
                    "patch_hunks": [{
                        "old_text": occurrence_old_text,
                        "new_text": "",
                        "occurrence": 2
                    }]
                }
            }]
        });
        let occurrence_params = objective_proposal_apply_params_with_patch_material(
            &authorized,
            &occurrence_proposal,
            Some(&occurrence_run_events),
            None,
        )
        .unwrap()
        .into_apply_params()
        .expect("occurrence apply params");
        assert_eq!(
            occurrence_params["patch_hunks"][0]["old_text"],
            occurrence_old_text
        );
        assert_eq!(occurrence_params["patch_hunks"][0]["new_text"], "");
        assert_eq!(occurrence_params["patch_hunks"][0]["occurrence"], 2);
        assert!(occurrence_params.get("patch_old_text").is_none());

        let mut mismatched = proposal.clone();
        mismatched["proposal"]["hunk_fingerprint"] = json!(format!("sha256:{}", "9".repeat(64)));
        assert!(objective_proposal_apply_params_with_patch_material(
            &authorized,
            &mismatched,
            Some(&run_events),
            None,
        )
        .is_err());
    }

    #[test]
    fn cli_run_objective_apply_verification_params_use_runtime_apply_evidence() {
        let applied: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.abc",
                "drive_id":"cli.run.abc.drive",
                "next_action":"verify_objective_apply",
                "stop_reason":"objective_proposal_apply_ready_for_verification",
                "objective_continue_decision_id":"headless_decision_apply",
                "objective_continue_continuation_id":"cli.obj.apply",
                "journey":{"journey_id":"cli.run.abc.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"verify_objective_apply_explicitly","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_1","apply_id":"apply_1","apply_fingerprint":"sha256:5555555555555555555555555555555555555555555555555555555555555555","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":9,"next_action":"verify_objective_apply","reason":"ready"},
                "objective_proposal_authorization_preflight_result":{
                    "status":"authorized_preflight_ready",
                    "journey_id":"cli.run.abc.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.abc",
                    "source_drive_id":"cli.run.abc.drive",
                    "proposal_id":"proposal_1",
                    "source_event_id":"event_1",
                    "source_event_kind":"WorkspacePatchProposed",
                    "operation":"replace_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "objective_context_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "selected_context_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "candidate_fingerprint":"sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "authorization_token_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "validation_status":"Valid",
                    "approval_status":"Approved",
                    "preflight_snapshot":{"proposal_id":"proposal_1","snapshot_id":"snapshot_1","path":"README.md","canonical_path_hash":"sha256:2222222222222222222222222222222222222222222222222222222222222222","file_exists":true,"file_kind":"regular_file","file_size_bytes":15,"file_modified_unix_ms":1,"file_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","captured_at":"2026-08-27T00:00:00Z","stale":false,"stale_reason":null},
                    "apply_plan":{"proposal_id":"proposal_1","plan_id":"plan_1","status":"Ready","checklist":[]},
                    "authorization_preflight_fingerprint":"sha256:4444444444444444444444444444444444444444444444444444444444444444",
                    "replayed":false,
                    "next_action":"apply_authorized_objective_proposal"
                },
                "proposal_apply_result":{
                    "proposal":{"proposal_id":"proposal_1","path":"README.md","operation":"replace_file","content_preview":"new README content","content_chars":18,"truncated":false,"validation_status":"Valid","validation_reason":null,"diff_preview":"--- README.md","diff_truncated":false,"diff_redacted":false,"approval_status":"Approved","approval_reason":null,"approval_reason_redacted":false,"approved_at":"2026-08-27T00:00:00Z","rejected_at":null,"latest_apply_plan":null,"latest_snapshot":null},
                    "apply_result":{"proposal_id":"proposal_1","apply_id":"apply_1","apply_status":"Applied","apply_reason":"applied","authorization_id":"auth_1","authorization_consumed":true,"applied":true,"operation":"replace_file","atomic_replacement_completed":true,"atomic_create_completed":false,"atomic_delete_completed":false,"path":"README.md","expected_target_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","expected_target_absent":null,"pre_write_target_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","pre_write_target_exists":true,"post_write_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666","post_delete_target_exists":null,"content_chars":18,"content_bytes":18,"checked_at":"2026-08-27T00:00:00Z","applied_at":"2026-08-27T00:00:00Z","temp_file_cleaned":true,"check_count":1,"failed_checks":[],"blocked_checks":[],"checklist":[]}
                }
            }"#,
        )
        .unwrap();

        let params = objective_apply_verification_params(&applied)
            .unwrap()
            .expect("verification params");
        let second = objective_apply_verification_params(&applied)
            .unwrap()
            .expect("stable verification params");
        assert_eq!(params, second);
        assert_eq!(params["authorize"], true);
        assert!(params.get("mode_id").is_none());
        assert!(params.get("replacement_content").is_none());
        assert_eq!(params["expected_aggregate_sequence"], 9);
        let target = &params["objective_apply_verification_target"];
        assert_eq!(target["authorize_objective_apply_verification"], true);
        assert_eq!(target["objective_apply_continuation_id"], "cli.obj.apply");
        assert_eq!(
            target["expected_objective_apply_decision_id"],
            "headless_decision_apply"
        );
        assert_eq!(target["expected_operation"], "replace_file");
        assert_eq!(target["expected_apply_status"], "Applied");
        assert_eq!(target["expected_authorization_consumed"], true);
        assert_eq!(
            target["expected_apply_fingerprint"],
            "sha256:5555555555555555555555555555555555555555555555555555555555555555"
        );
        assert_eq!(
            target["expected_post_write_sha256"],
            "sha256:6666666666666666666666666666666666666666666666666666666666666666"
        );
    }

    #[test]
    fn cli_run_objective_completion_acceptance_params_use_runtime_verification_evidence() {
        let verified: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.abc",
                "drive_id":"cli.run.abc.drive",
                "next_action":"accept_objective_completion",
                "stop_reason":"objective_apply_verified",
                "objective_continue_decision_id":"headless_decision_verify",
                "objective_continue_continuation_id":"cli.obj.verify",
                "journey":{"journey_id":"cli.run.abc.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"accept_objective_completion_explicitly","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_1","apply_id":"apply_1","apply_fingerprint":"sha256:5555555555555555555555555555555555555555555555555555555555555555","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":10,"next_action":"accept_objective_completion","reason":"ready"},
                "objective_proposal_authorization_preflight_result":{
                    "status":"authorized_preflight_ready",
                    "journey_id":"cli.run.abc.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.abc",
                    "source_drive_id":"cli.run.abc.drive",
                    "proposal_id":"proposal_1",
                    "source_event_id":"event_1",
                    "source_event_kind":"WorkspacePatchProposed",
                    "operation":"replace_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "objective_context_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "selected_context_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "candidate_fingerprint":"sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "authorization_token_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111",
                    "validation_status":"Valid",
                    "approval_status":"Approved",
                    "preflight_snapshot":{"proposal_id":"proposal_1","snapshot_id":"snapshot_1","path":"README.md","canonical_path_hash":"sha256:2222222222222222222222222222222222222222222222222222222222222222","file_exists":true,"file_kind":"regular_file","file_size_bytes":15,"file_modified_unix_ms":1,"file_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","captured_at":"2026-08-27T00:00:00Z","stale":false,"stale_reason":null},
                    "apply_plan":{"proposal_id":"proposal_1","plan_id":"plan_1","status":"Ready","checklist":[]},
                    "authorization_preflight_fingerprint":"sha256:4444444444444444444444444444444444444444444444444444444444444444",
                    "replayed":false,
                    "next_action":"apply_authorized_objective_proposal"
                },
                "proposal_apply_result":{
                    "proposal":{"proposal_id":"proposal_1","path":"README.md","operation":"replace_file","content_preview":"new README content","content_chars":18,"truncated":false,"validation_status":"Valid","validation_reason":null,"diff_preview":"--- README.md","diff_truncated":false,"diff_redacted":false,"approval_status":"Approved","approval_reason":null,"approval_reason_redacted":false,"approved_at":"2026-08-27T00:00:00Z","rejected_at":null,"latest_apply_plan":null,"latest_snapshot":null},
                    "apply_result":{"proposal_id":"proposal_1","apply_id":"apply_1","apply_status":"Applied","apply_reason":"applied","authorization_id":"auth_1","authorization_consumed":true,"applied":true,"operation":"replace_file","atomic_replacement_completed":true,"atomic_create_completed":false,"atomic_delete_completed":false,"path":"README.md","expected_target_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","expected_target_absent":null,"pre_write_target_sha256":"sha256:3333333333333333333333333333333333333333333333333333333333333333","pre_write_target_exists":true,"post_write_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666","post_delete_target_exists":null,"content_chars":18,"content_bytes":18,"checked_at":"2026-08-27T00:00:00Z","applied_at":"2026-08-27T00:00:00Z","temp_file_cleaned":true,"check_count":1,"failed_checks":[],"blocked_checks":[],"checklist":[]}
                },
                "objective_apply_verification_result":{
                    "verification_status":"verified",
                    "journey_id":"cli.run.abc.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.abc",
                    "source_drive_id":"cli.run.abc.drive",
                    "proposal_id":"proposal_1",
                    "apply_id":"apply_1",
                    "operation":"replace_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "apply_fingerprint":"sha256:5555555555555555555555555555555555555555555555555555555555555555",
                    "expected_post_write_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666",
                    "current_target_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666",
                    "verification_fingerprint":"sha256:7777777777777777777777777777777777777777777777777777777777777777",
                    "route_kind":"accept_objective_completion_explicitly",
                    "replayed":false,
                    "next_action":"accept_objective_completion"
                }
            }"#,
        )
        .unwrap();

        let params = objective_completion_acceptance_params(&verified)
            .unwrap()
            .expect("completion acceptance params");
        let second = objective_completion_acceptance_params(&verified)
            .unwrap()
            .expect("stable completion acceptance params");
        assert_eq!(params, second);
        assert_eq!(params["authorize"], true);
        assert!(params.get("mode_id").is_none());
        assert!(params.get("replacement_content").is_none());
        assert_eq!(params["expected_aggregate_sequence"], 10);
        let target = &params["objective_completion_acceptance_target"];
        assert_eq!(target["authorize_objective_completion_acceptance"], true);
        assert_eq!(
            target["objective_apply_verification_continuation_id"],
            "cli.obj.verify"
        );
        assert_eq!(
            target["expected_objective_apply_verification_decision_id"],
            "headless_decision_verify"
        );
        assert_eq!(target["expected_operation"], "replace_file");
        assert_eq!(target["expected_apply_status"], "Applied");
        assert_eq!(target["expected_authorization_consumed"], true);
        assert_eq!(target["expected_verification_status"], "verified");
        assert_eq!(
            target["expected_verification_route_kind"],
            "accept_objective_completion_explicitly"
        );
        assert_eq!(
            target["expected_verification_fingerprint"],
            "sha256:7777777777777777777777777777777777777777777777777777777777777777"
        );
    }

    #[test]
    fn cli_run_objective_completion_close_params_use_runtime_acceptance_evidence() {
        let accepted: Value = serde_json::from_str(
            r#"{
                "status":"task_executed",
                "session_id":"cli.run.abc",
                "drive_id":"cli.run.abc.drive",
                "next_action":"close_headless_run",
                "stop_reason":"objective_completion_accepted",
                "end_session_sequence":1,
                "objective_continue_decision_id":"headless_decision_complete",
                "objective_continue_continuation_id":"cli.obj.complete",
                "journey":{"journey_id":"cli.run.abc.journey","task_id":"task_1","run_id":"run_1","journey_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "next_route":{"kind":"refresh_progress_overview","task_id":"task_1","run_id":"run_1","proposal_id":"proposal_1","apply_id":"apply_1","apply_fingerprint":"sha256:5555555555555555555555555555555555555555555555555555555555555555","progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":11,"next_action":"close_headless_run","reason":"ready"},
                "objective_completion_acceptance_result":{
                    "acceptance_status":"accepted",
                    "journey_id":"cli.run.abc.journey",
                    "task_id":"task_1",
                    "run_id":"run_1",
                    "session_id":"cli.run.abc",
                    "source_drive_id":"cli.run.abc.drive",
                    "proposal_id":"proposal_1",
                    "apply_id":"apply_1",
                    "operation":"replace_file",
                    "path_fingerprint":"sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "apply_fingerprint":"sha256:5555555555555555555555555555555555555555555555555555555555555555",
                    "expected_post_write_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666",
                    "current_target_sha256":"sha256:6666666666666666666666666666666666666666666666666666666666666666",
                    "verification_status":"verified",
                    "verification_fingerprint":"sha256:7777777777777777777777777777777777777777777777777777777777777777",
                    "acceptance_fingerprint":"sha256:8888888888888888888888888888888888888888888888888888888888888888",
                    "replayed":false,
                    "next_action":"close_headless_run"
                }
            }"#,
        )
        .unwrap();

        let target = objective_completion_close_target(&accepted)
            .unwrap()
            .expect("close target");
        assert_eq!(target.session_id, "cli.run.abc");
        assert_eq!(target.task_id, "task_1");
        assert_eq!(target.run_id, "run_1");
        assert_eq!(target.expected_start_session_sequence, 1);
        assert_eq!(
            target.terminal_completion_fingerprint,
            "sha256:8888888888888888888888888888888888888888888888888888888888888888"
        );
        let close_params = accepted_completion_route_params(&target, false, None);
        assert_eq!(close_params["authorize"], true);
        assert_eq!(close_params["session_id"], "cli.run.abc");
        assert_eq!(close_params["drive_id"], "cli.run.abc.done");
        assert_eq!(close_params["expected_start_session_sequence"], 1);
        assert!(close_params.get("completion_acceptance").is_none());
        assert!(close_params
            .get("objective_completion_acceptance_target")
            .is_none());
        assert!(close_params
            .get("authorize_completion_finalization")
            .is_none());

        let final_params = accepted_completion_route_params(
            &target,
            true,
            Some("sha256:9999999999999999999999999999999999999999999999999999999999999999"),
        );
        assert_eq!(final_params["drive_id"], "cli.run.abc.finalize");
        assert_eq!(final_params["authorize_completion_finalization"], true);
        assert_eq!(
            final_params["expected_completion_closure_fingerprint"],
            "sha256:9999999999999999999999999999999999999999999999999999999999999999"
        );

        let refreshed_close: Value = serde_json::from_str(
            r#"{
                "status":"no_eligible_task",
                "session_id":"cli.run.abc",
                "drive_id":"cli.run.abc.done",
                "start_session_sequence":1,
                "end_session_sequence":2,
                "stop_reason":"complete",
                "completion_closure":{
                    "status":"complete",
                    "closure_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999",
                    "progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "terminal_completion_fingerprint":"sha256:8888888888888888888888888888888888888888888888888888888888888888"
                },
                "next_action":"inspect_progress_overview",
                "next_route":{"kind":"no_eligible_task","next_action":"inspect_progress_overview"},
                "accepted_completion":{
                    "terminal_completion_fingerprint":"sha256:8888888888888888888888888888888888888888888888888888888888888888"
                }
            }"#,
        )
        .unwrap();
        validate_objective_completion_close_route(&refreshed_close).unwrap();
    }

    #[test]
    fn cli_resume_params_use_fresh_progress_without_policy_copy() {
        let task_list = json!({
            "tasks": [],
            "progress_overview": {
                "source_fingerprint": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "aggregate_sequence": 42,
                "runnable_task_ids": [],
                "blocked_task_ids": [],
                "terminal_task_ids": []
            }
        });
        let params = cli_resume_params(&task_list, None).unwrap();
        assert_eq!(params["authorize"], true);
        assert_eq!(
            params["expected_progress_fingerprint"],
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(params["expected_aggregate_sequence"], 42);
        assert_eq!(params["max_steps"], 1);
        assert!(params.get("context_budget").is_none());
        assert!(params["continuation_id"]
            .as_str()
            .unwrap()
            .starts_with("cli.resume."));
        assert_eq!(
            params["continuation_scope"],
            json!({
                "session_id_prefix": "cli.run.",
                "latest_matching_session": true
            })
        );
        assert!(params.get("verification_recovery_source").is_none());
        assert!(params.get("objective_proposal_apply_target").is_none());
    }

    #[test]
    fn resumed_authorized_preflight_uses_a_distinct_exact_scope_lock() {
        let candidate = CliResumeRouteCandidate {
            session_id: "cli.run.target".to_string(),
            journey_id: "cli.run.target.journey".to_string(),
            task_id: "task-target".to_string(),
            run_id: "run-target".to_string(),
            next_session_sequence: 4,
            progress_fingerprint:
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
            aggregate_sequence: 12,
        };

        let params = cli_resume_authorized_preflight_params(&candidate);
        assert_eq!(params["authorize"], true);
        assert_eq!(params["expected_aggregate_sequence"], 12);
        assert_eq!(params["max_steps"], 1);
        assert!(params["continuation_id"]
            .as_str()
            .unwrap()
            .ends_with(".objective-preflight"));
        let normal_lock = stable_cli_resume_id(
            &candidate.progress_fingerprint,
            candidate.aggregate_sequence,
        );
        assert_ne!(params["continuation_id"], Value::String(normal_lock));
        assert!(params["continuation_id"].as_str().unwrap().len() <= 80);
        assert_eq!(
            params["continuation_scope"],
            json!({
                "session_id": "cli.run.target",
                "journey_id": "cli.run.target.journey",
                "task_id": "task-target",
                "run_id": "run-target"
            })
        );
    }

    #[test]
    fn resumed_authorized_preflight_only_bridges_lossy_apply_projection() {
        let lossy = json!({
            "next_action": "apply_authorized_objective_proposal",
            "next_route": {
                "kind": "apply_authorized_objective_proposal_explicitly"
            }
        });
        assert!(requires_resumed_authorized_preflight(&lossy).unwrap());

        let materialized = json!({
            "next_action": "apply_authorized_objective_proposal",
            "objective_proposal_authorization_preflight_result": {
                "run_id": "run-target",
                "proposal_id": "proposal-target"
            }
        });
        assert!(!requires_resumed_authorized_preflight(&materialized).unwrap());
        assert!(!requires_resumed_authorized_preflight(&json!({
            "next_action": "inspect_progress_overview"
        }))
        .unwrap());
        // The recovery is deliberately narrow: an incomplete or unrelated
        // route remains on the regular strict-validation path.
        assert!(!requires_resumed_authorized_preflight(&json!({
            "next_action": "apply_authorized_objective_proposal",
            "next_route": {"kind": "inspect_progress_overview"}
        }))
        .unwrap());
    }

    #[test]
    fn phase_loop_claim_attestation_is_propagated_to_run_payload_and_automation() {
        let payload = attest_phase_loop_claim_id_payload(
            json!({"status": "task_executed", "automation": {"status": "task_executed"}}),
            "claim-current",
            "claim-current",
            &(
                json!("E-23b-target-02"),
                json!("sha256:selected"),
                json!(543),
                json!("queue-fingerprint"),
            ),
        )
        .unwrap();
        assert_eq!(payload["phase_loop_claim_id"], "claim-current");
        assert_eq!(
            payload["automation"]["phase_loop_claim_id"],
            "claim-current"
        );
    }

    #[test]
    fn phase_loop_claim_attestation_rejects_absent_or_mismatched_ids() {
        let snapshot = (
            json!("E-23b-target-02"),
            json!("sha256:selected"),
            json!(543),
            json!("queue-fingerprint"),
        );
        assert!(
            attest_phase_loop_claim_id_payload(json!({}), "", "claim-current", &snapshot).is_err()
        );
        assert!(attest_phase_loop_claim_id_payload(
            json!({}),
            "claim-other",
            "claim-current",
            &snapshot
        )
        .is_err());
    }

    #[test]
    fn phase_loop_claim_attestation_keeps_long_root_id_cli_envelope_bounded() {
        let raw_id = "E-root-identity-".to_string() + &"x".repeat(500);
        let bounded_id = canonicalize_attested_todo_id(&raw_id).unwrap();
        assert!(bounded_id.chars().count() <= MAX_ATTESTED_TODO_ID_CHARS);
        assert_eq!(bounded_id.chars().count(), 120);
        assert_eq!(
            bounded_id,
            format!(
                "{}~{}",
                raw_id.chars().take(48).collect::<String>(),
                sha256_fingerprint(raw_id.as_bytes())
            )
        );
        let mut one_character_different = raw_id.clone();
        one_character_different.pop();
        one_character_different.push('y');
        assert_ne!(
            canonicalize_attested_todo_id(&raw_id).unwrap(),
            canonicalize_attested_todo_id(&one_character_different).unwrap()
        );
        let payload = attest_phase_loop_claim_id_payload(
            json!({"status": "task_executed", "automation": {"status": "task_executed"}}),
            "claim-long-root-id",
            "claim-long-root-id",
            &(
                json!(raw_id),
                json!("sha256:selected-root"),
                json!(543),
                json!("queue-fingerprint"),
            ),
        )
        .unwrap();
        let rendered = json_result("run", "run", payload).unwrap();
        let envelope: Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(envelope["run"]["phase_loop_selected_todo_id"], bounded_id);
        assert_eq!(
            envelope["run"]["automation"]["phase_loop_selected_todo_id"],
            envelope["run"]["phase_loop_selected_todo_id"]
        );
        assert!(rendered.chars().count() <= MAX_RENDERED_OUTPUT_CHARS);
    }

    #[test]
    fn cli_resume_accepts_headless_run_advance_result_projection() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.run.new","advance_id":"cli.resume.advance","session_sequence":2,"replayed":false,"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":7},"post_progress":{"progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","aggregate_sequence":8},"max_steps":1,"step_count":1,"executed_count":1,"replayed_count":0,"stop_reason":"step executed","checkpoint_fingerprint":"sha256:8888888888888888888888888888888888888888888888888888888888888888","terminal_completion_evidence":null,"next_route":null,"steps":[{"step_index":1,"status":"task_executed","decision_id":"decision-new","continuation_id":"run.cli.run.new.2","selected_task_id":"task-new","selected_run_id":"run-new","candidate_count":1,"current_progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","current_aggregate_sequence":7,"post_progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","post_aggregate_sequence":8,"replayed":false,"next_route":null,"next_action":"inspect_progress_overview"}],"next_action":"inspect_progress_overview"}"#,
        )
        .unwrap();
        let response = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{result}}}"#,);
        let result = parse_runtime_value_response(&response, &json!(1)).unwrap();
        validate_headless_run_advance_result(&result).unwrap();
        let payload = cli_resume_payload(&result).unwrap();
        assert_eq!(payload["selected_task_id"], "task-new");
        assert_eq!(payload["headless_session_id"], "cli.run.new");
        let rendered = json_result("resume", "resume", payload).unwrap();
        assert!(rendered.len() < MAX_RENDERED_OUTPUT_CHARS);
    }

    #[test]
    fn cli_resume_preserves_direct_applied_step_execution_evidence() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.resume.apply","executed_count":1,"steps":[{"step_index":1,"status":"task_executed","decision_id":"decision-apply","continuation_id":"run.cli.resume.apply.1","selected_task_id":"task-apply","selected_run_id":"run-apply","candidate_count":1,"next_action":"verify_objective_proposal","proposal_apply_result":{"apply_result":{"operation":"Patch","path":"scripts/bounded-target.mjs","apply_status":"applied","next_action":"verify_objective_proposal","applied":true}}}]}"#,
        )
        .unwrap();
        let payload = cli_resume_payload(&result).unwrap();
        assert_eq!(payload["task_execution_confirmed"], true);
        assert_eq!(payload["executed_count"], 1);
        assert_eq!(payload["objective_apply_applied"], true);
        assert_eq!(
            payload["objective_apply_path"],
            "scripts/bounded-target.mjs"
        );
        assert_eq!(payload["objective_apply_apply_status"], "applied");
    }

    #[test]
    fn cli_run_accepts_headless_run_advance_result_projection() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.run.active","advance_id":"cli.run.active.drive.1","session_sequence":1,"replayed":false,"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":7},"post_progress":{"progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","aggregate_sequence":8},"max_steps":1,"step_count":1,"executed_count":1,"replayed_count":0,"stop_reason":"budget_exhausted","checkpoint_fingerprint":"sha256:8888888888888888888888888888888888888888888888888888888888888888","terminal_completion_evidence":null,"next_route":{"kind":"no_eligible_task","reason":"Selected task is terminal and no eligible continuation task remains.","progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","aggregate_sequence":8,"next_action":"inspect_progress_overview"},"steps":[{"step_index":1,"status":"task_executed","decision_id":"decision-new","continuation_id":"run.cli.run.active.1","selected_task_id":"task-new","selected_run_id":"run-new","candidate_count":1,"current_progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","current_aggregate_sequence":7,"post_progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","post_aggregate_sequence":8,"replayed":false,"next_route":{"kind":"no_eligible_task","reason":"Selected task is terminal and no eligible continuation task remains.","progress_fingerprint":"sha256:9999999999999999999999999999999999999999999999999999999999999999","aggregate_sequence":8,"next_action":"inspect_progress_overview"},"next_action":"inspect_progress_overview"}],"next_action":"inspect_progress_overview","execution_outcome":{"schema_version":1,"outcome_scope":"objective","class":"continuation_required","status":"continuation_required","controller_action":"resume","continuation_required":true,"completed":false,"blocked":false,"retryable":true,"terminal_failure":false,"stop_reason":"budget_exhausted","next_invocation":{"command":"resume","arguments":[]}}}"#,
        )
        .unwrap();
        validate_headless_run_advance_result(&result).unwrap();
        let payload = cli_run_or_advance_payload(&result).unwrap();
        assert_eq!(payload["selected_task_id"], "task-new");
        assert_eq!(payload["headless_session_id"], "cli.run.active");
        assert_eq!(payload["stop_reason"], "budget_exhausted");
        assert_eq!(payload["next_invocation"]["command"], "resume");
        let rendered = json_result("run", "run", payload).unwrap();
        assert!(rendered.contains(r#""command":"run""#));
        assert!(rendered.len() < MAX_RENDERED_OUTPUT_CHARS);
    }

    #[test]
    fn cli_run_fail_closes_when_terminal_completion_evidence_failed() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.run.failed","drive_id":"cli.run.failed.drive","start_session_sequence":0,"end_session_sequence":1,"replayed":false,"max_advances":3,"max_steps_per_advance":1,"advance_count":1,"executed_count":1,"replayed_count":0,"stop_reason":"budget_exhausted","drive_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","completion_closure":{"status":"unknown_nonterminal","stop_reason":"budget_exhausted","terminal_task_count":1,"total_task_count":1,"runnable_task_count":0,"blocked_task_count":0,"route_candidate_count":0,"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"inspect_progress_overview","closure_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":5},"post_progress":{"progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","aggregate_sequence":8},"next_action":"inspect_progress_overview","terminal_completion_evidence":{"completion_result_fingerprint":"sha256:7777777777777777777777777777777777777777777777777777777777777777","completion_summary_chars":84,"completion_summary_preview":"LLM tool intent did not produce a workspace.write proposal for a workspace edit task","completion_summary_truncated":false,"final_response_chars":0,"final_response_present":false,"final_state":"Failed","replayed":false,"task_status":"Failed"},"execution_outcome":{"schema_version":1,"outcome_scope":"objective","class":"continuation_required","status":"continuation_required","controller_action":"resume","continuation_required":true,"completed":false,"blocked":false,"retryable":true,"terminal_failure":false,"stop_reason":"budget_exhausted","next_invocation":{"command":"resume","arguments":[]}}}"#,
        )
        .unwrap();
        let payload = cli_run_payload(&result).unwrap();
        assert_eq!(payload["terminal_completion_final_state"], "Failed");
        assert_eq!(payload["terminal_completion_task_status"], "Failed");
        assert_eq!(payload["completion_closure_terminal_task_count"], 1);
        assert_eq!(payload["blocked"], true);
        assert_eq!(payload["terminal_failure"], true);
        assert_eq!(payload["continuation_required"], false);
        assert_eq!(payload["controller_action"], "stop");
        assert_eq!(payload["stop_class"], "terminal_failure");
        assert_eq!(payload["stop_reason"], "terminal_task_failed");
        assert!(payload.get("next_invocation").is_none());
        assert_eq!(
            payload["automation"]["outcome_source"],
            "runtime_terminal_completion_evidence"
        );
    }

    #[test]
    fn cli_run_keeps_unknown_terminal_closure_resumable_without_failure_evidence() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.run.failed","drive_id":"cli.run.failed.drive","start_session_sequence":0,"end_session_sequence":1,"replayed":false,"max_advances":3,"max_steps_per_advance":1,"advance_count":1,"executed_count":1,"replayed_count":0,"stop_reason":"budget_exhausted","drive_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","completion_closure":{"status":"unknown_nonterminal","stop_reason":"budget_exhausted","terminal_task_count":1,"total_task_count":1,"runnable_task_count":0,"blocked_task_count":0,"route_candidate_count":0,"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"inspect_progress_overview","closure_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":5},"post_progress":{"progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","aggregate_sequence":8},"next_action":"inspect_progress_overview","execution_outcome":{"schema_version":1,"outcome_scope":"objective","class":"continuation_required","status":"continuation_required","controller_action":"resume","continuation_required":true,"completed":false,"blocked":false,"retryable":true,"terminal_failure":false,"stop_reason":"budget_exhausted","next_invocation":{"command":"resume","arguments":[]}}}"#,
        )
        .unwrap();
        let payload = cli_run_payload(&result).unwrap();
        assert_eq!(payload["completion_closure_terminal_task_count"], 1);
        assert_eq!(payload["terminal_completion_evidence_missing"], true);
        assert_eq!(payload["blocked"], true);
        assert_eq!(payload["terminal_failure"], false);
        assert_eq!(payload["continuation_required"], true);
        assert_eq!(payload["controller_action"], "resume");
        assert_eq!(payload["stop_class"], "continuation_required");
        assert_eq!(
            payload["automation"]["outcome_source"],
            "runtime_terminal_completion_evidence_missing"
        );
    }

    #[test]
    fn cli_run_keeps_no_eligible_terminal_closure_resumable_without_failure_evidence() {
        let result: Value = serde_json::from_str(
            r#"{"status":"no_eligible_task","session_id":"cli.run.failed","drive_id":"cli.run.failed.drive","start_session_sequence":0,"end_session_sequence":2,"replayed":false,"max_advances":3,"max_steps_per_advance":1,"advance_count":1,"executed_count":1,"replayed_count":0,"stop_reason":"no_eligible_task","drive_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","completion_closure":{"status":"no_eligible_task","stop_reason":"no_eligible_task","terminal_task_count":1,"total_task_count":1,"runnable_task_count":0,"blocked_task_count":0,"route_candidate_count":0,"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"inspect_progress_overview","closure_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":5},"post_progress":{"progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","aggregate_sequence":8},"next_action":"inspect_progress_overview"}"#,
        )
        .unwrap();
        let payload = cli_run_payload(&result).unwrap();
        assert_eq!(payload["completion_closure_status"], "no_eligible_task");
        assert_eq!(payload["executed_count"], 1);
        assert_eq!(payload["task_execution_confirmed"], true);
        assert_eq!(payload["completion_closure_terminal_task_count"], 1);
        assert_eq!(payload["terminal_completion_evidence_missing"], true);
        assert_eq!(payload["blocked"], true);
        assert_eq!(payload["terminal_failure"], false);
        assert_eq!(payload["continuation_required"], true);
        assert_eq!(payload["controller_action"], "resume");
        assert_eq!(payload["stop_class"], "continuation_required");
        assert_eq!(
            payload["stop_reason"],
            "terminal_completion_evidence_missing"
        );
        assert_eq!(payload["next_invocation"]["command"], "resume");
        assert_eq!(
            payload["automation"]["outcome_source"],
            "legacy_cli_projection_terminal_completion_evidence_missing"
        );
    }

    #[test]
    fn runtime_transport_response_budget_allows_large_prompt_derived_metadata() {
        let mut response = vec![b'a'; 64 * 1024];
        response.push(b'\n');
        let mut cursor = std::io::Cursor::new(response);
        let line = read_bounded_response_line(&mut cursor).unwrap();
        assert_eq!(line.len(), (64 * 1024) + 1);
        assert!(line.len() <= MAX_RESPONSE_BYTES);
    }

    #[test]
    fn cli_json_output_budget_allows_structured_recovery_targets() {
        let payload = format!("{}\n", "x".repeat(8 * 1024));
        assert!(bounded_output(payload).is_ok());
    }

    #[test]
    fn cli_resume_payload_preserves_product_loop_stop_recovery_next_invocation() {
        let result: Value = serde_json::from_str(
            r#"{"status":"task_executed","session_id":"cli.run.unknown","drive_id":"cli.run.unknown.drive","start_session_sequence":0,"end_session_sequence":3,"replayed":false,"max_advances":3,"max_steps_per_advance":1,"advance_count":3,"executed_count":3,"replayed_count":0,"stop_reason":"budget_exhausted","drive_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","completion_closure":{"status":"unknown_nonterminal","stop_reason":"budget_exhausted","terminal_task_count":0,"total_task_count":1,"runnable_task_count":1,"blocked_task_count":0,"route_candidate_count":0,"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":8,"next_action":"inspect_progress_overview","closure_fingerprint":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"start_progress":{"progress_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","aggregate_sequence":5},"post_progress":{"progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","aggregate_sequence":8},"next_action":"inspect_progress_overview","execution_outcome":{"schema_version":1,"outcome_scope":"objective","class":"recoverable_unknown_nonterminal","status":"recoverable_unknown_nonterminal","controller_action":"resume","continuation_required":true,"completed":false,"blocked":true,"retryable":true,"terminal_failure":false,"stop_reason":"budget_exhausted","next_invocation":{"command":"resume","arguments":[],"params":{"authorize":true,"continuation_id":"cli.run.unknown.drive.product_loop_stop_recovery","expected_progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","expected_aggregate_sequence":8,"product_loop_stop_recovery_target":{"authorize_product_loop_stop_recovery":true,"session_id":"cli.run.unknown","drive_id":"cli.run.unknown.drive","expected_drive_fingerprint":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","expected_stop_reason":"budget_exhausted","expected_end_session_sequence":3,"expected_post_progress_fingerprint":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","recovery_goal":"Recover the finite headless product loop stop by selecting and executing the next concrete implementation task instead of repeating inspect_progress_overview.","recovery_mode_id":"implementer"}}}}}"#,
        )
        .unwrap();
        let payload = cli_resume_payload(&result).unwrap();
        assert_eq!(payload["blocked"], true);
        assert_eq!(payload["stop_class"], "recoverable_unknown_nonterminal");
        assert_eq!(
            payload["next_invocation"]["params"]["product_loop_stop_recovery_target"]
                ["expected_stop_reason"],
            "budget_exhausted"
        );
        assert_eq!(
            payload["automation"]["next_invocation"]["params"]["product_loop_stop_recovery_target"]
                ["recovery_mode_id"],
            "implementer"
        );
    }

    #[test]
    fn legacy_projection_treats_applied_objective_proposal_as_resumable_progress() {
        let payload = json!({
            "status": "objective_proposal_applied",
            "stop_reason": "objective_proposal_applied"
        });
        let outcome = automation_outcome_from_legacy_payload(payload.as_object().unwrap())
            .expect("an acknowledged proposal apply is a resumable outcome");

        assert_eq!(outcome.status, "continuation_required");
        assert_eq!(outcome.class_name, "continuation_required");
        assert_eq!(outcome.controller_action, "resume");
        assert!(outcome.continuation_required);
        assert!(outcome.retryable);
        assert!(!outcome.completed);
        assert!(!outcome.terminal_failure);
        assert_eq!(
            outcome.next_invocation,
            Some(json!({ "command": "resume", "arguments": [] }))
        );
    }

    #[test]
    fn automatic_apply_requires_a_clean_git_status_for_the_target() {
        assert!(git_status_porcelain_is_clean(b"\n\t"));
        assert!(!git_status_porcelain_is_clean(b" M scripts/target.rs\n"));
        assert!(!git_status_porcelain_is_clean(b"?? scripts/target.rs\n"));
        assert!(!git_status_porcelain_is_clean(b"!! ignored-target.txt\n"));
    }

    #[test]
    fn recovered_full_file_material_is_bound_to_exact_bytes_operation_path_and_run() {
        for operation in ["create_file", "replace_file"] {
            let approved = "abc\r\n\n";
            let proposal = json!({"proposal_id":"proposal_1","path":"new.txt","operation":operation,"content_chars":approved.chars().count(),
                "diff_preview":format!("# proposed_content_sha256: sha256:{:x}\n--- a/new.txt",Sha256::digest(approved.as_bytes()))});
            let event = |path: &str, op: &str, material: &str| {
                json!({"run_id":"run_1","events":[{
                "kind":"WorkspacePatchProposed","payload":{"proposal_id":"proposal_1","path":path,"operation":op,"replacement_content":material}}]})
            };
            let recover = |events: &Value| {
                extract_exact_full_file_apply_material(
                    Some(events),
                    proposal.as_object().unwrap(),
                    "run_1",
                )
                .unwrap()
            };
            assert_eq!(
                recover(&event("new.txt", operation, approved)),
                Some(approved.to_owned())
            );
            assert_eq!(recover(&event("new.txt", operation, "abc\n\r\n")), None);
            assert_eq!(recover(&event("other.txt", operation, approved)), None);
            assert_eq!(recover(&event("new.txt", "patch_file", approved)), None);
            let mut wrong_run = event("new.txt", operation, approved);
            wrong_run["run_id"] = json!("other_run");
            assert_eq!(recover(&wrong_run), None);
            let mut truncated_input = event("new.txt", operation, approved);
            truncated_input["events"][0]["payload"]
                .as_object_mut()
                .unwrap()
                .remove("replacement_content");
            truncated_input["events"][0]["payload"]["content_preview"] =
                json!("```brownie-tool-intent\n{\"tool_requests\":[");
            assert_eq!(recover(&truncated_input), None);
            let legacy = json!({"run_id":"run_1","events":[{"kind":"LlmResponseReceived","payload":{"content_preview":format!("```brownie-tool-intent\n{}\n```",json!({"tool_requests":[{"tool_id":"workspace.write","input":{"path":"new.txt","operation":operation,"new_text":approved}}]}))}}]});
            assert_eq!(recover(&legacy), None);
            let mut wrong_id = event("new.txt", operation, approved);
            wrong_id["events"][0]["payload"]["proposal_id"] = json!("another-proposal");
            assert_eq!(recover(&wrong_id), None);
        }
    }

    #[test]
    fn automatic_apply_rejects_real_ignored_untracked_targets_without_rejecting_absent_create_targets(
    ) {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture =
            Fixture(std::env::temp_dir().join(format!("brownie-ignored-apply-{}", Uuid::new_v4())));
        std::fs::create_dir(&fixture.0).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&fixture.0)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        std::fs::write(
            fixture.0.join(".gitignore"),
            "ignored-target.txt\nignored-directory/\n:(exclude)\\*\n:(literal)pathspec-only.txt\n",
        )
        .unwrap();
        std::fs::write(fixture.0.join("tracked.txt"), "original\n").unwrap();
        git(&["add", "--", ".gitignore", "tracked.txt"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "isolated fixture baseline",
        ]);
        assert!(workspace_path_is_clean_for_automatic_apply_in(
            &fixture.0,
            "tracked.txt"
        ));
        assert!(workspace_path_is_clean_for_automatic_apply_in(
            &fixture.0,
            "absent-new.txt"
        ));
        assert!(workspace_path_is_clean_for_automatic_apply_in(
            &fixture.0,
            "ignored-target.txt"
        ));
        for file in [
            "ordinary-untracked.txt",
            "ignored-target.txt",
            "ignored-directory/nested.txt",
        ] {
            let path = fixture.0.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "user-owned existing bytes\n").unwrap();
            assert!(
                !workspace_path_is_clean_for_automatic_apply_in(&fixture.0, file),
                "{file}"
            );
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                "user-owned existing bytes\n"
            );
        }
        #[cfg(not(windows))]
        for file in [":(exclude)*", ":(literal)pathspec-only.txt"] {
            let path = fixture.0.join(file);
            std::fs::write(&path, "user-owned ignored bytes\n").unwrap();
            assert!(
                !workspace_path_is_clean_for_automatic_apply_in(&fixture.0, file),
                "Git pathspec syntax must be treated as a literal filename: {file}"
            );
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                "user-owned ignored bytes\n"
            );
        }
        std::fs::write(fixture.0.join("tracked.txt"), "modified\n").unwrap();
        assert!(!workspace_path_is_clean_for_automatic_apply_in(
            &fixture.0,
            "tracked.txt"
        ));
        let non_repository = fixture.0.join("outside");
        std::fs::create_dir(&non_repository).unwrap();
        // A missing work directory is an actual Git execution failure.
        assert!(!workspace_path_is_clean_for_automatic_apply_in(
            &non_repository.join("missing"),
            "anything.txt"
        ));
    }
}
