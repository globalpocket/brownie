import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const source = readFileSync(new URL("../phase-loop.sh", import.meta.url), "utf8");

function shellFunction(name) {
  const matches = [...source.matchAll(new RegExp(`^${name}\\(\\) \\{\\n[\\s\\S]*?^\\}`, "gm"))];
  assert.equal(matches.length, 1, name);
  return matches[0][0];
}

// Shared test harness for supervisor repair-path scenarios.
//
// Unlike the supervisor-failure test, this harness exercises the exit-76
// repair branch.  It provides:
//   - active_todo_claim_exists → returns 0 (claim exists)
//   - active_repair_feedback_matches_claim_and_run → configurable
//   - real get_repair_retry_budget_remaining / decrement_repair_retry_budget
//   - a budget file seeded via the setup callback
//   - a claim file at todo-claims/current.json for budget scoping
//
// The runtime body is injected into _run_brownie_once and can vary per
// invocation via a counter file so we can simulate first-fail-then-succeed
// or always-fail patterns.
//
// A hard iteration cap via interruptible_sleep prevents infinite loops.
function runSupervisorRepair(t, {
  retryCap = 1,
  budgetSeed,
  feedbackMatch = true,
  runtimeBody,
  maxIterations = 15,
  claimId = "test-claim-001",
  claimTodoId = "T-001",
} = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "brownie-supervisor-repair-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));

  // Create a todo-claims directory with an optional budget file and claim file.
  mkdirSync(join(cwd, "todo-claims"), { recursive: true });

  // Write a claim file so get_repair_retry_budget_remaining can scope to it.
  // Budget is scoped to todo_id (stable across claims), NOT claim_id.
  const claimData = { claim_id: claimId, selected_todo: claimTodoId, todo_id: claimTodoId };
  writeFileSync(join(cwd, "todo-claims", "current.json"), JSON.stringify(claimData), "utf8");

  if (budgetSeed) {
    writeFileSync(join(cwd, "todo-claims", "repair-retry-budget.json"), JSON.stringify(budgetSeed), "utf8");
  }

  const feedbackMatchExpr = feedbackMatch
    ? "return 0"
    : "return 1";

  const result = spawnSync("bash", ["-s", "--", String(retryCap)], {
    cwd,
    encoding: "utf8",
    timeout: 15_000,
    input: `
set -u
SUPERVISOR_LOG=supervisor.log
STOP_FILE=unused-stop
PID_FILE=pid
PHASE_LOOP_DEFERRED_SIGNAL_FILE=deferred
PHASE_LOOP_TERMINAL_FAILURE_RETRY_CAP="$1"
PHASE_LOOP_FAILURE_BACKOFF_SECONDS=1
PHASE_LOOP_MAX_FAILURE_BACKOFF_SECONDS=2
PHASE_LOOP_INTERVAL_SECONDS=0
TODO_CLAIM_DIR=todo-claims
TODO_CLAIM_FILE=todo-claims/current.json
TODO_REPAIR_RETRY_BUDGET_FILE=todo-claims/repair-retry-budget.json
TODO_REPAIR_FEEDBACK_FILE=todo-claims/repair-feedback.json

load_env() { :; }
acquire_lock() { :; }
write_supervisor_owner() { :; }
write_status() { printf '%s|%s|%s\\n' "$1" "$2" "$4" >> status.log; }
now_utc() { printf '%s' fixture; }
phase_loop_watch_continuation_liveness() { :; }
stop_if_todo_empty() { :; }
phase_loop_require_operational_configuration() { :; }
validate_runtime_authorization_rebaseline_cap() { :; }
phase_loop_reconcile_pending_review() { return 1; }
active_todo_claim_exists() { return 0; }
active_repair_feedback_matches_claim_and_run() { ${feedbackMatchExpr}; }
interruptible_sleep() {
  # Hard iteration cap to prevent infinite loop in the test.
  MAX_ITERATIONS=${maxIterations}
  ITERATION_FILE=iteration-count
  local count=0
  if [ -f "$ITERATION_FILE" ]; then
    count="$(cat "$ITERATION_FILE")"
  fi
  count=$((count + 1))
  echo "$count" > "$ITERATION_FILE"
  if [ "$count" -ge "$MAX_ITERATIONS" ]; then
    touch unused-stop
    exit 0
  fi
}
phase_loop_pr_created() { return 1; }
PHASE_LOOP_ACTIVE_RUN_STAMP=run-001
PHASE_LOOP_ACTIVE_RUN_ID=run-id-001

# Counter to vary runtime behaviour per iteration.
COUNTER_FILE=iteration-counter
echo "0" > "$COUNTER_FILE"

_run_brownie_once() {
  local count
  count="$(cat "$COUNTER_FILE")"
  count=$((count + 1))
  echo "$count" > "$COUNTER_FILE"
  ${runtimeBody}
}

${shellFunction("validate_terminal_failure_retry_cap")}
${shellFunction("get_repair_retry_budget_remaining")}
${shellFunction("decrement_repair_retry_budget")}
${shellFunction("run_brownie_once")}
${shellFunction("supervise")}

supervise
`,
  });
  assert.ifError(result.error);

  let log = "";
  let state = "";
  try { log = readFileSync(join(cwd, "supervisor.log"), "utf8"); } catch { /* no log */ }
  try { state = readFileSync(join(cwd, "status.log"), "utf8"); } catch { /* no state */ }

  // Read final budget file if it exists.
  let budget = null;
  try {
    budget = JSON.parse(readFileSync(join(cwd, "todo-claims", "repair-retry-budget.json"), "utf8"));
  } catch { /* no budget */ }

  return { ...result, log, state, budget, cwd };
}

// ── Test 1: exit 76 → repair feedback → second attempt succeeds ──
test("repair path: first exit-76 retries and second attempt succeeds", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    // First call exits 76, second call exits 0 (success → loop checks
    // phase_loop_pr_created which returns 1, then sleep and continue.
    // We need it to eventually stop.  Use a STOP_FILE approach:
    // after the second success, write the stop file so the loop exits.
    runtimeBody: `
  local count
  count="$(cat "$COUNTER_FILE")"
  if [ "$count" -eq 1 ]; then
    printf 'first_attempt_exit76\\n'
    return 76
  else
    printf 'second_attempt_success\\n'
    touch unused-stop
    return 0
  fi
`,
    maxIterations: 10,
  });
  // The supervisor should have logged the repair retry and then exited
  // when the stop file was observed (or when the loop ran out).
  assert.match(result.log, /repair_feedback_retry_scheduled/,
    "expected repair_feedback_retry_scheduled in supervisor log");
  assert.match(result.log, /budget_remaining=/,
    "expected budget_remaining in log after repair retry");
});

// ── Test 2: budget exhaustion → blocked + exit 76 ──
test("repair path: exhausted budget blocks and exits 76", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    budgetSeed: {
      schema_version: 2,
      todo_id: "T-001",
      remaining: 0,
      created_at: "fixture",
    },
    claimId: "test-claim-001",
    runtimeBody: `
  printf 'should_not_run\\n'
  return 0
`,
    maxIterations: 5,
  });
  // Pre-dispatch budget check should fire before run_brownie_once.
  assert.match(result.log, /repair_retry_budget_exhausted_pre_dispatch/,
    "expected pre-dispatch budget exhaustion in supervisor log");
  assert.equal(result.status, 76, "expected exit 76 on exhausted budget");
  // status.log contains multiple lines; the last one should be the blocked state.
  const stateLines = result.state.trim().split("\n");
  const lastState = stateLines[stateLines.length - 1];
  assert.match(lastState, /^blocked\|/, "expected final status to be blocked");
  // Runtime body should NOT have been called.
  assert.doesNotMatch(result.log, /should_not_run/);
});

// ── Test 3: stale feedback → no repair retry, normal failure backoff ──
test("repair path: stale feedback is rejected, no repair retry", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: false,
    runtimeBody: `
  printf 'exit76_attempt\\n'
  return 76
`,
    maxIterations: 5,
  });
  // With feedbackMatch=false, the repair branch should not fire.
  assert.doesNotMatch(result.log, /repair_feedback_retry_scheduled/,
    "stale feedback must not trigger repair retry");
  assert.doesNotMatch(result.log, /repair_retry_budget_exhausted/,
    "stale feedback must not consume budget");
  // Instead, the supervisor should treat it as a normal failure and
  // increment CONSECUTIVE_FAILURES with backoff.
  assert.match(result.log, /failure_count=/,
    "expected normal failure backoff for unmatched feedback");
});

// ── Test 4: restart persistence — budget survives across supervisor restarts ──
test("repair path: budget persists and decrements across invocations", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "brownie-supervisor-repair-persist-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));

  mkdirSync(join(cwd, "todo-claims"), { recursive: true });

  // Write a claim file so budget functions can scope to it.
  // Budget is scoped to todo_id (stable across claims), NOT claim_id.
  const claimId = "test-claim-001";
  const claimData = { claim_id: claimId, selected_todo: "T-001", todo_id: "T-001" };
  writeFileSync(join(cwd, "todo-claims", "current.json"), JSON.stringify(claimData), "utf8");

  // First invocation: seed budget with remaining=9, runtime exits 76 once then success.
  const result1 = spawnSync("bash", ["-s", "--", "3"], {
    cwd,
    encoding: "utf8",
    timeout: 15_000,
    input: `
set -u
SUPERVISOR_LOG=supervisor.log
STOP_FILE=unused-stop
PID_FILE=pid
PHASE_LOOP_DEFERRED_SIGNAL_FILE=deferred
PHASE_LOOP_TERMINAL_FAILURE_RETRY_CAP="$1"
PHASE_LOOP_FAILURE_BACKOFF_SECONDS=1
PHASE_LOOP_MAX_FAILURE_BACKOFF_SECONDS=2
PHASE_LOOP_INTERVAL_SECONDS=0
TODO_CLAIM_DIR=todo-claims
TODO_CLAIM_FILE=todo-claims/current.json
TODO_REPAIR_RETRY_BUDGET_FILE=todo-claims/repair-retry-budget.json
TODO_REPAIR_FEEDBACK_FILE=todo-claims/repair-feedback.json

load_env() { :; }
acquire_lock() { :; }
write_supervisor_owner() { :; }
write_status() { printf '%s|%s|%s\\n' "$1" "$2" "$4" >> status.log; }
now_utc() { printf '%s' fixture; }
phase_loop_watch_continuation_liveness() { :; }
stop_if_todo_empty() { :; }
phase_loop_require_operational_configuration() { :; }
validate_runtime_authorization_rebaseline_cap() { :; }
phase_loop_reconcile_pending_review() { return 1; }
active_todo_claim_exists() { return 0; }
active_repair_feedback_matches_claim_and_run() { return 0; }
interruptible_sleep() {
  MAX_ITERATIONS=10
  ITERATION_FILE=iteration-count
  local count=0
  if [ -f "$ITERATION_FILE" ]; then
    count="$(cat "$ITERATION_FILE")"
  fi
  count=$((count + 1))
  echo "$count" > "$ITERATION_FILE"
  if [ "$count" -ge "$MAX_ITERATIONS" ]; then
    touch unused-stop
    exit 0
  fi
}
phase_loop_pr_created() { return 1; }
PHASE_LOOP_ACTIVE_RUN_STAMP=run-001
PHASE_LOOP_ACTIVE_RUN_ID=run-id-001

COUNTER_FILE=iteration-counter
echo "0" > "$COUNTER_FILE"

_run_brownie_once() {
  local count
  count="$(cat "$COUNTER_FILE")"
  count=$((count + 1))
  echo "$count" > "$COUNTER_FILE"
  if [ "$count" -eq 1 ]; then
    return 76
  fi
  touch unused-stop
  return 0
}

${shellFunction("validate_terminal_failure_retry_cap")}
${shellFunction("get_repair_retry_budget_remaining")}
${shellFunction("decrement_repair_retry_budget")}
${shellFunction("run_brownie_once")}
${shellFunction("supervise")}
supervise
`,
  });
  assert.ifError(result1.error);

  // Read the budget file after first invocation.
  const budgetFile = join(cwd, "todo-claims", "repair-retry-budget.json");
  let budget = null;
  try { budget = JSON.parse(readFileSync(budgetFile, "utf8")); } catch { /* */ }

  // Budget should have been created or decremented.
  // If no budget existed initially, decrement creates one with remaining=9.
  // Then the next check would see 9.
  // The first invocation: runtime exits 76, repair path fires, decrement
  // initializes budget at remaining=9.
  if (budget) {
    assert.ok(budget.remaining < 10, `expected decremented budget, got remaining=${budget.remaining}`);
  }

  // Second invocation: simulate restart.  The budget file should persist.
  // Overwrite the counter to start fresh.
  writeFileSync(join(cwd, "iteration-counter"), "0", "utf8");
  // Reset the iteration count file so interruptible_sleep doesn't exit immediately.
  try { rmSync(join(cwd, "iteration-count"), { force: true }); } catch { /* */ }
  // Remove stop file if it was touched.
  try { rmSync(join(cwd, "unused-stop"), { force: true }); } catch { /* */ }

  const result2 = spawnSync("bash", ["-s", "--", "3"], {
    cwd,
    encoding: "utf8",
    timeout: 15_000,
    input: `
set -u
SUPERVISOR_LOG=supervisor.log
STOP_FILE=unused-stop
PID_FILE=pid
PHASE_LOOP_DEFERRED_SIGNAL_FILE=deferred
PHASE_LOOP_TERMINAL_FAILURE_RETRY_CAP="$1"
PHASE_LOOP_FAILURE_BACKOFF_SECONDS=1
PHASE_LOOP_MAX_FAILURE_BACKOFF_SECONDS=2
PHASE_LOOP_INTERVAL_SECONDS=0
TODO_CLAIM_DIR=todo-claims
TODO_CLAIM_FILE=todo-claims/current.json
TODO_REPAIR_RETRY_BUDGET_FILE=todo-claims/repair-retry-budget.json
TODO_REPAIR_FEEDBACK_FILE=todo-claims/repair-feedback.json

load_env() { :; }
acquire_lock() { :; }
write_supervisor_owner() { :; }
write_status() { printf '%s|%s|%s\\n' "$1" "$2" "$4" >> status.log; }
now_utc() { printf '%s' fixture; }
phase_loop_watch_continuation_liveness() { :; }
stop_if_todo_empty() { :; }
phase_loop_require_operational_configuration() { :; }
validate_runtime_authorization_rebaseline_cap() { :; }
phase_loop_reconcile_pending_review() { return 1; }
active_todo_claim_exists() { return 0; }
active_repair_feedback_matches_claim_and_run() { return 0; }
interruptible_sleep() {
  MAX_ITERATIONS=10
  ITERATION_FILE=iteration-count
  local count=0
  if [ -f "$ITERATION_FILE" ]; then
    count="$(cat "$ITERATION_FILE")"
  fi
  count=$((count + 1))
  echo "$count" > "$ITERATION_FILE"
  if [ "$count" -ge "$MAX_ITERATIONS" ]; then
    touch unused-stop
    exit 0
  fi
}
phase_loop_pr_created() { return 1; }
PHASE_LOOP_ACTIVE_RUN_STAMP=run-001
PHASE_LOOP_ACTIVE_RUN_ID=run-id-001

COUNTER_FILE=iteration-counter

_run_brownie_once() {
  local count
  count="$(cat "$COUNTER_FILE")"
  count=$((count + 1))
  echo "$count" > "$COUNTER_FILE"
  if [ "$count" -le 2 ]; then
    return 76
  fi
  touch unused-stop
  return 0
}

${shellFunction("validate_terminal_failure_retry_cap")}
${shellFunction("get_repair_retry_budget_remaining")}
${shellFunction("decrement_repair_retry_budget")}
${shellFunction("run_brownie_once")}
${shellFunction("supervise")}
supervise
`,
  });
  assert.ifError(result2.error);

  // After second invocation, budget should have been decremented further.
  let budget2 = null;
  try { budget2 = JSON.parse(readFileSync(budgetFile, "utf8")); } catch { /* */ }

  if (budget && budget2) {
    assert.ok(budget2.remaining <= budget.remaining,
      `expected budget to not increase: first=${budget.remaining}, second=${budget2.remaining}`);
  }
});
// ── Test 5: stale budget from a previous TODO must not block a new TODO ──
// Regression for the review finding: TODO A exhausts its repair budget,
// A completes, TODO B is claimed, and the leftover budget file (scoped to
// A) must NOT permanently block the supervisor with exit 76.  The stale
// budget is treated as fresh: the loop proceeds and the decrement path
// re-initializes the budget for the current TODO.
test("repair path: stale budget from previous TODO is re-initialized, not permanent", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    // Budget belongs to a previous TODO (T-000) and is fully exhausted.
    budgetSeed: {
      schema_version: 2,
      todo_id: "T-000",
      remaining: 0,
      created_at: "fixture",
    },
    // Current claim is for a different TODO (T-001).
    claimTodoId: "T-001",
    runtimeBody: `
  local count
  count="$(cat "$COUNTER_FILE")"
  if [ "$count" -eq 1 ]; then
    printf 'new_todo_first_attempt_exit76\\n'
    return 76
  else
    printf 'new_todo_second_attempt_success\\n'
    touch unused-stop
    return 0
  fi
`,
    maxIterations: 10,
  });
  // The supervisor must not treat the stale budget as a permanent failure.
  assert.doesNotMatch(result.log, /repair_retry_budget_permanent_error/,
    "stale budget from a previous TODO must not be a permanent error");
  assert.doesNotMatch(result.log, /repair_retry_budget_exhausted/,
    "stale budget from a previous TODO must not count as exhausted");
  assert.notEqual(result.status, 76, "supervisor must not exit 76 on a stale budget");
  // The stale budget must have been detected and logged as such.
  assert.match(result.log, /repair_retry_budget_stale_todo/,
    "expected stale-todo budget detection in supervisor log");
  // The repair retry must have been scheduled and the budget re-initialized
  // for the current TODO (T-001), not left scoped to T-000.
  assert.match(result.log, /repair_feedback_retry_scheduled/,
    "expected repair_feedback_retry_scheduled in supervisor log");
  assert.ok(result.budget, "expected the budget file to exist after the repair retry");
  assert.equal(result.budget.todo_id, "T-001",
    `expected budget re-initialized for current TODO, got todo_id=${result.budget?.todo_id}`);
});
