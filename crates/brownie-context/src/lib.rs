//! Context materialization and sliding window truncation crate.

use brownie_protocol::TaskRecord;
use brownie_store::{LedgerEvent, LedgerEventKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRegion {
    Protected,
    Recent,
    Truncatable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PromptRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptMessage {
    pub role: PromptRole,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptView {
    pub messages: Vec<PromptMessage>,
}

pub const MAX_LEDGER_CONTEXT_EVENTS: usize = 12;
pub const DEFAULT_MAX_SELECTED_INDEX_CONTEXT_CHARS: usize = usize::MAX;
// A completed workspace.read is capped by the runtime at 64 KiB. Keep one
// complete, non-truncated range visible to the model, including its bounded
// metadata envelope, so the BDK never asks it to construct a patch from a
// presentation-truncated result.
const MAX_WORKSPACE_READ_OUTPUT_PREVIEW_CHARS: usize = 72 * 1024;
const PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT: &str =
    "<omitted_for_prompt_budget; persisted workspace.read evidence remains unchanged>";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextWindowSummary {
    pub total_events: usize,
    pub included_events: usize,
    pub omitted_events: usize,
    pub max_events: usize,
    pub first_included_event: Option<String>,
    pub last_included_event: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub max_prompt_chars: usize,
    pub max_ledger_events: usize,
    pub max_selected_index_chars: usize,
}

impl ContextBudget {
    pub fn default_for_prompt(max_prompt_chars: usize) -> Self {
        Self {
            max_prompt_chars,
            max_ledger_events: MAX_LEDGER_CONTEXT_EVENTS,
            max_selected_index_chars: DEFAULT_MAX_SELECTED_INDEX_CONTEXT_CHARS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextBudgetSummary {
    pub requested: bool,
    pub max_prompt_chars: usize,
    pub max_ledger_events: usize,
    pub max_selected_index_chars: usize,
    pub total_events: usize,
    pub included_events: usize,
    pub omitted_events: usize,
    pub selected_index_context_present: bool,
    pub selected_index_content_chars: usize,
    pub selected_index_materialized_chars: usize,
    pub selected_index_truncated: bool,
    pub protected_context_chars: usize,
    pub prompt_chars: usize,
    pub prompt_within_budget: bool,
}

impl ContextBudgetSummary {
    pub fn unrequested(
        context_window: &ContextWindowSummary,
        selected_index_context: Option<&SelectedIndexPromptContext>,
        max_prompt_chars: usize,
    ) -> Self {
        let (
            selected_index_context_present,
            selected_index_content_chars,
            selected_index_materialized_chars,
            selected_index_truncated,
        ) = selected_index_context
            .map(|context| {
                (
                    true,
                    context.content_char_count,
                    context.materialized_content_char_count,
                    context.content_truncated_for_prompt,
                )
            })
            .unwrap_or((false, 0, 0, false));
        Self {
            requested: false,
            max_prompt_chars,
            max_ledger_events: context_window.max_events,
            max_selected_index_chars: DEFAULT_MAX_SELECTED_INDEX_CONTEXT_CHARS,
            total_events: context_window.total_events,
            included_events: context_window.included_events,
            omitted_events: context_window.omitted_events,
            selected_index_context_present,
            selected_index_content_chars,
            selected_index_materialized_chars,
            selected_index_truncated,
            protected_context_chars: 0,
            prompt_chars: 0,
            prompt_within_budget: true,
        }
    }
}

impl ContextWindowSummary {
    pub fn empty() -> Self {
        Self {
            total_events: 0,
            included_events: 0,
            omitted_events: 0,
            max_events: MAX_LEDGER_CONTEXT_EVENTS,
            first_included_event: None,
            last_included_event: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptBuildInput {
    pub task_id: String,
    pub run_id: String,
    pub goal: String,
    pub mode_id: Option<String>,
    pub mode_policy_summary: Option<String>,
    pub mode_instruction_material: Option<String>,
    pub permission_summary: Vec<String>,
    pub tool_plan_summary: Vec<String>,
    pub tool_intent_summary: Vec<String>,
    pub tool_execution_summary: Vec<String>,
    pub subtask_orchestration_summary: Vec<String>,
    pub verification_recovery_diagnostics_summary: Vec<String>,
    #[serde(default, skip_serializing, skip_deserializing)]
    pub selected_index_context: Option<SelectedIndexPromptContext>,
    #[serde(default, skip_serializing, skip_deserializing)]
    pub verification_recovery_context: Option<VerificationRecoveryContextPromptContext>,
    pub context_window: ContextWindowSummary,
    pub context_budget: ContextBudgetSummary,
    pub ledger_summary: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedIndexPromptContext {
    pub prompt_context_id: String,
    pub source_event_id: String,
    pub query_id: String,
    pub selection_id: String,
    pub selection_fingerprint: String,
    pub snapshot_fingerprint: String,
    pub path: String,
    pub file_kind: String,
    pub bytes_read: usize,
    pub content_char_count: usize,
    pub materialized_content_char_count: usize,
    pub content_truncated_for_prompt: bool,
    pub content_sha256: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationRecoveryContextPromptContext {
    pub context_read_id: String,
    pub source_task_id: String,
    pub source_run_id: String,
    pub recovery_task_id: String,
    pub recovery_run_id: String,
    pub failure_fingerprint: String,
    pub diagnostic_index: usize,
    pub tool_id: String,
    pub check_id: String,
    pub diagnostic_kind: String,
    pub read_path_fingerprint: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub excerpt_start_line: usize,
    pub excerpt_end_line: usize,
    pub excerpt_bytes: usize,
    pub excerpt_sha256: String,
    pub excerpt_truncated: bool,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMaterializerInput {
    pub task: TaskRecord,
    pub ledger_events: Vec<LedgerEvent>,
    pub child_completion_summaries: Vec<String>,
    pub selected_index_context: Option<SelectedIndexPromptContext>,
    pub verification_recovery_context: Option<VerificationRecoveryContextPromptContext>,
    pub context_budget: Option<ContextBudget>,
}

pub struct ContextMaterializer;

impl ContextMaterializer {
    pub fn materialize(input: ContextMaterializerInput) -> PromptBuildInput {
        let mode_resolved_payload = input
            .ledger_events
            .iter()
            .rev()
            .find(|event| event.kind == LedgerEventKind::ModeResolved)
            .and_then(|event| event.payload.as_ref());
        let mode_policy_summary = mode_resolved_payload
            .map(format_mode_policy_summary)
            .unwrap_or_else(|| {
                "Mode Policy:
<unresolved>"
                    .to_string()
            });
        let mode_instruction_material = mode_resolved_payload
            .map(format_mode_instruction_material)
            .unwrap_or_else(|| "Mode Instructions:\n<unresolved>".to_string());

        let permission_summary = format_permission_summary(&input.ledger_events);
        let tool_plan_summary = format_tool_plan_summary(&input.ledger_events);
        let tool_intent_summary = format_tool_intent_summary(&input.ledger_events);
        let tool_execution_summary = format_tool_execution_summary(&input.ledger_events);
        let mut subtask_orchestration_summary = input.child_completion_summaries;
        subtask_orchestration_summary
            .extend(format_subtask_orchestration_summary(&input.ledger_events));
        let verification_recovery_diagnostics_summary =
            format_verification_recovery_diagnostics_summary(&input.task);
        let budget = input
            .context_budget
            .unwrap_or_else(|| ContextBudget::default_for_prompt(usize::MAX));
        let (ledger_summary, context_window) =
            format_ledger_context_window(&input.ledger_events, budget.max_ledger_events);
        let selected_index_context = input.selected_index_context.map(|context| {
            materialize_selected_index_context(context, budget.max_selected_index_chars)
        });
        let verification_recovery_context = input.verification_recovery_context;

        let mut prompt_input = PromptBuildInput {
            task_id: input.task.task_id,
            run_id: input.task.run_id,
            goal: input.task.goal,
            mode_id: input.task.mode_id,
            mode_policy_summary: Some(mode_policy_summary),
            mode_instruction_material: Some(mode_instruction_material),
            permission_summary,
            tool_plan_summary,
            tool_intent_summary,
            tool_execution_summary,
            subtask_orchestration_summary,
            verification_recovery_diagnostics_summary,
            selected_index_context,
            verification_recovery_context,
            context_window,
            context_budget: ContextBudgetSummary {
                requested: input.context_budget.is_some(),
                max_prompt_chars: budget.max_prompt_chars,
                max_ledger_events: budget.max_ledger_events,
                max_selected_index_chars: budget.max_selected_index_chars,
                total_events: 0,
                included_events: 0,
                omitted_events: 0,
                selected_index_context_present: false,
                selected_index_content_chars: 0,
                selected_index_materialized_chars: 0,
                selected_index_truncated: false,
                protected_context_chars: 0,
                prompt_chars: 0,
                prompt_within_budget: true,
            },
            ledger_summary,
        };
        prompt_input.context_budget.total_events = prompt_input.context_window.total_events;
        prompt_input.context_budget.included_events = prompt_input.context_window.included_events;
        prompt_input.context_budget.omitted_events = prompt_input.context_window.omitted_events;
        if let Some(context) = prompt_input.selected_index_context.as_ref() {
            prompt_input.context_budget.selected_index_context_present = true;
            prompt_input.context_budget.selected_index_content_chars = context.content_char_count;
            prompt_input
                .context_budget
                .selected_index_materialized_chars = context.materialized_content_char_count;
            prompt_input.context_budget.selected_index_truncated =
                context.content_truncated_for_prompt;
        }
        let mut prompt = PromptBuilder::build(prompt_input.clone());
        while prompt_char_count(&prompt) > budget.max_prompt_chars
            && !prompt_input.ledger_summary.is_empty()
        {
            prompt_input.ledger_summary.remove(0);
            prompt_input.context_window.omitted_events += 1;
            prompt_input.context_window.included_events = prompt_input.ledger_summary.len();
            prompt_input.context_window.first_included_event =
                prompt_input.ledger_summary.first().cloned();
            prompt_input.context_window.last_included_event =
                prompt_input.ledger_summary.last().cloned();
            prompt = PromptBuilder::build(prompt_input.clone());
        }
        while prompt_char_count(&prompt) > budget.max_prompt_chars
            && compact_next_workspace_read_output_for_prompt_budget(
                &mut prompt_input.tool_execution_summary,
            )
        {
            prompt = PromptBuilder::build(prompt_input.clone());
        }
        prompt_input.context_budget.prompt_chars = prompt_char_count(&prompt);
        prompt_input.context_budget.protected_context_chars = protected_prompt_char_count(&prompt);
        prompt_input.context_budget.prompt_within_budget =
            prompt_input.context_budget.prompt_chars <= budget.max_prompt_chars;
        prompt_input
    }
}

fn format_ledger_context_window(
    events: &[LedgerEvent],
    max_events: usize,
) -> (Vec<String>, ContextWindowSummary) {
    let total_events = events.len();
    let start = total_events.saturating_sub(max_events);
    let included = &events[start..];
    let ledger_summary = included
        .iter()
        .map(|event| format!("{:?}", event.kind))
        .collect::<Vec<_>>();
    let first_included_event = ledger_summary.first().cloned();
    let last_included_event = ledger_summary.last().cloned();
    (
        ledger_summary,
        ContextWindowSummary {
            total_events,
            included_events: included.len(),
            omitted_events: start,
            max_events,
            first_included_event,
            last_included_event,
        },
    )
}

fn materialize_selected_index_context(
    mut context: SelectedIndexPromptContext,
    max_selected_index_chars: usize,
) -> SelectedIndexPromptContext {
    context.content_char_count = context.content.chars().count();
    if context.content_char_count > max_selected_index_chars {
        context.content = context
            .content
            .chars()
            .take(max_selected_index_chars)
            .collect();
        context.content_truncated_for_prompt = true;
    }
    context.materialized_content_char_count = context.content.chars().count();
    context
}

fn format_mode_policy_summary(payload: &serde_json::Value) -> String {
    let mode_id = payload
        .get("mode_id")
        .and_then(|value| value.as_str())
        .unwrap_or("<unknown>");
    let permissions = payload.get("permissions");
    let permission_bool = |name: &str| {
        permissions
            .and_then(|value| value.get(name))
            .and_then(|value| value.as_bool())
            .map(|value| value.to_string())
            .unwrap_or_else(|| "<unknown>".to_string())
    };
    let workspace_write_scopes = payload
        .get("workspace_write_scopes")
        .and_then(|value| value.as_array())
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(format_workspace_write_scope)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|scopes| !scopes.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());
    let allowed_handoff_targets = payload
        .get("allowed_handoff_targets")
        .and_then(|value| value.as_array())
        .map(|targets| {
            targets
                .iter()
                .filter_map(|target| target.as_str().map(|target| format!("- {target}")))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|targets| !targets.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());
    let mcp_tool_catalogs = payload
        .get("mcp_tool_catalogs")
        .and_then(|value| value.as_array())
        .map(|catalogs| {
            catalogs
                .iter()
                .filter_map(format_mcp_tool_catalog)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|catalogs| !catalogs.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());

    format!(
        "Mode Policy:
mode_id: {mode_id}
workspace_write: {}
workspace_write_scopes:
{workspace_write_scopes}
process_exec: {}
can_spawn_subtasks: {}
allowed_handoff_targets:
{allowed_handoff_targets}
codebase_index: {}
network_access: {}
service_control: {}
destructive: {}
read_only: {}
mcp_tool_access: {}
mcp_tool_catalogs:
{mcp_tool_catalogs}",
        permission_bool("workspace_write"),
        permission_bool("process_exec"),
        permission_bool("can_spawn_subtasks"),
        permission_bool("codebase_index"),
        permission_bool("network_access"),
        permission_bool("service_control"),
        permission_bool("destructive"),
        permission_bool("read_only"),
        permission_bool("mcp_tool_access")
    )
}

fn format_workspace_write_scope(scope: &serde_json::Value) -> Option<String> {
    let file_regex = scope.get("file_regex")?.as_str()?;
    let description = scope
        .get("description")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    Some(format!(
        "- file_regex: {file_regex}\n  description: {description}"
    ))
}

fn format_mcp_tool_catalog(catalog: &serde_json::Value) -> Option<String> {
    let server_id = catalog.get("server_id")?.as_str()?;
    let protocol_version = catalog.get("protocol_version")?.as_str()?;
    let config_fingerprint = catalog
        .get("server_config_identity_fingerprint")?
        .as_str()?;
    let catalog_fingerprint = catalog.get("catalog_fingerprint")?.as_str()?;
    let tools = catalog
        .get("tools")?
        .as_array()?
        .iter()
        .filter_map(format_mcp_tool_catalog_entry)
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!(
        "- server_id: {server_id}\n  protocol_version: {protocol_version}\n  server_config_identity_fingerprint: {config_fingerprint}\n  catalog_fingerprint: {catalog_fingerprint}\n  tools:\n{tools}"
    ))
}

fn format_mcp_tool_catalog_entry(tool: &serde_json::Value) -> Option<String> {
    let tool_id = tool.get("tool_id")?.as_str()?;
    let description = tool
        .get("description")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let input_schema_fingerprint = tool.get("input_schema_fingerprint")?.as_str()?;
    let output_schema_fingerprint = tool
        .get("output_schema_fingerprint")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let input_schema_summary = tool
        .get("input_schema_summary")
        .and_then(|value| value.as_array())
        .map(|fields| {
            fields
                .iter()
                .filter_map(format_mcp_input_schema_field)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|fields| !fields.is_empty())
        .unwrap_or_else(|| "    - <none>".to_string());
    Some(format!(
        "  - tool_id: {tool_id}\n    description: {description}\n    input_schema_fingerprint: {input_schema_fingerprint}\n    output_schema_fingerprint: {output_schema_fingerprint}\n    input_schema_summary:\n{input_schema_summary}"
    ))
}

fn format_mcp_input_schema_field(field: &serde_json::Value) -> Option<String> {
    let name = field.get("name")?.as_str()?;
    let value_type = field.get("type")?.as_str()?;
    let required = field
        .get("required")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    Some(format!(
        "    - name: {name}\n      type: {value_type}\n      required: {required}"
    ))
}

fn format_mode_instruction_material(payload: &serde_json::Value) -> String {
    let mode_id = payload
        .get("mode_id")
        .and_then(|value| value.as_str())
        .unwrap_or("<unknown>");
    let display_name = payload
        .get("display_name")
        .and_then(|value| value.as_str())
        .unwrap_or("<unknown>");
    let role_definition = payload
        .get("role_definition")
        .and_then(|value| value.as_str())
        .unwrap_or("<missing>");
    let when_to_use = payload
        .get("when_to_use")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let description = payload
        .get("description")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let verification_responsibility = payload
        .get("verification_responsibility")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let instruction_fingerprint = payload
        .get("instruction_fingerprint")
        .and_then(|value| value.as_str())
        .unwrap_or("<none>");
    let prompt_sections = payload
        .get("prompt_sections")
        .and_then(|value| value.as_array())
        .map(|sections| {
            sections
                .iter()
                .filter_map(format_prompt_section)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|sections| !sections.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());
    let global_policy_artifacts = payload
        .get("external_modepack_task_provenance")
        .and_then(|value| value.get("global_policy_artifacts"))
        .and_then(|value| value.as_array())
        .map(|artifacts| {
            artifacts
                .iter()
                .filter_map(format_global_policy_artifact)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|artifacts| !artifacts.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());
    let completion_rules = payload
        .get("completion_rules")
        .and_then(|value| value.as_array())
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| rule.as_str().map(|rule| format!("- {rule}")))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|rules| !rules.is_empty())
        .unwrap_or_else(|| "- <none>".to_string());

    format!(
        "Mode Instructions:
mode_id: {mode_id}
display_name: {display_name}
role_definition: {role_definition}
when_to_use: {when_to_use}
description: {description}
verification_responsibility: {verification_responsibility}
instruction_fingerprint: {instruction_fingerprint}
prompt_sections:
{prompt_sections}
global_policy_artifacts:
{global_policy_artifacts}
completion_rules:
{completion_rules}"
    )
}

fn format_prompt_section(section: &serde_json::Value) -> Option<String> {
    let title = section.get("title")?.as_str()?;
    let source = section.get("source")?.as_str()?;
    let fingerprint = section.get("content_fingerprint")?.as_str()?;
    let content = section.get("content")?.as_str()?;
    Some(format!(
        "- title: {title}\n  source: {source}\n  content_fingerprint: {fingerprint}\n  content:\n{content}"
    ))
}

fn format_global_policy_artifact(artifact: &serde_json::Value) -> Option<String> {
    let category = artifact.get("category")?.as_str()?;
    if category != "rule" {
        return None;
    }
    let relative_path = artifact.get("relative_path")?.as_str()?;
    let title = artifact.get("title")?.as_str()?;
    let fingerprint = artifact.get("content_fingerprint")?.as_str()?;
    let content = artifact.get("content")?.as_str()?;
    Some(format!(
        "- category: {category}\n  relative_path: {relative_path}\n  title: {title}\n  content_fingerprint: {fingerprint}\n  content:\n{content}"
    ))
}

fn format_permission_summary(events: &[LedgerEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind == LedgerEventKind::PermissionChecked)
        .filter_map(|event| {
            let payload = event.payload.as_ref()?;
            let action = payload.get("action")?.as_str()?;
            let allowed = payload.get("allowed")?.as_bool()?;
            let status = if allowed { "allowed" } else { "denied" };
            Some(format!("{action}: {status}"))
        })
        .collect()
}

fn format_tool_plan_summary(events: &[LedgerEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind == LedgerEventKind::ToolPermissionChecked)
        .filter_map(|event| {
            let payload = event.payload.as_ref()?;
            let tool_id = payload.get("tool_id")?.as_str()?;
            let allowed = payload.get("allowed")?.as_bool()?;
            let status = if allowed { "allowed" } else { "denied" };
            Some(format!("{tool_id}: {status}"))
        })
        .collect()
}

fn format_tool_intent_summary(events: &[LedgerEvent]) -> Vec<String> {
    let mut summary = Vec::new();
    for event in events {
        match event.kind {
            LedgerEventKind::ToolIntentPermissionChecked => {
                let Some(payload) = event.payload.as_ref() else {
                    continue;
                };
                let Some(tool_id) = payload.get("tool_id").and_then(|value| value.as_str()) else {
                    continue;
                };
                let Some(allowed) = payload.get("allowed").and_then(|value| value.as_bool()) else {
                    continue;
                };
                let status = if allowed { "allowed" } else { "denied" };
                match payload.get("code").and_then(|value| value.as_str()) {
                    Some(code) => summary.push(format!("{tool_id}: {status} code={code}")),
                    None => summary.push(format!("{tool_id}: {status}")),
                }
            }
            LedgerEventKind::ToolIntentRejected => {
                let Some(payload) = event.payload.as_ref() else {
                    continue;
                };
                let tool_id = payload
                    .get("tool_id")
                    .and_then(|value| value.as_str())
                    .unwrap_or("<unknown>");
                let reason = payload
                    .get("reason")
                    .and_then(|value| value.as_str())
                    .unwrap_or("<unknown>");
                let code = payload
                    .get("code")
                    .and_then(|value| value.as_str())
                    .unwrap_or("<unknown>");
                summary.push(format!("{tool_id}: rejected code={code} reason={reason}"));
            }
            _ => {}
        }
    }
    summary
}

fn format_tool_execution_summary(events: &[LedgerEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                LedgerEventKind::ToolExecutionCompleted
                    | LedgerEventKind::ToolExecutionDenied
                    | LedgerEventKind::ToolExecutionFailed
            )
        })
        .filter_map(|event| {
            let payload = event.payload.as_ref()?;
            let tool_id = payload.get("tool_id")?.as_str()?;
            let status = payload.get("status")?.as_str()?;
            match event.kind {
                LedgerEventKind::ToolExecutionCompleted => {
                    if let Some(git) = payload.get("git") {
                        return format_git_tool_execution_summary(tool_id, status, git);
                    }
                    if let Some(mcp) = payload.get("mcp") {
                        return format_mcp_tool_execution_summary(tool_id, status, mcp);
                    }
                    let bytes_read = payload.get("bytes_read").and_then(|value| value.as_u64());
                    let offset_bytes = payload
                        .get("offset_bytes")
                        .and_then(|value| value.as_u64());
                    let bytes_end = payload.get("bytes_end").and_then(|value| value.as_u64());
                    let bytes_total = payload
                        .get("bytes_total")
                        .and_then(|value| value.as_u64());
                    let truncated = payload.get("truncated").and_then(|value| value.as_bool());
                    if tool_id == "workspace.read" {
                        if let Some(output_preview) =
                            payload.get("output_preview").and_then(|value| value.as_str())
                        {
                            let bounded_preview = output_preview
                                .chars()
                                .take(MAX_WORKSPACE_READ_OUTPUT_PREVIEW_CHARS)
                                .collect::<String>();
                            if truncated != Some(true) {
                                return Some(format!(
                                    "{tool_id}: {status} bytes_read={} truncated={} output_preview={bounded_preview:?}",
                                    bytes_read
                                        .map(|value| value.to_string())
                                        .unwrap_or_else(|| "<unknown>".to_string()),
                                    truncated
                                        .map(|value| value.to_string())
                                        .unwrap_or_else(|| "<unknown>".to_string())
                                ));
                            }
                            return Some(format!(
                                "{tool_id}: {status} offset_bytes={} bytes_read={} bytes_end={} bytes_total={} truncated={} output_preview={bounded_preview:?}",
                                offset_bytes
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "<unknown>".to_string()),
                                bytes_read
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "<unknown>".to_string()),
                                bytes_end
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "<unknown>".to_string()),
                                bytes_total
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "<unknown>".to_string()),
                                truncated
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "<unknown>".to_string())
                            ));
                        }
                    }
                    Some(format!(
                        "{tool_id}: {status} bytes_read={} truncated={}",
                        bytes_read
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "<unknown>".to_string()),
                        truncated
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "<unknown>".to_string())
                    ))
                }
                LedgerEventKind::ToolExecutionDenied | LedgerEventKind::ToolExecutionFailed => {
                    let reason = payload
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!("{tool_id}: {status} reason={reason}"))
                }
                _ => None,
            }
        })
        .collect()
}

fn compact_next_workspace_read_output_for_prompt_budget(summary: &mut [String]) -> bool {
    let Some(latest_workspace_read_index) = summary
        .iter()
        .rposition(|entry| entry.starts_with("workspace.read: Completed"))
    else {
        return false;
    };
    let Some((_, entry)) = summary.iter_mut().enumerate().find(|(index, entry)| {
        *index != latest_workspace_read_index
            && entry.starts_with("workspace.read: Completed")
            && entry.contains(" output_preview=")
            && !entry.contains(PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT)
    }) else {
        return false;
    };
    let Some((metadata, _)) = entry.split_once(" output_preview=") else {
        return false;
    };
    *entry = format!("{metadata} output_preview={PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT}");
    true
}

fn format_mcp_tool_execution_summary(
    tool_id: &str,
    status: &str,
    mcp: &serde_json::Value,
) -> Option<String> {
    let result_fingerprint = mcp.get("result_fingerprint")?.as_str()?;
    let is_error = mcp
        .get("is_error")
        .and_then(|value| value.as_bool())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let content_item_count = mcp
        .get("content_item_count")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let materialized_content_item_count = mcp
        .get("materialized_content_item_count")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let content_truncated = mcp
        .get("content_truncated")
        .and_then(|value| value.as_bool())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let text_chars = mcp
        .get("text_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let materialized_text_chars = mcp
        .get("materialized_text_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let mut lines = vec![format!(
        "{tool_id}: {status} result_fingerprint={result_fingerprint} is_error={is_error} content_item_count={content_item_count} materialized_content_item_count={materialized_content_item_count} text_chars={text_chars} materialized_text_chars={materialized_text_chars} content_truncated={content_truncated}"
    )];
    let content_items = mcp
        .get("content_items")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(format_mcp_result_context_item)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !content_items.is_empty() {
        lines.push("untrusted_mcp_result_context:".to_string());
        lines.extend(content_items.into_iter().map(|item| format!("  {item}")));
    }
    Some(lines.join("\n"))
}

fn format_git_tool_execution_summary(
    tool_id: &str,
    status: &str,
    git: &serde_json::Value,
) -> Option<String> {
    let result_fingerprint = git.get("result_fingerprint")?.as_str()?;
    let operation = git
        .get("operation")
        .and_then(|value| value.as_str())
        .unwrap_or("<unknown>");
    let summary_line_count = git
        .get("summary_line_count")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let materialized_summary_line_count = git
        .get("materialized_summary_line_count")
        .and_then(|value| value.as_u64())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let output_truncated = git
        .get("output_truncated")
        .and_then(|value| value.as_bool())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "<unknown>".to_string());
    let current_head = git
        .get("current_head")
        .and_then(|value| value.as_str())
        .unwrap_or("<unknown>");
    let mut lines = vec![format!(
        "{tool_id}: {status} operation={operation} result_fingerprint={result_fingerprint} current_head={current_head} summary_line_count={summary_line_count} materialized_summary_line_count={materialized_summary_line_count} output_truncated={output_truncated}"
    )];
    let summary_lines = git
        .get("summary_lines")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .enumerate()
                .filter_map(|(index, value)| {
                    value
                        .as_str()
                        .map(|text| format!("- line_index={index} text={text}"))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !summary_lines.is_empty() {
        lines.push("untrusted_git_result_context:".to_string());
        lines.extend(summary_lines.into_iter().map(|item| format!("  {item}")));
    }
    Some(lines.join("\n"))
}

fn format_mcp_result_context_item(item: &serde_json::Value) -> Option<String> {
    let index = item.get("index").and_then(|value| value.as_u64())?;
    let item_type = item.get("type")?.as_str()?;
    if item_type == "text" {
        let text = item.get("text")?.as_str()?;
        let text_chars = item
            .get("text_chars")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let materialized_text_chars = item
            .get("materialized_text_chars")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let truncated = item
            .get("truncated")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        Some(format!(
            "- index={index} type=text text_chars={text_chars} materialized_text_chars={materialized_text_chars} truncated={truncated} text={text}"
        ))
    } else {
        Some(format!(
            "- index={index} type={item_type} unsupported=true text=<not_materialized>"
        ))
    }
}

fn format_subtask_orchestration_summary(events: &[LedgerEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| {
            let payload = event.payload.as_ref()?;
            match event.kind {
                LedgerEventKind::SubtaskOrchestrationQueued => {
                    let subtask_id = payload
                        .get("subtask_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let status = payload
                        .get("status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let tool_id = payload
                        .get("tool_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let queue_position = payload
                        .get("queue_position")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let execution_enabled = payload
                        .get("execution_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let mut fields = vec![format!(
                        "{subtask_id}: {status} tool_id={tool_id} queue_position={queue_position} execution_enabled={execution_enabled}"
                    )];
                    if let Some(goal) = payload
                        .get("requested_goal_preview")
                        .and_then(|value| value.as_str())
                    {
                        fields.push(format!("requested_goal_preview={goal}"));
                    }
                    if let Some(mode_id) =
                        payload.get("requested_mode_id").and_then(|value| value.as_str())
                    {
                        fields.push(format!("requested_mode_id={mode_id}"));
                    }
                    Some(fields.join(" "))
                }
                LedgerEventKind::SubtaskHandoffPrepared => {
                    let handoff_id = payload
                        .get("handoff_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let status = payload
                        .get("status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let execution_enabled = payload
                        .get("execution_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{handoff_id}: {status} queued_count={queued_count} execution_enabled={execution_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskSchedulerReadinessRecorded => {
                    let readiness_id = payload
                        .get("readiness_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let readiness_status = payload
                        .get("readiness_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let handoff_count = payload
                        .get("handoff_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{readiness_id}: {readiness_status} handoff_count={handoff_count} queued_count={queued_count} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchPlanPrepared => {
                    let plan_id = payload
                        .get("plan_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_plan_status = payload
                        .get("dispatch_plan_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let readiness_count = payload
                        .get("readiness_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{plan_id}: {dispatch_plan_status} readiness_count={readiness_count} queued_count={queued_count} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchContractPrepared => {
                    let contract_id = payload
                        .get("contract_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_contract_status = payload
                        .get("dispatch_contract_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let plan_count = payload
                        .get("plan_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let eligibility_status = payload
                        .get("eligibility_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{contract_id}: {dispatch_contract_status} plan_count={plan_count} queued_count={queued_count} eligibility_status={eligibility_status} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchAdmissionEvaluated => {
                    let admission_id = payload
                        .get("admission_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let admission_status = payload
                        .get("admission_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let contract_count = payload
                        .get("contract_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let execution_gate_status = payload
                        .get("execution_gate_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{admission_id}: {admission_status} contract_count={contract_count} queued_count={queued_count} execution_gate_status={execution_gate_status} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchReadinessSnapshotRecorded => {
                    let snapshot_id = payload
                        .get("snapshot_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let readiness_status = payload
                        .get("readiness_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let admission_count = payload
                        .get("admission_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let scheduler_handoff_status = payload
                        .get("scheduler_handoff_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let fingerprint_input_count = payload
                        .get("fingerprint_input_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{snapshot_id}: {readiness_status} admission_count={admission_count} queued_count={queued_count} scheduler_handoff_status={scheduler_handoff_status} dispatch_enabled={dispatch_enabled} fingerprint_input_count={fingerprint_input_count} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatcherGuardVerdictRecorded => {
                    let guard_id = payload
                        .get("guard_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let guard_status = payload
                        .get("guard_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let snapshot_count = payload
                        .get("snapshot_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let queued_count = payload
                        .get("queued_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let handoff_preflight_status = payload
                        .get("handoff_preflight_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let snapshot_validity_status = payload
                        .get("snapshot_validity_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{guard_id}: {guard_status} snapshot_count={snapshot_count} queued_count={queued_count} handoff_preflight_status={handoff_preflight_status} dispatch_enabled={dispatch_enabled} snapshot_validity_status={snapshot_validity_status} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchDecisionRecorded => {
                    let decision_id = payload
                        .get("decision_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let decision_status = payload
                        .get("decision_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let guard_count = payload
                        .get("guard_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let candidate_status = payload
                        .get("candidate_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_candidate_count = payload
                        .get("dispatch_candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let eligible_candidate_count = payload
                        .get("eligible_candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{decision_id}: {decision_status} guard_count={guard_count} candidate_status={candidate_status} dispatch_candidate_count={dispatch_candidate_count} eligible_candidate_count={eligible_candidate_count} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchCandidateManifestRecorded => {
                    let manifest_id = payload
                        .get("manifest_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let manifest_status = payload
                        .get("manifest_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let decision_count = payload
                        .get("decision_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let candidate_count = payload
                        .get("candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let blocked_candidate_count = payload
                        .get("blocked_candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let eligible_candidate_count = payload
                        .get("eligible_candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{manifest_id}: {manifest_status} decision_count={decision_count} candidate_count={candidate_count} blocked_candidate_count={blocked_candidate_count} eligible_candidate_count={eligible_candidate_count} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::SubtaskDispatchHandoffEnvelopeRecorded => {
                    let handoff_envelope_id = payload
                        .get("handoff_envelope_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let handoff_envelope_status = payload
                        .get("handoff_envelope_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let manifest_count = payload
                        .get("manifest_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let candidate_count = payload
                        .get("candidate_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let handoff_ticket_count = payload
                        .get("handoff_ticket_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let replay_guard_status = payload
                        .get("replay_guard_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let dispatch_enabled = payload
                        .get("dispatch_enabled")
                        .and_then(|value| value.as_bool())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let next_action = payload
                        .get("next_action")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    Some(format!(
                        "{handoff_envelope_id}: {handoff_envelope_status} manifest_count={manifest_count} candidate_count={candidate_count} handoff_ticket_count={handoff_ticket_count} replay_guard_status={replay_guard_status} dispatch_enabled={dispatch_enabled} next_action={next_action}"
                    ))
                }
                LedgerEventKind::ParentJoinContinuationFingerprintConsumed => {
                    let parent_join_continuation_status = payload
                        .get("parent_join_continuation_status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let child_completion_fingerprint = payload
                        .get("child_completion_fingerprint")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let child_completion_child_count = payload
                        .get("child_completion_child_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    let fingerprint_input_count = payload
                        .get("fingerprint_input_count")
                        .and_then(|value| value.as_u64())
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    Some(format!(
                        "parent_join_continuation: {parent_join_continuation_status} child_completion_fingerprint={child_completion_fingerprint} child_completion_child_count={child_completion_child_count} fingerprint_input_count={fingerprint_input_count}"
                    ))
                }
                _ => None,
            }
        })
        .collect()
}

fn format_verification_recovery_diagnostics_summary(task: &TaskRecord) -> Vec<String> {
    let Some(provenance) = task.verification_recovery_provenance.as_ref() else {
        return Vec::new();
    };
    provenance
        .bounded_cargo_diagnostics
        .iter()
        .map(|diagnostic| {
            let path = diagnostic
                .workspace_relative_path
                .as_deref()
                .unwrap_or("<unknown>");
            let line = diagnostic
                .line
                .map(|value| value.to_string())
                .unwrap_or_else(|| "<unknown>".to_string());
            let column = diagnostic
                .column
                .map(|value| value.to_string())
                .unwrap_or_else(|| "<unknown>".to_string());
            let code = diagnostic.code.as_deref().unwrap_or("<none>");
            format!(
                "{path}:{line}:{column} tool_id={} check_id={} kind={} severity={} code={} truncated={}",
                diagnostic.tool_id,
                diagnostic.check_id,
                diagnostic.diagnostic_kind,
                diagnostic.severity,
                code,
                diagnostic.truncated
            )
        })
        .collect()
}

fn format_context_window_summary(summary: &ContextWindowSummary) -> String {
    format!(
        "total_events: {}\nincluded_events: {}\nomitted_events: {}\nmax_events: {}\nfirst_included_event: {}\nlast_included_event: {}",
        summary.total_events,
        summary.included_events,
        summary.omitted_events,
        summary.max_events,
        summary
            .first_included_event
            .as_deref()
            .unwrap_or("<none>"),
        summary
            .last_included_event
            .as_deref()
            .unwrap_or("<none>")
    )
}

fn format_selected_index_context(context: &SelectedIndexPromptContext) -> String {
    format!(
        "prompt_context_id: {}\nsource_event_id: {}\nquery_id: {}\nselection_id: {}\nselection_fingerprint: {}\nsnapshot_fingerprint: {}\npath: {}\nfile_kind: {}\nbytes_read: {}\ncontent_sha256: {}\ncontent:\n{}",
        context.prompt_context_id,
        context.source_event_id,
        context.query_id,
        context.selection_id,
        context.selection_fingerprint,
        context.snapshot_fingerprint,
        context.path,
        context.file_kind,
        context.bytes_read,
        context.content_sha256,
        context.content
    )
}

fn format_verification_recovery_context(
    context: &VerificationRecoveryContextPromptContext,
) -> String {
    format!(
        "context_read_id: {}\nsource_task_id: {}\nsource_run_id: {}\nrecovery_task_id: {}\nrecovery_run_id: {}\nfailure_fingerprint: {}\ndiagnostic_index: {}\ntool_id: {}\ncheck_id: {}\ndiagnostic_kind: {}\nread_path_fingerprint: {}\nline: {}\ncolumn: {}\nexcerpt_start_line: {}\nexcerpt_end_line: {}\nexcerpt_bytes: {}\nexcerpt_sha256: {}\nexcerpt_truncated: {}\nexcerpt:\n{}",
        context.context_read_id,
        context.source_task_id,
        context.source_run_id,
        context.recovery_task_id,
        context.recovery_run_id,
        context.failure_fingerprint,
        context.diagnostic_index,
        context.tool_id,
        context.check_id,
        context.diagnostic_kind,
        context.read_path_fingerprint,
        context.line.map(|line| line.to_string()).unwrap_or_else(|| "<none>".to_string()),
        context.column.map(|column| column.to_string()).unwrap_or_else(|| "<none>".to_string()),
        context.excerpt_start_line,
        context.excerpt_end_line,
        context.excerpt_bytes,
        context.excerpt_sha256,
        context.excerpt_truncated,
        context.excerpt
    )
}

pub struct PromptBuilder;

impl PromptBuilder {
    pub fn build(input: PromptBuildInput) -> PromptView {
        let mode_id = input.mode_id.as_deref().unwrap_or("<none>");
        let mode_policy_summary = input
            .mode_policy_summary
            .unwrap_or_else(|| "Mode Policy:\n<unresolved>".to_string());
        let mode_instruction_material = input
            .mode_instruction_material
            .unwrap_or_else(|| "Mode Instructions:\n<unresolved>".to_string());
        let permission_checks = if input.permission_summary.is_empty() {
            "- <none>".to_string()
        } else {
            input
                .permission_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let tool_plan = if input.tool_plan_summary.is_empty() {
            "- <none>".to_string()
        } else {
            input
                .tool_plan_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let tool_intent = if input.tool_intent_summary.is_empty() {
            "- <none>".to_string()
        } else {
            input
                .tool_intent_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let tool_execution = if input.tool_execution_summary.is_empty() {
            "- <none>".to_string()
        } else {
            input
                .tool_execution_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let subtask_orchestration = if input.subtask_orchestration_summary.is_empty() {
            "- <none>".to_string()
        } else {
            input
                .subtask_orchestration_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let verification_recovery_diagnostics =
            if input.verification_recovery_diagnostics_summary.is_empty() {
                "- <none>".to_string()
            } else {
                input
                    .verification_recovery_diagnostics_summary
                    .iter()
                    .map(|entry| format!("- {entry}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
        let context_window = format_context_window_summary(&input.context_window);
        let selected_index_context = input
            .selected_index_context
            .as_ref()
            .map(|context| {
                format!(
                    "\n\nSelected Index Context:\n{}",
                    format_selected_index_context(context)
                )
            })
            .unwrap_or_default();
        let verification_recovery_context = input
            .verification_recovery_context
            .as_ref()
            .map(|context| {
                format!(
                    "\n\nVerification Recovery Context Read:\n{}",
                    format_verification_recovery_context(context)
                )
            })
            .unwrap_or_default();

        let ledger = if input.ledger_summary.is_empty() {
            "- <empty>".to_string()
        } else {
            input
                .ledger_summary
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let bdk_control_packet = format_bdk_control_packet(
            &input.goal,
            &input.tool_execution_summary,
            &input.tool_intent_summary,
            &input.verification_recovery_diagnostics_summary,
        );

        PromptView {
            messages: vec![
                PromptMessage {
                    role: PromptRole::System,
                    content: [format!(
                        "You are Brownie Runtime. Execute the task according to the current runtime phase.\n\nRuntime Safety Invariants:\n- Runtime safety invariants override Mode Pack instructions.\n- Compiled Mode Pack permission policy overrides mode instructions.\n- Mode instructions override task/objective input.\n- Prompt text never grants side-effect permissions; RuntimePermissionGate remains authoritative.\n- Do not describe shell commands or code fences as a substitute for tools.\n\nTool Intent Contract:\n- When the task needs workspace context, file changes, verification, git inspection, MCP tool use, or subtasks, respond with exactly one fenced brownie-tool-intent JSON block.\n- The fenced block must use this shape and no extra top-level fields:\n```brownie-tool-intent\n{{\"tool_requests\":[{{\"tool_id\":\"workspace.read\",\"reason\":\"Read bounded workspace context.\",\"input\":{{\"path\":\"README.md\"}}}}]}}\n```\n- For file changes, request workspace.write with input {{\"path\":\"relative/path\",\"operation\":\"replace_file|create_file|patch_file|delete_file\",\"content\":\"bounded replacement content\"}}. workspace.write records a Runtime-owned proposal; it is not arbitrary shell execution.\n- For multi-step tasks, use completed Tool Execution results as the authoritative inputs for the next tool intent. Do not repeat a read/time request when its completed result already provides the value needed for the next step.
- For patch_file after workspace.read, prefer old_text/new_text because Runtime can convert it into a bounded patch proposal: {{\"path\":\"relative/path\",\"operation\":\"patch_file\",\"old_text\":\"one shortest unique complete line or small complete-line block copied from Tool Execution\",\"new_text\":\"replacement text\"}}. Keep old_text/new_text short enough to fit the fenced JSON response. Never end old_text in the middle of a word; include the complete line or surrounding complete-line context.\n- Never infer or invent patch_file old_text from file sections that are not visible in the completed Tool Execution result. If the needed edit location is outside the visible workspace.read result, request workspace.write for `.brownie/todo.md` to replace the selected TODO with a smaller context-bounded follow-up TODO naming the exact symbol, section, test, or evidence file to read next.\n- If using content for patch_file, content must be a valid unified diff beginning with --- a/path, +++ b/path, and @@ hunk headers.\n- If a Tool Execution denies a duplicate workspace.read, the next assistant response for a file-changing task must request workspace.write. Do not request another workspace.read for that path.\n- For file-changing goals, do not finish or answer directly until you have requested workspace.write for the intended change or a `.brownie/todo.md` refinement when the visible read result is insufficient for a safe patch.\n- For line-append file changes, request workspace.read and any needed time.now value together in the same first tool intent, then compose the bounded replacement or patch content and request workspace.write in the second pass. For bounded task steps that need current time, prefer time.now. Do not use process.exec for date, echo, printf, sleep, or waiting.\n- Brownie owns TODO decomposition. When the live TODO queue (`.brownie/todo.md`, or legacy `todo.md` when explicitly selected) selects a TODO that is too large, blocked, missing required evidence, or not safely implementable in the current tool plan, request workspace.write to replace that TODO with one or more smaller implementable TODOs or a concrete blocker TODO. Do not keep rereading the TODO queue, README, or overview files instead of decomposing the selected TODO.\n- For release evidence or Git inspection, use allowed dedicated tools such as git.status and git.diff instead of process.exec. git.diff input must be {{}} or bounded boolean hints only, such as {{\"staged\":false,\"unstaged\":true,\"untracked\":false}}; never pass path, cwd, command, branch, ref, or revision to git.diff. If required workflow, artifact, or external evidence is unavailable through allowed tools, request workspace.write to refine the live TODO queue with the concrete blocker or follow-up TODO instead of failing silently.\n- Only request tools that appear as allowed in the Tool Plan.\n- If the Tool Plan omits a tool or marks it denied, do not request that tool.\n- If no tool is needed, answer directly without a brownie-tool-intent block.\n\nCompiled Mode Pack Policy:\n{mode_policy_summary}\n\nCompiled Mode Pack Instructions:\n{mode_instruction_material}"
                    ), "\n\nBounded Leaf Override:\n- When the selected TODO is already a bounded leaf with explicit patch targets, never replace it through `.brownie/todo.md` merely because a required hunk is outside the visible workspace.read result.\n- For that bounded leaf, request one safe workspace.write restricted to its selected target when possible; otherwise report a concrete external/owner blocker naming the missing fact.\n- The TODO-refinement and decomposition instructions apply only to a selected TODO that is not already a bounded leaf. This override takes precedence over any earlier prompt text that would refine a bounded leaf.".to_string()].concat(),
                },
                PromptMessage {
                    role: PromptRole::User,
                    content: format!(
                        "Task ID: {}\nRun ID: {}\nMode ID: {}\n\nBDK Control Packet:\n{}\n\nPermission Checks:\n{}\n\nTool Plan:\n{}\n\nAssistant Tool Intent:\n{}\n\nTool Execution:\n{}{}{}\n\nSubtask Orchestration:\n{}\n\nVerification Recovery Diagnostics:\n{}\n\nContext Window:\n{}\n\nGoal:\n{}\n\nLedger:\n{}",
                        input.task_id, input.run_id, mode_id, bdk_control_packet, permission_checks, tool_plan, tool_intent, tool_execution, selected_index_context, verification_recovery_context, subtask_orchestration, verification_recovery_diagnostics, context_window, input.goal, ledger
                    ),
                },
            ],
        }
    }
}

fn format_bdk_control_packet(
    goal: &str,
    tool_execution_summary: &[String],
    tool_intent_summary: &[String],
    verification_recovery_diagnostics_summary: &[String],
) -> String {
    let required_workspace_read_offset =
        required_workspace_read_continuation_offset(tool_execution_summary);
    let state = infer_bdk_execution_state(
        goal,
        tool_execution_summary,
        tool_intent_summary,
        verification_recovery_diagnostics_summary,
    );
    let completed_reads = completed_workspace_read_count(tool_execution_summary);
    let range_continuation = matches!(state, BdkExecutionState::ContinueWorkspaceReadRange)
        .then_some(required_workspace_read_offset)
        .flatten()
        .map(|offset| format!("- required_workspace_read_offset_bytes: {offset}\n"))
        .unwrap_or_default();
    format!(
        "- state: {}\n- completed_workspace_reads: {}\n{range_continuation}- next_output: {}\n- efficiency_rule: {}",
        state.name(),
        completed_reads,
        state.next_output_contract(goal_selects_bounded_patch_leaf(goal)),
        state.efficiency_rule(goal_selects_bounded_patch_leaf(goal)),
    )
}

fn goal_selects_bounded_patch_leaf(goal: &str) -> bool {
    let Some((_, selected_todo_and_following_sections)) = goal.split_once("## Selected TODO")
    else {
        return false;
    };
    let selected_todo = selected_todo_and_following_sections
        .split("\n## ")
        .next()
        .unwrap_or(selected_todo_and_following_sections);

    selected_todo.contains("Patch only `") && !selected_todo.contains("Route: todo-decomposition")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BdkExecutionState {
    ContextPlan,
    ContinueWorkspaceReadRange,
    ImplementPatch,
    RepairPatch,
    TodoQueueRepair,
    OversizedWriteRecovery,
    DecomposeTodo,
    BlockerOrWrite,
    DirectAnswer,
}

impl BdkExecutionState {
    fn name(self) -> &'static str {
        match self {
            Self::ContextPlan => "context_plan",
            Self::ContinueWorkspaceReadRange => "continue_workspace_read_range",
            Self::ImplementPatch => "implement_patch",
            Self::RepairPatch => "repair_patch",
            Self::TodoQueueRepair => "todo_queue_repair",
            Self::OversizedWriteRecovery => "oversized_write_recovery",
            Self::DecomposeTodo => "decompose_todo",
            Self::BlockerOrWrite => "blocker_or_write",
            Self::DirectAnswer => "direct_answer",
        }
    }

    fn next_output_contract(self, bounded_leaf: bool) -> &'static str {
        match self {
            Self::ContextPlan => {
                "request one smallest exact workspace.read/git inspection step; avoid overview files unless named by the TODO"
            }
            Self::ContinueWorkspaceReadRange => {
                "request exactly one workspace.read for the already-read selected target with input.offset_bytes equal to required_workspace_read_offset_bytes. This required continuation takes precedence over general workspace.read prohibitions and is not a duplicate. Do not repeat the prior range, infer old_text from omitted content, request workspace.write, or edit `.brownie/todo.md` before this continuation completes. If Runtime denies this exact continuation range, report one concise stable runtime blocker instead of retrying it"
            }
            Self::ImplementPatch if bounded_leaf => {
                "workspace.read is forbidden for the next output because the target file was already read. Request exactly one tool request total: one bounded workspace.write patch_file for the named target file, and keep the entire fenced JSON comfortably below the Runtime parser limit. Use one hunk only; old_text must be exact complete lines copied from completed Tool Execution and must cover the smallest complete syntactic region for the requested replacement. Prefer one statement, declaration, or object entry over a whole function or file. If replacing a function signature, include that function body too; never replace only a signature with a large body. new_text must be the smallest complete syntactic replacement needed for this pass. Do not patch unrelated large setup/parsing functions unless the selected TODO names them. Do not emit unrelated helper blocks, multiple function additions, or multiple tool_requests in one response. If the change needs multiple hunks or multiple writes, patch one complete syntactic hunk only and leave the remaining work for a later loop. If the needed old_text is not visible or the complete hunk would exceed the fenced JSON budget, report a concrete external/owner blocker naming the missing fact; never patch `.brownie/todo.md` to re-split this bounded leaf and do not request workspace.read to copy old_text again"
            }
            Self::ImplementPatch => {
                "workspace.read is forbidden for the next output because the target file was already read. Request exactly one tool request total: one bounded workspace.write patch_file for the named target file, and keep the entire fenced JSON comfortably below the Runtime parser limit. Use one hunk only; old_text must be exact complete lines copied from completed Tool Execution and must cover the smallest complete syntactic region for the requested replacement. Prefer one statement, declaration, or object entry over a whole function or file. If replacing a function signature, include that function body too; never replace only a signature with a large body. new_text must be the smallest complete syntactic replacement needed for this pass. Do not patch unrelated large setup/parsing functions unless the selected TODO names them. Do not emit unrelated helper blocks, multiple function additions, or multiple tool_requests in one response. If the change needs multiple hunks or multiple writes, patch one complete syntactic hunk only and leave the remaining work for a later loop. If the needed old_text is not visible or the complete hunk would exceed the fenced JSON budget, patch `.brownie/todo.md` with a smaller context-bounded follow-up TODO; do not request workspace.read to copy old_text again"
            }
            Self::RepairPatch => {
                "request a bounded workspace.write repair to the target file that directly addresses the latest verification failure evidence. Do not patch `.brownie/todo.md` merely to avoid a concrete syntax/test failure after an implementation patch"
            }
            Self::TodoQueueRepair => {
                "request exactly one workspace.write patch_file for `.brownie/todo.md` using top-level `old_text` and `new_text` input fields; do not use `hunks` or `occurrence`. For self-source repair use one tiny complete-line replacement. For duplicate-only repair, use the exact duplicate block supplied by the focused repair context as old_text and an empty new_text; the runtime selects the duplicate occurrence after validating the top-level contract. Do not invent TODO block text or include Queue protocol, Base Phase Loop Prompt, unrelated headings, or implementation files"
            }
            Self::OversizedWriteRecovery if bounded_leaf => {
                "do not repeat the oversized or unfinished workspace.write. This is the one materially different recovery attempt: emit only one minimal fenced JSON tool intent, with no explanation, no whole-file/function replacement, and one small complete statement/declaration/object-entry hunk for the named target. Reuse completed workspace.read evidence and keep the input comfortably below the parser limit. If no complete bounded target hunk is visible, report a concrete external/owner blocker naming the missing fact. A second same-class parser rejection stops this task with durable diagnostics; never patch `.brownie/todo.md` to re-split this bounded leaf"
            }
            Self::OversizedWriteRecovery => {
                "do not repeat the oversized or unfinished workspace.write. This is the one materially different recovery attempt: emit only one minimal fenced JSON tool intent, with no explanation, no whole-file/function replacement, and one small complete statement/declaration/object-entry hunk for the named target. Reuse completed workspace.read evidence and keep the input comfortably below the parser limit. If no complete bounded target hunk is visible, request exactly one workspace.write patch_file for `.brownie/todo.md`: old_text must be the full selected TODO block, and new_text must contain exactly one smaller unchecked leaf TODO under the parser limit. The leaf must use a new unique TODO id and include `Route:`, `Source TODO:` referencing the selected TODO id, `Depends on:`, `Completion condition:`, `Forbidden changes:`, and `Verification:`. The leaf must name at most one target file and one verification command. new_text must not contain the selected TODO first line, selected TODO id, the original broad TODO title, multiple TODO items, or implementation patch content. A second same-class parser rejection stops this task with durable diagnostics"
            }
            Self::DecomposeTodo => {
                "request exactly one workspace.write patch_file to the live TODO queue (`.brownie/todo.md` unless the selected queue is legacy `todo.md`). old_text must be the full selected TODO block exactly as shown under `## Selected TODO`. new_text must contain only 1-2 short unchecked leaf TODOs under 1800 total characters. Each leaf must use this multi-line shape exactly: first line `- [ ] E-...: Patch only `path` ...:` or `- [ ] E-...: Blocker: ...`, then separate indented lines starting `Route:`, `Source TODO:`, `Depends on:`, `Completion condition:`, `Forbidden changes:`, and `Verification:`. Never copy the selected TODO first line, selected TODO id, `TODO-decompose-...`, or the broad source TODO title into new_text. Do not target any later TODO, do not keep the selected decomposition item pending, and do not use only the first line as old_text"
            }
            Self::BlockerOrWrite => {
                "workspace.read is forbidden for the next output. Prefer exactly one workspace.write create_file/replace_file/patch_file for the named target file. Only patch `.brownie/todo.md` when the target edit is genuinely impossible from the embedded context; that TODO patch must replace the selected TODO with exactly one short concrete follow-up/blocker TODO. If writing `.brownie/todo.md`, old_text must be the full selected TODO block shown in `## Selected TODO`, and new_text must be one unchecked leaf under 900 characters with a new unique TODO id, a different first line from the selected TODO, and separate `Route:`, `Source TODO:`, `Depends on:`, `Completion condition:`, `Forbidden changes:`, and `Verification:` lines. Never write `.brownie/todo.md` with new_text equal to old_text or keep the selected TODO id/first line. If Git state is needed, request git.status or git.diff with allowed input. Do not request workspace.read again"
            }
            Self::DirectAnswer => "answer directly without tool intent",
        }
    }

    fn efficiency_rule(self, bounded_leaf: bool) -> &'static str {
        match self {
            Self::ContextPlan => {
                "read one exact file first; move to implement_patch or a narrower follow-up instead of batching broad reads"
            }
            Self::ContinueWorkspaceReadRange => {
                "one non-repeated continuation range using required_workspace_read_offset_bytes is the only valid next step. Repeating the prior offset, emitting a patch from omitted content, or retrying a denied continuation is no progress"
            }
            Self::ImplementPatch => {
                "forbidden_next_tool=workspace.read; one_complete_syntactic_hunk_only; never replace only a function signature line with a multi-line function body; reuse completed read evidence; repeated read-only output, oversized JSON, or multi-hunk implementation output is no progress and must be replaced by one bounded workspace.write or one narrower TODO refinement"
            }
            Self::RepairPatch => {
                "use the failure excerpt as the primary context; do not rediscover unrelated files and do not decompose TODOs when a concrete target-file verification failure is available"
            }
            Self::TodoQueueRepair => {
                "repair the TODO queue before implementation work; use the smallest visible exact old_text/new_text hunk and avoid large replacement JSON"
            }
            Self::OversizedWriteRecovery if bounded_leaf => {
                "the previous workspace.write input exceeded parser limits; one smaller complete target hunk based on completed read evidence, or a concrete external/owner blocker when no complete hunk is visible, is progress. Re-splitting the bounded leaf through `.brownie/todo.md`, repeating the large patch, or multiple writes is no progress"
            }
            Self::OversizedWriteRecovery => {
                "the previous workspace.write input exceeded parser limits; one smaller complete target hunk based on completed read evidence, or one short leaf TODO only when the target hunk is not visible, is progress. Multiple writes, repeating the large patch, or keeping the selected broad TODO pending is no progress"
            }
            Self::DecomposeTodo => {
                "split the selected TODO shown in `## Selected TODO` only; new leaf TODOs replace the selected item. Repeating the selected TODO text, keeping `TODO-decompose-...`, jumping to a later queue item, or using partial old_text is no progress"
            }
            Self::BlockerOrWrite => {
                "forbidden_next_tool=workspace.read; target-file workspace.write is preferred. If emitting a TODO refinement, one compact schema-complete leaf with a new id is progress; repeating the selected TODO unchanged, keeping the same id/first line, omitting Source TODO, or producing an unfinished fence is no progress"
            }
            Self::DirectAnswer => "keep the response concise",
        }
    }
}

fn infer_bdk_execution_state(
    goal: &str,
    tool_execution_summary: &[String],
    tool_intent_summary: &[String],
    verification_recovery_diagnostics_summary: &[String],
) -> BdkExecutionState {
    let goal_lower = goal.to_lowercase();
    let phase_loop_state = extract_phase_loop_bdk_state(goal);
    let completed_reads = completed_workspace_read_count(tool_execution_summary);
    if goal_lower.contains("repair_override_target: `.brownie/todo.md`")
        || goal_lower.contains("todo_guard_repair_policy")
        || goal_lower.contains("guard:todo-decomposition")
        || goal_lower.contains("todo decomposition guard failed")
        || goal_lower.contains("duplicate unchecked todo id")
    {
        return BdkExecutionState::TodoQueueRepair;
    }
    if tool_intent_summary.iter().any(|entry| {
        (entry.contains("workspace.write: rejected")
            && (entry.contains("code=input_too_large")
                || entry.contains("input exceeds parser size limit")))
            || entry.contains("code=block_too_large")
            || entry.contains("code=missing_closing_fence")
    }) {
        return BdkExecutionState::OversizedWriteRecovery;
    }
    if workspace_read_denial_requires_git_or_todo_refinement(
        tool_execution_summary,
        tool_intent_summary,
    ) {
        return BdkExecutionState::BlockerOrWrite;
    }
    if goal_lower.contains("create_only_policy")
        || goal_lower.contains("create only `")
        || goal_lower.contains("create only `.brownie/")
    {
        return BdkExecutionState::BlockerOrWrite;
    }
    if required_workspace_read_continuation_offset(tool_execution_summary).is_some() {
        return BdkExecutionState::ContinueWorkspaceReadRange;
    }
    if goal_lower.contains("read_budget_repair_policy")
        || goal_lower.contains("workspace.read content is embedded below")
    {
        return BdkExecutionState::BlockerOrWrite;
    }
    if !verification_recovery_diagnostics_summary.is_empty()
        && !verification_recovery_diagnostics_summary
            .iter()
            .any(|entry| entry == "<none>")
    {
        return BdkExecutionState::RepairPatch;
    }
    if matches!(phase_loop_state.as_deref(), Some("decompose_todo"))
        && (goal_lower.contains("## selected todo\n\n- [ ] todo-decompose-")
            || goal_lower.contains("route: todo-decomposition"))
    {
        return BdkExecutionState::DecomposeTodo;
    }
    if task_goal_looks_like_workspace_edit(&goal_lower) && completed_reads > 0 {
        return BdkExecutionState::ImplementPatch;
    }
    if matches!(phase_loop_state.as_deref(), Some("decompose_todo")) {
        return BdkExecutionState::DecomposeTodo;
    }
    if matches!(
        phase_loop_state.as_deref(),
        Some("verify_or_repair" | "release_engineering" | "implement" | "documentation")
    ) {
        return BdkExecutionState::ContextPlan;
    }
    if goal_lower.contains("decompos")
        || goal_lower.contains("split")
        || goal_lower.contains("細分化")
        || goal_lower.contains("分割")
    {
        return BdkExecutionState::DecomposeTodo;
    }
    if task_goal_looks_like_workspace_edit(&goal_lower) || !tool_intent_summary.is_empty() {
        return BdkExecutionState::ContextPlan;
    }
    BdkExecutionState::DirectAnswer
}

fn extract_phase_loop_bdk_state(goal: &str) -> Option<String> {
    let mut in_bdk_packet = false;
    for line in goal.lines() {
        let trimmed = line.trim();
        if trimmed == "## BDK Execution Packet" {
            in_bdk_packet = true;
            continue;
        }
        if in_bdk_packet && trimmed.starts_with("## ") {
            return None;
        }
        if !in_bdk_packet {
            continue;
        }
        if let Some(raw_state) = trimmed.strip_prefix("- state:") {
            let state = raw_state.trim().trim_matches('`').trim().to_lowercase();
            if !state.is_empty() {
                return Some(state);
            }
        }
    }
    None
}

fn task_goal_looks_like_workspace_edit(goal_lower: &str) -> bool {
    [
        "write",
        "edit",
        "modify",
        "implement",
        "append",
        "create",
        "update",
        "delete",
        "workspace.write",
        "修正",
        "編集",
        "実装",
        "追記",
        "作成",
        "更新",
        "追加",
        "削除",
    ]
    .iter()
    .any(|needle| goal_lower.contains(needle))
}

fn workspace_read_denial_requires_git_or_todo_refinement(
    tool_execution_summary: &[String],
    tool_intent_summary: &[String],
) -> bool {
    tool_execution_summary
        .iter()
        .chain(tool_intent_summary.iter())
        .any(|entry| {
            if !entry.contains("workspace.read") {
                return false;
            }
            // Typed denial codes emitted by the Runtime take precedence over
            // prose matching. Every typed workspace.read denial code signals
            // the read was not admitted as progress, so the follow-up must go
            // through git evidence or todo refinement. The prose patterns
            // below remain only for ledger entries written before codes
            // existed (read compatibility).
            entry.contains("code=workspace_read_")
                || entry.contains("Duplicate workspace.read")
                || entry.contains("Additional workspace.read")
                || entry.contains("protected workspace path")
                || entry.contains("reading protected workspace paths is not allowed")
        })
}

fn completed_workspace_read_count(tool_execution_summary: &[String]) -> usize {
    tool_execution_summary
        .iter()
        .filter(|entry| entry.starts_with("workspace.read: Completed"))
        .count()
}

fn required_workspace_read_continuation_offset(tool_execution_summary: &[String]) -> Option<u64> {
    let latest_read = tool_execution_summary
        .iter()
        .rev()
        .find(|entry| entry.starts_with("workspace.read: Completed"))?;
    let metadata = latest_read
        .split_once(" output_preview=")
        .map(|(metadata, _)| metadata)
        .unwrap_or(latest_read);
    if !metadata
        .split_whitespace()
        .any(|field| field == "truncated=true")
    {
        return None;
    }

    metadata.split_whitespace().find_map(|field| {
        field
            .strip_prefix("bytes_end=")
            .and_then(|value| value.parse::<u64>().ok())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenBudget {
    pub max_prompt_chars: usize,
}

pub struct SlidingWindowTruncator;

impl SlidingWindowTruncator {
    pub fn truncate(prompt: PromptView, budget: TokenBudget) -> PromptView {
        let total_chars: usize = prompt
            .messages
            .iter()
            .map(|message| message.content.len())
            .sum();
        if total_chars <= budget.max_prompt_chars {
            return prompt;
        }

        let mut messages = Vec::new();
        for message in prompt.messages {
            let protected = matches!(message.role, PromptRole::System)
                || (matches!(message.role, PromptRole::User)
                    && message.content.contains("Goal:\n"));
            if protected {
                messages.push(message);
            }
        }

        PromptView { messages }
    }
}

fn prompt_char_count(prompt: &PromptView) -> usize {
    prompt
        .messages
        .iter()
        .map(|message| message.content.chars().count())
        .sum()
}

fn protected_prompt_char_count(prompt: &PromptView) -> usize {
    prompt
        .messages
        .iter()
        .filter(|message| {
            matches!(message.role, PromptRole::System)
                || (matches!(message.role, PromptRole::User) && message.content.contains("Goal:\n"))
        })
        .map(|message| message.content.chars().count())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use brownie_store::LedgerEventKind;

    fn task_record() -> TaskRecord {
        TaskRecord {
            execution_constraints: None,
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Ship Phase 1.2".into(),
            mode_id: Some("orchestrator".into()),
            status: brownie_protocol::TaskStatus::Running,
            parent_task_id: None,
            parent_run_id: None,
            source_candidate_id: None,
            source_handoff_envelope_id: None,
            source_handoff_envelope_fingerprint: None,
            source_intent_summary: None,
            recovery_cycle_provenance: None,
            verification_recovery_provenance: None,
            patch_apply_recovery_provenance: None,
            verification_recovery_retry_provenance: None,
            llm_provider_failure_retry_provenance: None,
            product_continuation_provenance: None,
            product_objective_continuation_provenance: None,
            product_loop_stop_recovery_provenance: None,
            headless_run_recovery_identity: None,
            runtime_deadline: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:01Z".into(),
        }
    }

    #[test]
    fn prompt_builder_builds_deterministic_messages() {
        let context_window = ContextWindowSummary {
            total_events: 2,
            included_events: 2,
            omitted_events: 0,
            max_events: MAX_LEDGER_CONTEXT_EVENTS,
            first_included_event: Some("TaskStarted".into()),
            last_included_event: Some("TaskRunning".into()),
        };
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Test goal".into(),
            mode_id: Some("orchestrator".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: orchestrator".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec!["TaskStarted".into(), "TaskRunning".into()],
        });

        assert_eq!(prompt.messages.len(), 2);
        assert_eq!(prompt.messages[0].role, PromptRole::System);
        assert!(prompt.messages[0].content.contains("Tool Intent Contract:"));
        assert!(prompt.messages[0]
            .content
            .contains("```brownie-tool-intent"));
        assert!(prompt.messages[0]
            .content
            .contains("workspace.write records a Runtime-owned proposal"));
        assert!(prompt.messages[0]
            .content
            .contains("For line-append file changes"));
        assert!(prompt.messages[0]
            .content
            .contains("For release evidence or Git inspection"));
        assert!(prompt.messages[0]
            .content
            .contains("Brownie owns TODO decomposition"));
        assert!(!prompt.messages[0].content.contains("workspace.append_line"));
        assert!(!prompt.messages[0].content.contains("runtime.sleep"));
        assert!(prompt.messages[0]
            .content
            .contains("Bounded Leaf Override:"));
        assert!(prompt.messages[0]
            .content
            .contains("never replace it through `.brownie/todo.md`"));
        assert_eq!(prompt.messages[1].role, PromptRole::User);
        assert!(prompt.messages[1].content.contains("Task ID: task_1"));
        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: direct_answer"));
        assert!(prompt.messages[1]
            .content
            .contains("- TaskStarted\n- TaskRunning"));
    }

    #[test]
    fn prompt_builder_moves_to_implement_patch_after_completed_read() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Implement update to README.md".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![
                "workspace.read: Completed bytes_read=42 truncated=false output_preview=\"bounded\""
                    .into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: implement_patch"));
        assert!(prompt.messages[1]
            .content
            .contains("completed_workspace_reads: 1"));
        assert!(prompt.messages[1]
            .content
            .contains("complete syntactic region"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
        assert!(prompt.messages[1]
            .content
            .contains("forbidden_next_tool=workspace.read"));
        assert!(prompt.messages[1]
            .content
            .contains("one_complete_syntactic_hunk_only"));
        assert!(prompt.messages[1]
            .content
            .contains("never replace only a signature with a large body"));
        assert!(prompt.messages[0]
            .content
            .contains("For patch_file after workspace.read, prefer old_text/new_text"));
        assert!(prompt.messages[0]
            .content
            .contains("Never infer or invent patch_file old_text"));
    }

    #[test]
    fn bdk_control_packet_requires_the_next_offset_after_a_truncated_read() {
        let packet = format_bdk_control_packet(
            "# Brownie Phase Loop Effective Prompt\n\n## Selected TODO\n\n- [ ] E-range: Patch only `scripts/target.mjs`.\n  Route: implementation.\n",
            &["workspace.read: Completed offset_bytes=0 bytes_read=65536 bytes_end=65536 bytes_total=131072 truncated=true output_preview=\"bounded\"".into()],
            &[],
            &[],
        );

        assert!(packet.contains("state: continue_workspace_read_range"));
        assert!(packet.contains("required_workspace_read_offset_bytes: 65536"));
        assert!(packet.contains("input.offset_bytes equal to required_workspace_read_offset_bytes"));
        assert!(packet.contains("Repeating the prior offset"));
        assert!(!packet.contains("workspace.read is forbidden"));
    }

    #[test]
    fn bdk_continuation_ignores_metadata_lookalikes_inside_workspace_read_output() {
        let summary = vec![
            "workspace.read: Completed bytes_read=42 truncated=false output_preview=\"source text says truncated=true bytes_end=65536\"".into(),
        ];

        assert_eq!(required_workspace_read_continuation_offset(&summary), None);
        let packet = format_bdk_control_packet(
            "# Brownie Phase Loop Effective Prompt\n\n## Selected TODO\n\n- [ ] E-range: Patch only `scripts/target.mjs`.\n  Route: implementation.\n",
            &summary,
            &[],
            &[],
        );
        assert!(!packet.contains("required_workspace_read_offset_bytes"));
        assert!(!packet.contains("continue_workspace_read_range"));
    }

    #[test]
    fn prompt_builder_honors_phase_loop_bdk_state_before_decomposition_keywords() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `verify_or_repair`\n- progress_policy: split work only if blocked\n\n## Selected TODO\n\n- [ ] E-08b: Fail closed on supply-chain scan and network failures:\n  Add tests proving scan command failures and network errors cannot be treated as success.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: context_plan"));
        assert!(!prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: decompose_todo"));
    }

    #[test]
    fn prompt_builder_prefers_implement_patch_after_phase_loop_leaf_read() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `decompose_todo`\n\n## Selected TODO\n\n- [ ] E-15b-provenance-collector: Patch only `scripts/release-supply-chain-artifact-evidence.mjs` to bind artifact evidence to one current clean source commit:\n  Source TODO: TODO-decompose-blocked-queue-71820ffb9fb9: Decompose the currently blocked Product Ready TODO queue into implementable leaf TODOs.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![
                "workspace.read: Completed bytes_read=42 truncated=false output_preview=\"bounded\""
                    .into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: implement_patch"));
        assert!(prompt.messages[1]
            .content
            .contains("completed_workspace_reads: 1"));
        assert!(prompt.messages[1]
            .content
            .contains("never patch `.brownie/todo.md` to re-split this bounded leaf"));
        assert!(prompt.messages[1]
            .content
            .contains("report a concrete external/owner blocker naming the missing fact"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
        assert!(!prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: decompose_todo"));
    }

    #[test]
    fn prompt_builder_keeps_decompose_todo_after_decomposition_request_read() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `decompose_todo`\n\n## Selected TODO\n\n- [ ] TODO-decompose-broad-todo-abc123: Decompose broad TODO `E-15e-release-contract-audit-phase-resync` into implementable leaf TODOs:\n  Route: todo-decomposition.\n  Source TODO: selected broad TODO.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![
                "workspace.read: Completed bytes_read=42 truncated=false output_preview=\"bounded\""
                    .into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: decompose_todo"));
        assert!(prompt.messages[1]
            .content
            .contains("new leaf TODOs replace the selected item"));
    }

    #[test]
    fn prompt_builder_forbids_initial_read_for_phase_loop_create_only_leaf() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `verify_or_repair`\n- create_only_policy: do not request `workspace.read` for the missing Create only target. Use `workspace.write` with a create-file operation or a patch that creates exactly the named file.\n\n## Selected TODO\n\n- [ ] E-15g-pr435-hygiene-evidence: Create only `.brownie/release-evidence/pr435-hygiene-evidence.json` to record the bounded PR #435 hygiene conclusion:\n  Route: release-ops.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: blocker_or_write"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.write create_file"));
        assert!(!prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: context_plan"));
    }

    #[test]
    fn prompt_builder_preserves_todo_queue_repair_after_todo_read() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `verify_or_repair`\n- repair_override_target: `.brownie/todo.md` is the only intended workspace.write target until `pnpm --workspace-root guard:todo-decomposition` passes.\n- todo_guard_repair_policy: repair `.brownie/todo.md` before any implementation work.\n\n## Selected TODO\n\n- [ ] E-15d-soak-section-collector: Patch only `scripts/release-runtime-operational-evidence.mjs`.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![
                "workspace.read: Completed bytes_read=16828 truncated=false output_preview=\"[workspace.read path=.brownie/todo.md]\""
                    .into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: todo_queue_repair"));
        assert!(prompt.messages[1]
            .content
            .contains("using top-level `old_text` and `new_text` input fields"));
        assert!(!prompt.messages[1]
            .content
            .contains("hunks:[{old_text,new_text,occurrence}"));
        assert!(prompt.messages[1].content.contains(
            "runtime selects the duplicate occurrence after validating the top-level contract"
        ));
        assert!(prompt.messages[1].content.contains(
            "Do not invent TODO block text or include Queue protocol, Base Phase Loop Prompt"
        ));
    }

    #[test]
    fn prompt_builder_stops_read_loop_after_duplicate_read_denial() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Implement update to README.md".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![
                "workspace.read: Denied reason=\"Duplicate workspace.read prevented progress\""
                    .into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: blocker_or_write"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
        assert!(prompt.messages[1]
            .content
            .contains("forbidden_next_tool=workspace.read"));
        assert!(prompt.messages[1]
            .content
            .contains("Never write `.brownie/todo.md` with new_text equal to old_text"));
        assert!(prompt.messages[1]
            .content
            .contains("target-file workspace.write is preferred"));
    }

    #[test]
    fn prompt_builder_redirects_after_protected_workspace_read_rejection() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Implement release evidence update after checking current Git state".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
                "git.status: allowed".into(),
                "git.diff: allowed".into(),
            ],
            tool_intent_summary: vec![
                "workspace.read: rejected reason=workspace.read input.path targets a protected workspace path.".into(),
            ],
            tool_execution_summary: vec![],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("BDK Control Packet:\n- state: blocker_or_write"));
        assert!(prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
        assert!(prompt.messages[1]
            .content
            .contains("request git.status or git.diff with allowed input"));
        assert!(prompt.messages[1].content.contains(
            "Only patch `.brownie/todo.md` when the target edit is genuinely impossible"
        ));
    }

    #[test]
    fn prompt_builder_retries_oversized_workspace_write_with_bounded_hunk() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `verify_or_repair`\n\n## Selected TODO\n\n- [ ] E-15d-soak-section-collector: Patch only `scripts/release-runtime-operational-evidence.mjs`.\n  Route: implementation.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![
                "workspace.write: rejected code=input_too_large reason=input exceeds parser size limit.".into(),
            ],
            tool_execution_summary: vec![
                "workspace.read: completed bytes_read=2000 truncated=false preview=\"const requiredSections = ['artifact_lifecycle', 'golden_journey_fixture', 'soak_test'];\"".into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("state: oversized_write_recovery"));
        assert!(prompt.messages[1]
            .content
            .contains("do not repeat the oversized or unfinished workspace.write"));
        assert!(prompt.messages[1]
            .content
            .contains("one materially different recovery attempt"));
        assert!(prompt.messages[1]
            .content
            .contains("one small complete statement/declaration/object-entry hunk"));
        assert!(prompt.messages[1]
            .content
            .contains("If no complete bounded target hunk is visible"));
        assert!(prompt.messages[1]
            .content
            .contains("never patch `.brownie/todo.md` to re-split this bounded leaf"));
        assert!(prompt.messages[1]
            .content
            .contains("A second same-class parser rejection stops this task"));
    }

    #[test]
    fn bounded_leaf_selection_ignores_decomposition_routes_in_queue_snapshots() {
        let goal = "# Brownie Phase Loop Effective Prompt\n\n## Selected TODO\n\n- [ ] E-23a: Patch only `scripts/release-local-artifact.mjs`.\n  Route: implementation.\n\n## TODO Queue Snapshot\n\n- [x] TODO-decompose-old: historical item.\n  Route: todo-decomposition.\n";

        assert!(goal_selects_bounded_patch_leaf(goal));
    }

    #[test]
    fn prompt_builder_prioritizes_oversized_write_over_later_read_denial() {
        let context_window = ContextWindowSummary::empty();
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "# Brownie Phase Loop Effective Prompt\n\n## BDK Execution Packet\n\n- state: `verify_or_repair`\n\n## Selected TODO\n\n- [ ] E-15d-soak-section-collector: Patch only `scripts/release-runtime-operational-evidence.mjs`.\n".into(),
            mode_id: Some("implementer".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: implementer".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![
                "workspace.read: allowed".into(),
                "workspace.write: allowed".into(),
            ],
            tool_intent_summary: vec![
                "workspace.write: rejected code=input_too_large reason=input exceeds parser size limit.".into(),
            ],
            tool_execution_summary: vec![
                "workspace.read: denied reason=Selected TODO says to patch only the target file.".into(),
            ],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(&context_window, None, usize::MAX),
            ledger_summary: vec![],
        });

        assert!(prompt.messages[1]
            .content
            .contains("state: oversized_write_recovery"));
        assert!(prompt.messages[1].content.contains(
            "Re-splitting the bounded leaf through `.brownie/todo.md`, repeating the large patch, or multiple writes is no progress"
        ));
        assert!(!prompt.messages[1]
            .content
            .contains("state: blocker_or_write"));
    }

    #[test]
    fn workspace_read_denial_detection_uses_typed_codes_without_prose() {
        // Typed denial codes alone (no prose phrases) must route follow-up to
        // git evidence or todo refinement.
        for code in [
            "workspace_read_constraint_denied",
            "workspace_read_budget_exhausted",
            "workspace_read_truncated_repeat",
            "workspace_read_additional_not_progress",
        ] {
            let entry = format!("workspace.read: denied code={code}");
            assert!(
                workspace_read_denial_requires_git_or_todo_refinement(&[], &[entry]),
                "typed code {code} must require git/todo refinement"
            );
        }
        // Non-read denials and allowed reads must not trigger refinement.
        assert!(!workspace_read_denial_requires_git_or_todo_refinement(
            &[],
            &["workspace.write: denied code=workspace_write_constraint_denied".into()]
        ));
        assert!(!workspace_read_denial_requires_git_or_todo_refinement(
            &[],
            &["workspace.read: allowed".into()]
        ));
        // Legacy prose-only entries keep working (read compatibility).
        assert!(workspace_read_denial_requires_git_or_todo_refinement(
            &[],
            &["workspace.read: denied reason=Additional workspace.read is not progress".into()]
        ));
    }

    #[test]
    fn tool_intent_summary_includes_typed_code_for_permission_checked_denials() {
        let event = LedgerEvent {
            event_id: "event_1".into(),
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            kind: LedgerEventKind::ToolIntentPermissionChecked,
            timestamp: "2026-01-01T00:00:00Z".into(),
            payload: Some(serde_json::json!({
                "tool_id": "workspace.read",
                "allowed": false,
                "code": "workspace_read_additional_not_progress",
            })),
            payload_envelope: None,
        };
        let summary = format_tool_intent_summary(&[event]);
        assert_eq!(
            summary,
            vec!["workspace.read: denied code=workspace_read_additional_not_progress"]
        );
    }

    #[test]
    fn prompt_builder_includes_selected_index_context_when_provided() {
        let selected_index_context = SelectedIndexPromptContext {
            prompt_context_id: "ctx_0123456789abcdef".into(),
            source_event_id: "event_9".into(),
            query_id: "query_0123456789abcdef".into(),
            selection_id: "selection_0123456789abcdef".into(),
            selection_fingerprint: format!("sha256:{}", "a".repeat(64)),
            snapshot_fingerprint: format!("sha256:{}", "b".repeat(64)),
            path: "src/runtime/query.rs".into(),
            file_kind: "Rust".into(),
            bytes_read: 25,
            content_char_count: 21,
            materialized_content_char_count: 21,
            content_truncated_for_prompt: false,
            content_sha256: format!("sha256:{}", "c".repeat(64)),
            content: "pub fn selected() {}\n".into(),
        };
        let context_window = ContextWindowSummary {
            total_events: 2,
            included_events: 2,
            omitted_events: 0,
            max_events: MAX_LEDGER_CONTEXT_EVENTS,
            first_included_event: Some("TaskStarted".into()),
            last_included_event: Some("TaskRunning".into()),
        };
        let prompt = PromptBuilder::build(PromptBuildInput {
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            goal: "Use selected code context".into(),
            mode_id: Some("orchestrator".into()),
            mode_policy_summary: Some("Mode Policy:\nmode_id: orchestrator".into()),
            mode_instruction_material: Some("Mode Instructions:\n<none>".into()),
            permission_summary: vec![],
            tool_plan_summary: vec![],
            tool_intent_summary: vec![],
            tool_execution_summary: vec![],
            subtask_orchestration_summary: vec![],
            verification_recovery_diagnostics_summary: vec![],
            selected_index_context: Some(selected_index_context.clone()),
            verification_recovery_context: None,
            context_window: context_window.clone(),
            context_budget: ContextBudgetSummary::unrequested(
                &context_window,
                Some(&selected_index_context),
                usize::MAX,
            ),
            ledger_summary: vec!["TaskStarted".into(), "TaskRunning".into()],
        });

        assert!(prompt.messages[1]
            .content
            .contains("Selected Index Context:"));
        assert!(prompt.messages[1]
            .content
            .contains("source_event_id: event_9"));
        assert!(prompt.messages[1]
            .content
            .contains("path: src/runtime/query.rs"));
        assert!(prompt.messages[1].content.contains("pub fn selected() {}"));
    }

    #[test]
    fn context_materializer_includes_task_goal_and_ledger_summary() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::TaskStarted,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: None,
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(materialized.goal, "Ship Phase 1.2");
        assert_eq!(materialized.ledger_summary, vec!["TaskStarted"]);
        assert_eq!(materialized.context_window.total_events, 1);
        assert_eq!(materialized.context_window.included_events, 1);
        assert_eq!(materialized.context_window.omitted_events, 0);
        assert_eq!(
            materialized.mode_policy_summary,
            Some("Mode Policy:\n<unresolved>".into())
        );
        assert_eq!(
            materialized.mode_instruction_material,
            Some("Mode Instructions:\n<unresolved>".into())
        );
    }

    #[test]
    fn context_materializer_includes_bounded_verification_recovery_diagnostics() {
        let mut task = task_record();
        task.verification_recovery_provenance =
            Some(brownie_protocol::VerificationRecoveryProvenance {
                source_task_id: "task_source".into(),
                source_run_id: "run_source".into(),
                failure_fingerprint: "sha256:abc".into(),
                required_verifier_count: 1,
                passed_verifier_count: 0,
                failed_verifier_count: 1,
                failed_verifier_tool_ids: vec!["verification.cargo_check".into()],
                failure_reasons: vec!["verification.cargo_check:Failed".into()],
                bounded_cargo_diagnostics: vec![brownie_protocol::BoundedCargoDiagnostic {
                    tool_id: "verification.cargo_check".into(),
                    check_id: "cargo_check".into(),
                    diagnostic_kind: "compile_error".into(),
                    severity: "error".into(),
                    code: Some("E0412".into()),
                    test_name_hash: None,
                    workspace_relative_path: Some("src/lib.rs".into()),
                    line: Some(7),
                    column: Some(12),
                    truncated: false,
                }],
            });
        let materialized = ContextMaterializer::materialize(ContextMaterializerInput {
            task,
            ledger_events: vec![],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        });

        assert_eq!(
            materialized.verification_recovery_diagnostics_summary,
            vec![
                "src/lib.rs:7:12 tool_id=verification.cargo_check check_id=cargo_check kind=compile_error severity=error code=E0412 truncated=false"
            ]
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1]
            .content
            .contains("Verification Recovery Diagnostics:"));
        assert!(prompt.messages[1].content.contains("src/lib.rs:7:12"));
        assert!(!prompt.messages[1].content.contains("MissingType"));
    }

    #[test]
    fn context_materializer_bounds_ledger_summary_to_recent_events() {
        let kinds = [
            LedgerEventKind::TaskStarted,
            LedgerEventKind::ModeResolved,
            LedgerEventKind::PermissionChecked,
            LedgerEventKind::ToolPlanned,
            LedgerEventKind::ToolPermissionChecked,
            LedgerEventKind::ToolPlanApproved,
            LedgerEventKind::AgentLoopStarted,
            LedgerEventKind::PromptBuilt,
            LedgerEventKind::LlmRequestCreated,
            LedgerEventKind::LlmResponseReceived,
            LedgerEventKind::ToolIntentParsed,
            LedgerEventKind::ToolIntentPermissionChecked,
            LedgerEventKind::ToolExecutionRequested,
            LedgerEventKind::ToolExecutionCompleted,
            LedgerEventKind::TaskCompleted,
        ];
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: kinds
                .iter()
                .enumerate()
                .map(|(index, kind)| LedgerEvent {
                    event_id: format!("event_{index}"),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: kind.clone(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                    payload: None,
                    payload_envelope: None,
                })
                .collect(),
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(materialized.context_window.total_events, kinds.len());
        assert_eq!(
            materialized.context_window.included_events,
            MAX_LEDGER_CONTEXT_EVENTS
        );
        assert_eq!(materialized.context_window.omitted_events, 3);
        assert_eq!(materialized.ledger_summary.len(), MAX_LEDGER_CONTEXT_EVENTS);
        assert_eq!(materialized.ledger_summary.first().unwrap(), "ToolPlanned");
        assert_eq!(materialized.ledger_summary.last().unwrap(), "TaskCompleted");
        assert!(!materialized
            .ledger_summary
            .contains(&"TaskStarted".to_string()));

        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1].content.contains("Context Window:"));
        assert!(prompt.messages[1].content.contains("omitted_events: 3"));
        assert!(prompt.messages[1]
            .content
            .contains("first_included_event: ToolPlanned"));
    }

    #[test]
    fn context_materializer_shrinks_ledger_to_fit_prompt_budget() {
        let events = [
            LedgerEventKind::TaskStarted,
            LedgerEventKind::PermissionChecked,
            LedgerEventKind::ToolPlanned,
            LedgerEventKind::ToolIntentParsed,
            LedgerEventKind::ToolExecutionRequested,
            LedgerEventKind::ToolExecutionCompleted,
        ]
        .iter()
        .enumerate()
        .map(|(index, kind)| LedgerEvent {
            event_id: format!("event_{index}"),
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            kind: kind.clone(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            payload: None,
            payload_envelope: None,
        })
        .collect::<Vec<_>>();
        let empty_ledger_prompt =
            PromptBuilder::build(ContextMaterializer::materialize(ContextMaterializerInput {
                task: task_record(),
                ledger_events: vec![],
                child_completion_summaries: vec![],
                selected_index_context: None,
                verification_recovery_context: None,
                context_budget: None,
            }));
        let budget = prompt_char_count(&empty_ledger_prompt) + 40;

        let materialized = ContextMaterializer::materialize(ContextMaterializerInput {
            task: task_record(),
            ledger_events: events.clone(),
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: Some(ContextBudget {
                max_prompt_chars: budget,
                max_ledger_events: events.len(),
                max_selected_index_chars: 0,
            }),
        });

        assert!(materialized.context_budget.prompt_within_budget);
        assert!(materialized.ledger_summary.len() < events.len());
        assert_eq!(
            materialized.context_window.omitted_events,
            events.len() - materialized.ledger_summary.len()
        );
        assert_eq!(
            materialized.context_window.included_events,
            materialized.ledger_summary.len()
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt_char_count(&prompt) <= budget);
    }

    #[test]
    fn context_materializer_includes_mode_policy_summary_from_ledger() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ModeResolved,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "mode_id": "orchestrator",
                    "display_name": "Orchestrator",
                    "permissions": {
                        "read_only": true,
                        "workspace_write": false,
                        "process_exec": false,
                        "network_access": false,
                        "service_control": false,
                        "destructive": false,
                        "can_spawn_subtasks": true,
                        "codebase_index": true,
                        "mcp_tool_access": true
                    },
                    "workspace_write_scopes": [{
                        "file_regex": "\\.md$",
                        "description": "Markdown documentation only"
                    }],
                    "allowed_handoff_targets": ["reviewer-lite"],
                    "mcp_tool_catalogs": [{
                        "server_id": "github",
                        "protocol_version": "2026-07-28",
                        "server_config_identity_fingerprint": "sha256:config",
                        "catalog_fingerprint": "sha256:catalog",
                        "tools": [{
                            "tool_id": "mcp.github.search_code",
                            "description": "Search code through a bounded MCP catalog.",
                            "input_schema_fingerprint": "sha256:input",
                            "input_schema_summary": [{
                                "name": "query",
                                "type": "string",
                                "required": true
                            }]
                        }]
                    }]
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        let summary = materialized.mode_policy_summary.expect("mode summary");
        assert!(summary.contains("mode_id: orchestrator"));
        assert!(summary.contains("workspace_write: false"));
        assert!(summary.contains("workspace_write_scopes:"));
        assert!(summary.contains("file_regex: \\.md$"));
        assert!(summary.contains("description: Markdown documentation only"));
        assert!(summary.contains("can_spawn_subtasks: true"));
        assert!(summary.contains("allowed_handoff_targets:"));
        assert!(summary.contains("- reviewer-lite"));
        assert!(summary.contains("codebase_index: true"));
        assert!(summary.contains("mcp.github.search_code"));
        assert!(summary.contains("description: Search code through a bounded MCP catalog."));
        assert!(summary.contains("name: query"));
        assert!(summary.contains("type: string"));
        assert!(summary.contains("required: true"));
        assert!(!summary.contains("inputSchema"));
    }

    #[test]
    fn modepack_instructions_materialize_as_protected_system_policy() {
        let custom_instruction =
            "Coordinate ordinary work through least-privilege specialists only.\nA workflow is complete only when required quality gates have exit_status=0.";
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ModeResolved,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "mode_id": "orchestrator",
                    "display_name": "AgentModes Orchestrator",
                    "role_definition": "You are a workflow orchestrator.",
                    "when_to_use": "Use for complex multi-step work.",
                    "description": "Multi-mode task coordinator.",
                    "prompt_sections": [{
                        "title": "customInstructions",
                        "source": "AgentModes.customInstructions",
                        "content_fingerprint": format!("sha256:{}", "a".repeat(64)),
                        "content": custom_instruction
                    }],
                    "verification_responsibility": "Mode orchestrator carries AgentModes verification workflow responsibility.",
                    "instruction_fingerprint": format!("sha256:{}", "b".repeat(64)),
                    "permissions": {
                        "read_only": true,
                        "workspace_write": false,
                        "process_exec": false,
                        "network_access": false,
                        "service_control": false,
                        "destructive": false,
                        "can_spawn_subtasks": false,
                        "codebase_index": false
                    },
                    "external_modepack_task_provenance": {
                        "global_policy_artifacts": [{
                            "category": "rule",
                            "relative_path": "rules/runtime-safety.md",
                            "title": "Runtime Safety",
                            "content_fingerprint": format!("sha256:{}", "c".repeat(64)),
                            "content": "Global rules are protected policy text only."
                        }]
                    }
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: Some(ContextBudget {
                max_prompt_chars: 128,
                max_ledger_events: 0,
                max_selected_index_chars: 0,
            }),
        };

        let materialized = ContextMaterializer::materialize(input);
        let prompt = PromptBuilder::build(materialized);
        assert_eq!(prompt.messages[0].role, PromptRole::System);
        assert!(prompt.messages[0]
            .content
            .contains("Runtime Safety Invariants:"));
        assert!(prompt.messages[0].content.contains(custom_instruction));
        assert!(prompt.messages[0]
            .content
            .contains("global_policy_artifacts:"));
        assert!(prompt.messages[0]
            .content
            .contains("relative_path: rules/runtime-safety.md"));
        assert!(prompt.messages[0]
            .content
            .contains("Global rules are protected policy text only."));
        assert!(!prompt.messages[1].content.contains(custom_instruction));

        let truncated = SlidingWindowTruncator::truncate(
            prompt,
            TokenBudget {
                max_prompt_chars: 64,
            },
        );
        assert!(truncated.messages[0].content.contains(custom_instruction));
    }

    #[test]
    fn modepack_catalog_artifacts_are_not_globally_materialized() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ModeResolved,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "mode_id": "orchestrator",
                    "display_name": "AgentModes Orchestrator",
                    "role_definition": "You are a workflow orchestrator.",
                    "prompt_sections": [],
                    "permissions": {
                        "read_only": true,
                        "workspace_write": false,
                        "process_exec": false,
                        "network_access": false,
                        "service_control": false,
                        "destructive": false,
                        "can_spawn_subtasks": false,
                        "codebase_index": false
                    },
                    "external_modepack_task_provenance": {
                        "global_policy_artifacts": [
                            {
                                "category": "rule",
                                "relative_path": "rules/00-agentmodes-compact-mode-contract.md",
                                "title": "Global Rule",
                                "content_fingerprint": format!("sha256:{}", "1".repeat(64)),
                                "content": "Global rules are protected by default."
                            },
                            {
                                "category": "skill",
                                "relative_path": "skills/tdd-quality-gate/SKILL.md",
                                "title": "TDD Quality Gate",
                                "content_fingerprint": format!("sha256:{}", "2".repeat(64)),
                                "content": "Skill content requires explicit selection."
                            },
                            {
                                "category": "command",
                                "relative_path": "commands/tdd-quality-gate.md",
                                "title": "TDD Quality Gate Command",
                                "content_fingerprint": format!("sha256:{}", "3".repeat(64)),
                                "content": "Command content requires explicit invocation."
                            },
                            {
                                "category": "contract",
                                "relative_path": "docs/contracts/task-packet-v1.md",
                                "title": "Task Packet",
                                "content_fingerprint": format!("sha256:{}", "4".repeat(64)),
                                "content": "Contract content requires explicit reference."
                            }
                        ]
                    }
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        let prompt = PromptBuilder::build(materialized);
        let system = &prompt.messages[0].content;

        assert!(system.contains("Global rules are protected by default."));
        assert!(system.contains("relative_path: rules/00-agentmodes-compact-mode-contract.md"));
        assert!(!system.contains("Skill content requires explicit selection."));
        assert!(!system.contains("skills/tdd-quality-gate/SKILL.md"));
        assert!(!system.contains("Command content requires explicit invocation."));
        assert!(!system.contains("commands/tdd-quality-gate.md"));
        assert!(!system.contains("Contract content requires explicit reference."));
        assert!(!system.contains("docs/contracts/task-packet-v1.md"));
    }

    #[test]
    fn context_materializer_includes_permission_summary() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::PermissionChecked,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "mode_id": "orchestrator",
                    "action": "WriteWorkspace",
                    "allowed": false,
                    "reason": "Mode orchestrator does not allow workspace writes."
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(
            materialized.permission_summary,
            vec!["WriteWorkspace: denied"]
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1].content.contains("Permission Checks:"));
        assert!(prompt.messages[1]
            .content
            .contains("- WriteWorkspace: denied"));
    }

    #[test]
    fn context_materializer_includes_assistant_tool_intent_summary() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![
                LedgerEvent {
                    event_id: "event_1".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::ToolIntentPermissionChecked,
                    timestamp: "2026-01-01T00:00:00Z".into(),
                    payload: Some(serde_json::json!({"tool_id":"workspace.read","allowed":true})),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_2".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::ToolIntentRejected,
                    timestamp: "2026-01-01T00:00:01Z".into(),
                    payload: Some(
                        serde_json::json!({"tool_id":"unknown.tool","reason":"Unknown tool id."}),
                    ),
                    payload_envelope: None,
                },
            ],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(
            materialized.tool_intent_summary,
            vec![
                "workspace.read: allowed",
                "unknown.tool: rejected code=<unknown> reason=Unknown tool id."
            ]
        );
    }

    #[test]
    fn context_materializer_and_prompt_include_tool_execution_summary() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ToolExecutionCompleted,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "tool_id": "workspace.read",
                    "status": "Completed",
                    "bytes_read": 123,
                    "truncated": false,
                    "output_preview": "[workspace.read path=README.md bytes_total=123 content_sha256=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa]\n# Brownie"
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(
            materialized.tool_execution_summary,
            vec!["workspace.read: Completed bytes_read=123 truncated=false output_preview=\"[workspace.read path=README.md bytes_total=123 content_sha256=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa]\\n# Brownie\""]
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1].content.contains("Tool Execution:"));
        assert!(prompt.messages[1].content.contains("content_sha256=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn context_materializer_requires_range_continuation_for_truncated_workspace_read() {
        let mut task = task_record();
        task.goal = "Implement a bounded patch to README.md".into();
        let input = ContextMaterializerInput {
            task,
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ToolExecutionCompleted,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "tool_id": "workspace.read",
                    "status": "Completed",
                    "offset_bytes": 0,
                    "bytes_read": 65536,
                    "bytes_end": 65536,
                    "bytes_total": 131072,
                    "truncated": true,
                    "output_preview": "[workspace.read path=README.md offset_bytes=0 bytes_total=131072 content_sha256=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa]\\nhead"
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert!(materialized.tool_execution_summary[0].contains(
            "offset_bytes=0 bytes_read=65536 bytes_end=65536 bytes_total=131072 truncated=true"
        ));

        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1]
            .content
            .contains("state: continue_workspace_read_range"));
        assert!(prompt.messages[1]
            .content
            .contains("required_workspace_read_offset_bytes: 65536"));
        assert!(!prompt.messages[1]
            .content
            .contains("workspace.read is forbidden for the next output"));
    }

    #[test]
    fn context_materializer_compacts_older_complete_workspace_reads_to_fit_the_prompt_budget() {
        let older_body = "a".repeat(60_000);
        let older_preview = format!(
            "[workspace.read path=older.rs bytes_total=60000]\\n{}",
            older_body
        );
        let latest_body = "b".repeat(60_000);
        let latest_preview = format!(
            "[workspace.read path=latest.rs bytes_total=60000]\\n{}",
            latest_body
        );
        let events = vec![
            LedgerEvent {
                event_id: "event_older".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ToolExecutionCompleted,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "tool_id": "workspace.read",
                    "status": "Completed",
                    "bytes_read": 60000,
                    "truncated": false,
                    "output_preview": older_preview,
                })),
                payload_envelope: None,
            },
            LedgerEvent {
                event_id: "event_latest".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ToolExecutionCompleted,
                timestamp: "2026-01-01T00:00:01Z".into(),
                payload: Some(serde_json::json!({
                    "tool_id": "workspace.read",
                    "status": "Completed",
                    "bytes_read": 60000,
                    "truncated": false,
                    "output_preview": latest_preview,
                })),
                payload_envelope: None,
            },
        ];
        let base_prompt =
            PromptBuilder::build(ContextMaterializer::materialize(ContextMaterializerInput {
                task: task_record(),
                ledger_events: vec![],
                child_completion_summaries: vec![],
                selected_index_context: None,
                verification_recovery_context: None,
                context_budget: None,
            }));
        let budget = prompt_char_count(&base_prompt) + latest_preview.chars().count() + 8_000;

        let materialized = ContextMaterializer::materialize(ContextMaterializerInput {
            task: task_record(),
            ledger_events: events.clone(),
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: Some(ContextBudget {
                max_prompt_chars: budget,
                max_ledger_events: events.len(),
                max_selected_index_chars: 0,
            }),
        });

        assert!(materialized.context_budget.prompt_within_budget);
        assert!(materialized.tool_execution_summary[0]
            .contains(PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT));
        assert!(!materialized.tool_execution_summary[1]
            .contains(PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT));
        assert!(materialized.tool_execution_summary[1].contains(&latest_body));
        assert_eq!(
            events[0].payload.as_ref().unwrap()["output_preview"],
            older_preview
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt_char_count(&prompt) <= budget);
    }

    #[test]
    fn context_materializer_keeps_the_newest_workspace_read_when_it_cannot_fit_the_prompt_budget() {
        let latest_body = "b".repeat(60_000);
        let latest_preview = format!(
            "[workspace.read path=latest.rs bytes_total=60000]\\n{}",
            latest_body
        );
        let events = vec![LedgerEvent {
            event_id: "event_latest".into(),
            task_id: "task_1".into(),
            run_id: "run_1".into(),
            kind: LedgerEventKind::ToolExecutionCompleted,
            timestamp: "2026-01-01T00:00:01Z".into(),
            payload: Some(serde_json::json!({
                "tool_id": "workspace.read",
                "status": "Completed",
                "bytes_read": 60000,
                "truncated": false,
                "output_preview": latest_preview,
            })),
            payload_envelope: None,
        }];
        let base_prompt =
            PromptBuilder::build(ContextMaterializer::materialize(ContextMaterializerInput {
                task: task_record(),
                ledger_events: vec![],
                child_completion_summaries: vec![],
                selected_index_context: None,
                verification_recovery_context: None,
                context_budget: None,
            }));
        let budget = prompt_char_count(&base_prompt) + 8_000;

        let materialized = ContextMaterializer::materialize(ContextMaterializerInput {
            task: task_record(),
            ledger_events: events,
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: Some(ContextBudget {
                max_prompt_chars: budget,
                max_ledger_events: 1,
                max_selected_index_chars: 0,
            }),
        });

        assert!(!materialized.context_budget.prompt_within_budget);
        assert!(materialized.tool_execution_summary[0].contains(&latest_body));
        assert!(!materialized.tool_execution_summary[0]
            .contains(PROMPT_BUDGET_OMITTED_WORKSPACE_READ_OUTPUT));
    }

    #[test]
    fn context_materializer_includes_bounded_untrusted_mcp_result_context() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::ToolExecutionCompleted,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "tool_id": "mcp.github.search_code",
                    "status": "Completed",
                    "mcp": {
                        "request_fingerprint": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "result_fingerprint": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                        "is_error": false,
                        "content_item_count": 1,
                        "materialized_content_item_count": 1,
                        "text_chars": 17,
                        "materialized_text_chars": 17,
                        "content_truncated": false,
                        "content_items": [{
                            "index": 0,
                            "type": "text",
                            "text": "MCP_RESULT_7f91c2",
                            "text_chars": 17,
                            "materialized_text_chars": 17,
                            "truncated": false
                        }]
                    }
                })),
                payload_envelope: None,
            }],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(materialized.tool_execution_summary.len(), 1);
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1]
            .content
            .contains("untrusted_mcp_result_context"));
        assert!(prompt.messages[1].content.contains("MCP_RESULT_7f91c2"));
        assert!(prompt.messages[1]
            .content
            .contains("result_fingerprint=sha256:"));
        assert!(!prompt.messages[1].content.contains(r#""jsonrpc":"2.0""#));
    }

    #[test]
    fn context_materializer_and_prompt_include_subtask_orchestration_summary() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![
                LedgerEvent {
                    event_id: "event_1".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskOrchestrationQueued,
                    timestamp: "2026-01-01T00:00:00Z".into(),
                    payload: Some(serde_json::json!({
                        "subtask_id": "subtask_run_1_1",
                        "tool_id": "subtask.spawn",
                        "status": "Queued",
                        "queue_position": 1,
                        "execution_enabled": false,
                        "requested_goal_preview": "Review parser boundary.",
                        "requested_mode_id": "implementer",
                        "input_summary": {
                            "has_path": false,
                            "field_count": 2
                        }
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_2".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskHandoffPrepared,
                    timestamp: "2026-01-01T00:00:01Z".into(),
                    payload: Some(serde_json::json!({
                        "handoff_id": "subtask_handoff_run_1_1",
                        "status": "Prepared",
                        "queued_count": 1,
                        "execution_enabled": false,
                        "next_action": "await_future_runtime_scheduler"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_3".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskSchedulerReadinessRecorded,
                    timestamp: "2026-01-01T00:00:02Z".into(),
                    payload: Some(serde_json::json!({
                        "readiness_id": "subtask_scheduler_readiness_run_1_1",
                        "readiness_status": "Blocked",
                        "handoff_count": 1,
                        "queued_count": 1,
                        "dispatch_enabled": false,
                        "next_action": "await_runtime_scheduler_dispatch"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_4".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchPlanPrepared,
                    timestamp: "2026-01-01T00:00:03Z".into(),
                    payload: Some(serde_json::json!({
                        "plan_id": "subtask_dispatch_plan_run_1_1",
                        "dispatch_plan_status": "Blocked",
                        "readiness_count": 1,
                        "queued_count": 1,
                        "dispatch_enabled": false,
                        "next_action": "await_runtime_subtask_dispatcher"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_5".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchContractPrepared,
                    timestamp: "2026-01-01T00:00:04Z".into(),
                    payload: Some(serde_json::json!({
                        "contract_id": "subtask_dispatch_contract_run_1_1",
                        "dispatch_contract_status": "Blocked",
                        "plan_count": 1,
                        "queued_count": 1,
                        "eligibility_status": "Blocked",
                        "dispatch_enabled": false,
                        "next_action": "await_dispatch_contract_implementation"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_6".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchAdmissionEvaluated,
                    timestamp: "2026-01-01T00:00:05Z".into(),
                    payload: Some(serde_json::json!({
                        "admission_id": "subtask_dispatch_admission_run_1_1",
                        "admission_status": "Blocked",
                        "contract_count": 1,
                        "queued_count": 1,
                        "execution_gate_status": "Blocked",
                        "dispatch_enabled": false,
                        "next_action": "await_dispatch_admission_preconditions"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_7".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchReadinessSnapshotRecorded,
                    timestamp: "2026-01-01T00:00:06Z".into(),
                    payload: Some(serde_json::json!({
                        "snapshot_id": "subtask_dispatch_readiness_snapshot_run_1_1",
                        "readiness_status": "Blocked",
                        "admission_count": 1,
                        "queued_count": 1,
                        "scheduler_handoff_status": "Blocked",
                        "dispatch_enabled": false,
                        "fingerprint_input_count": 12,
                        "next_action": "await_dispatch_readiness_snapshot_handoff"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_8".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatcherGuardVerdictRecorded,
                    timestamp: "2026-01-01T00:00:07Z".into(),
                    payload: Some(serde_json::json!({
                        "guard_id": "subtask_dispatcher_guard_run_1_1",
                        "guard_status": "Blocked",
                        "snapshot_count": 1,
                        "queued_count": 1,
                        "handoff_preflight_status": "Blocked",
                        "dispatch_enabled": false,
                        "snapshot_validity_status": "Current",
                        "next_action": "await_dispatcher_guard_preconditions"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_9".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchDecisionRecorded,
                    timestamp: "2026-01-01T00:00:08Z".into(),
                    payload: Some(serde_json::json!({
                        "decision_id": "subtask_dispatch_decision_run_1_1",
                        "decision_status": "Blocked",
                        "guard_count": 1,
                        "candidate_status": "Blocked",
                        "dispatch_candidate_count": 1,
                        "eligible_candidate_count": 0,
                        "dispatch_enabled": false,
                        "next_action": "await_dispatch_decision_preconditions"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_10".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchCandidateManifestRecorded,
                    timestamp: "2026-01-01T00:00:09Z".into(),
                    payload: Some(serde_json::json!({
                        "manifest_id": "subtask_dispatch_candidate_manifest_run_1_1",
                        "manifest_status": "Blocked",
                        "decision_count": 1,
                        "candidate_count": 1,
                        "blocked_candidate_count": 1,
                        "eligible_candidate_count": 0,
                        "dispatch_enabled": false,
                        "next_action": "await_dispatch_candidate_manifest_preconditions"
                    })),
                    payload_envelope: None,
                },
                LedgerEvent {
                    event_id: "event_11".into(),
                    task_id: "task_1".into(),
                    run_id: "run_1".into(),
                    kind: LedgerEventKind::SubtaskDispatchHandoffEnvelopeRecorded,
                    timestamp: "2026-01-01T00:00:10Z".into(),
                    payload: Some(serde_json::json!({
                        "handoff_envelope_id": "subtask_dispatch_handoff_envelope_run_1_1",
                        "handoff_envelope_status": "Blocked",
                        "manifest_count": 1,
                        "candidate_count": 1,
                        "handoff_ticket_count": 0,
                        "replay_guard_status": "Blocked",
                        "dispatch_enabled": false,
                        "next_action": "await_dispatch_handoff_envelope_preconditions"
                    })),
                    payload_envelope: None,
                },
            ],
            child_completion_summaries: vec![],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(
            materialized.subtask_orchestration_summary,
            vec![
                "subtask_run_1_1: Queued tool_id=subtask.spawn queue_position=1 execution_enabled=false requested_goal_preview=Review parser boundary. requested_mode_id=implementer",
                "subtask_handoff_run_1_1: Prepared queued_count=1 execution_enabled=false next_action=await_future_runtime_scheduler",
                "subtask_scheduler_readiness_run_1_1: Blocked handoff_count=1 queued_count=1 dispatch_enabled=false next_action=await_runtime_scheduler_dispatch",
                "subtask_dispatch_plan_run_1_1: Blocked readiness_count=1 queued_count=1 dispatch_enabled=false next_action=await_runtime_subtask_dispatcher",
                "subtask_dispatch_contract_run_1_1: Blocked plan_count=1 queued_count=1 eligibility_status=Blocked dispatch_enabled=false next_action=await_dispatch_contract_implementation",
                "subtask_dispatch_admission_run_1_1: Blocked contract_count=1 queued_count=1 execution_gate_status=Blocked dispatch_enabled=false next_action=await_dispatch_admission_preconditions",
                "subtask_dispatch_readiness_snapshot_run_1_1: Blocked admission_count=1 queued_count=1 scheduler_handoff_status=Blocked dispatch_enabled=false fingerprint_input_count=12 next_action=await_dispatch_readiness_snapshot_handoff",
                "subtask_dispatcher_guard_run_1_1: Blocked snapshot_count=1 queued_count=1 handoff_preflight_status=Blocked dispatch_enabled=false snapshot_validity_status=Current next_action=await_dispatcher_guard_preconditions",
                "subtask_dispatch_decision_run_1_1: Blocked guard_count=1 candidate_status=Blocked dispatch_candidate_count=1 eligible_candidate_count=0 dispatch_enabled=false next_action=await_dispatch_decision_preconditions",
                "subtask_dispatch_candidate_manifest_run_1_1: Blocked decision_count=1 candidate_count=1 blocked_candidate_count=1 eligible_candidate_count=0 dispatch_enabled=false next_action=await_dispatch_candidate_manifest_preconditions",
                "subtask_dispatch_handoff_envelope_run_1_1: Blocked manifest_count=1 candidate_count=1 handoff_ticket_count=0 replay_guard_status=Blocked dispatch_enabled=false next_action=await_dispatch_handoff_envelope_preconditions"
            ]
        );
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1]
            .content
            .contains("Subtask Orchestration:"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_run_1_1: Queued tool_id=subtask.spawn queue_position=1 execution_enabled=false requested_goal_preview=Review parser boundary. requested_mode_id=implementer"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_handoff_run_1_1: Prepared queued_count=1 execution_enabled=false next_action=await_future_runtime_scheduler"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_scheduler_readiness_run_1_1: Blocked handoff_count=1 queued_count=1 dispatch_enabled=false next_action=await_runtime_scheduler_dispatch"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_plan_run_1_1: Blocked readiness_count=1 queued_count=1 dispatch_enabled=false next_action=await_runtime_subtask_dispatcher"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_contract_run_1_1: Blocked plan_count=1 queued_count=1 eligibility_status=Blocked dispatch_enabled=false next_action=await_dispatch_contract_implementation"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_admission_run_1_1: Blocked contract_count=1 queued_count=1 execution_gate_status=Blocked dispatch_enabled=false next_action=await_dispatch_admission_preconditions"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_readiness_snapshot_run_1_1: Blocked admission_count=1 queued_count=1 scheduler_handoff_status=Blocked dispatch_enabled=false fingerprint_input_count=12 next_action=await_dispatch_readiness_snapshot_handoff"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatcher_guard_run_1_1: Blocked snapshot_count=1 queued_count=1 handoff_preflight_status=Blocked dispatch_enabled=false snapshot_validity_status=Current next_action=await_dispatcher_guard_preconditions"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_decision_run_1_1: Blocked guard_count=1 candidate_status=Blocked dispatch_candidate_count=1 eligible_candidate_count=0 dispatch_enabled=false next_action=await_dispatch_decision_preconditions"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_candidate_manifest_run_1_1: Blocked decision_count=1 candidate_count=1 blocked_candidate_count=1 eligible_candidate_count=0 dispatch_enabled=false next_action=await_dispatch_candidate_manifest_preconditions"));
        assert!(prompt.messages[1]
            .content
            .contains("- subtask_dispatch_handoff_envelope_run_1_1: Blocked manifest_count=1 candidate_count=1 handoff_ticket_count=0 replay_guard_status=Blocked dispatch_enabled=false next_action=await_dispatch_handoff_envelope_preconditions"));
    }

    #[test]
    fn context_materializer_includes_child_completion_summaries_before_parent_events() {
        let input = ContextMaterializerInput {
            task: task_record(),
            ledger_events: vec![LedgerEvent {
                event_id: "event_1".into(),
                task_id: "task_1".into(),
                run_id: "run_1".into(),
                kind: LedgerEventKind::SubtaskHandoffPrepared,
                timestamp: "2026-01-01T00:00:00Z".into(),
                payload: Some(serde_json::json!({
                    "handoff_id": "subtask_handoff_run_1_1",
                    "status": "Prepared",
                    "queued_count": 1,
                    "execution_enabled": false,
                    "next_action": "await_future_runtime_scheduler"
                })),
                            payload_envelope: None,
            }],
            child_completion_summaries: vec![
                "completed_child task_id=task_child source_candidate_id=subtask_1 completion_summary_preview=done".into(),
            ],
            selected_index_context: None,
            verification_recovery_context: None,
            context_budget: None,
        };

        let materialized = ContextMaterializer::materialize(input);
        assert_eq!(
            materialized.subtask_orchestration_summary[0],
            "completed_child task_id=task_child source_candidate_id=subtask_1 completion_summary_preview=done"
        );
        assert!(materialized.subtask_orchestration_summary[1]
            .contains("subtask_handoff_run_1_1: Prepared"));
        let prompt = PromptBuilder::build(materialized);
        assert!(prompt.messages[1]
            .content
            .contains("completed_child task_id=task_child"));
    }

    #[test]
    fn truncator_preserves_system_message_and_task_goal() {
        let prompt = PromptView {
            messages: vec![
                PromptMessage {
                    role: PromptRole::System,
                    content: "system".into(),
                },
                PromptMessage {
                    role: PromptRole::Assistant,
                    content: "x".repeat(1000),
                },
                PromptMessage {
                    role: PromptRole::User,
                    content: "Goal:\nkeep me".into(),
                },
            ],
        };

        let truncated = SlidingWindowTruncator::truncate(
            prompt,
            TokenBudget {
                max_prompt_chars: 10,
            },
        );
        assert_eq!(truncated.messages.len(), 2);
        assert_eq!(truncated.messages[0].content, "system");
        assert!(truncated.messages[1].content.contains("keep me"));
    }
}
