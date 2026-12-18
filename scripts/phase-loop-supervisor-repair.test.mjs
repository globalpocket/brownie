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
  budgetSeedRaw,
  feedbackMatch = true,
  feedbackSeedRaw,
  runtimeBody,
  maxIterations = 15,
  claimId = "test-claim-001",
  claimTodoId = "T-001",
  claimQueueFingerprint,
  claimStatus = "claimed",
} = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "brownie-supervisor-repair-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));

  // Create a todo-claims directory with an optional budget file and claim file.
  mkdirSync(join(cwd, "todo-claims"), { recursive: true });

  // Write a claim file so get_repair_retry_budget_remaining can scope to it.
  // Budget is scoped to todo_id (stable across claims), NOT claim_id.
  const claimData = { claim_id: claimId, selected_todo: claimTodoId, todo_id: claimTodoId, status: claimStatus };
  if (claimQueueFingerprint) claimData.queue_fingerprint = claimQueueFingerprint;
  writeFileSync(join(cwd, "todo-claims", "current.json"), JSON.stringify(claimData), "utf8");

  if (budgetSeedRaw !== undefined) {
    writeFileSync(join(cwd, "todo-claims", "repair-retry-budget.json"), budgetSeedRaw, "utf8");
  } else if (budgetSeed) {
    writeFileSync(join(cwd, "todo-claims", "repair-retry-budget.json"), JSON.stringify(budgetSeed), "utf8");
  }

  if (feedbackSeedRaw !== undefined) {
    writeFileSync(join(cwd, "todo-claims", "repair-feedback.json"), feedbackSeedRaw, "utf8");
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
${shellFunction("claim_status")}
${shellFunction("classify_repair_feedback_mismatch")}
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
      schema_version: 3,
      budgets: {
        "T-001": {
          remaining: 0,
          total_consumed: 10,
          contract_fingerprint: "",
          baseline: "",
          failure_causes: {},
          consumed_attempts: [],
          created_at: "fixture",
          last_decrement_at: "fixture",
        },
      },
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

// ── Test 3: unmatched feedback consumes the bounded mismatch budget ──
// Exit 76 with feedback that cannot be matched (here: the feedback file is
// absent) must not fall into the unbounded failure backoff.  The classify
// path attributes it to feedback_missing and consumes the per-TODO budget,
// so the supervisor still stops after a finite number of dispatches.
test("repair path: unmatched feedback consumes bounded mismatch budget", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: false,
    runtimeBody: `
  printf 'exit76_attempt\\n'
  return 76
`,
    maxIterations: 5,
  });
  // The matched repair path must not fire.
  assert.doesNotMatch(result.log, /repair_feedback_retry_scheduled/,
    "unmatched feedback must not take the matched repair path");
  // The mismatch path must classify the reason and schedule a bounded retry.
  assert.match(result.log, /repair_feedback_mismatch_retry_scheduled .*mismatch=feedback_missing/,
    "expected a mismatch-classified bounded retry for unmatched feedback");
  // The persistent ledger must record consumption for the current TODO.
  assert.ok(result.budget, "expected the budget ledger to exist after mismatch retries");
  const entry = result.budget?.budgets?.["T-001"];
  assert.ok(entry, `expected a T-001 ledger entry, got ${JSON.stringify(result.budget)}`);
  assert.ok(entry.total_consumed >= 1, `expected consumed budget, got total_consumed=${entry.total_consumed}`);
  assert.ok(entry.remaining < 10, `expected decremented remaining, got remaining=${entry.remaining}`);
});

// ── Test 4: restart persistence — budget survives across supervisor restarts ──
test("repair path: budget persists and decrements across invocations", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "brownie-supervisor-repair-persist-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));

  mkdirSync(join(cwd, "todo-claims"), { recursive: true });

  // Write a claim file so budget functions can scope to it.
  // Budget is scoped to todo_id (stable across claims), NOT claim_id.
  const claimId = "test-claim-001";
  const claimData = { claim_id: claimId, selected_todo: "T-001", todo_id: "T-001", status: "claimed" };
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
${shellFunction("claim_status")}
${shellFunction("classify_repair_feedback_mismatch")}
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

  // The first invocation: runtime exits 76, repair path fires, decrement
  // creates the v3 ledger with a T-001 entry at remaining=9.
  assert.ok(budget, "expected the budget ledger to exist after the first invocation");
  const entry1 = budget.budgets?.["T-001"];
  assert.ok(entry1, `expected a T-001 ledger entry, got ${JSON.stringify(budget)}`);
  assert.ok(entry1.remaining < 10, `expected decremented budget, got remaining=${entry1.remaining}`);
  assert.equal(entry1.total_consumed, 1, "expected the first consumption recorded");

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
PHASE_LOOP_ACTIVE_RUN_STAMP=run-002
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
${shellFunction("claim_status")}
${shellFunction("classify_repair_feedback_mismatch")}
${shellFunction("get_repair_retry_budget_remaining")}
${shellFunction("decrement_repair_retry_budget")}
${shellFunction("run_brownie_once")}
${shellFunction("supervise")}
supervise
`,
  });
  assert.ifError(result2.error);

  // After the second invocation (restart with a new run stamp), the
  // persisted ledger must show continued consumption for the same T-001
  // entry: the budget does not resurrect across restarts.
  let budget2 = null;
  try { budget2 = JSON.parse(readFileSync(budgetFile, "utf8")); } catch { /* */ }

  assert.ok(budget2, "expected the budget ledger to persist across restarts");
  const entry1After = budget.budgets?.["T-001"];
  const entry2 = budget2.budgets?.["T-001"];
  assert.ok(entry1After && entry2, "expected T-001 entries in both ledger reads");
  assert.ok(entry2.remaining < entry1After.remaining,
    `expected budget to decrease across restart: first=${entry1After.remaining}, second=${entry2.remaining}`);
  assert.equal(entry2.consumed_attempts.includes("run-002"), true,
    "expected the restarted run stamp recorded as a consumed attempt");
});
// ── Test 5: an exhausted entry for another TODO must not block the current one ──
// In the v3 ledger, budgets are keyed per TODO contract.  An exhausted
// T-000 entry must NOT block the supervisor when the active claim is for
// T-001: the pre-dispatch check sees a fresh (sentinel -1) budget, the loop
// proceeds, and decrement initializes the T-001 entry alongside T-000.
test("repair path: exhausted entry for another TODO does not block the current TODO", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    // Ledger carries an exhausted entry for a previous TODO (T-000).
    budgetSeed: {
      schema_version: 3,
      budgets: {
        "T-000": {
          remaining: 0,
          total_consumed: 10,
          contract_fingerprint: "",
          baseline: "",
          failure_causes: {},
          consumed_attempts: [],
          created_at: "fixture",
          last_decrement_at: "fixture",
        },
      },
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
  // The exhausted T-000 entry must not be treated as the current budget.
  assert.doesNotMatch(result.log, /repair_retry_budget_permanent_error/,
    "another TODO's exhausted entry must not be a permanent error");
  assert.doesNotMatch(result.log, /repair_retry_budget_exhausted/,
    "another TODO's exhausted entry must not count as exhausted");
  assert.notEqual(result.status, 76, "supervisor must not exit 76 on another TODO's budget");
  // The repair retry must have been scheduled for the current TODO.
  assert.match(result.log, /repair_feedback_retry_scheduled/,
    "expected repair_feedback_retry_scheduled in supervisor log");
  // The ledger must now hold both entries: T-000 preserved, T-001 fresh.
  assert.ok(result.budget, "expected the budget ledger to exist after the repair retry");
  assert.equal(result.budget.schema_version, 3);
  const t000 = result.budget.budgets?.["T-000"];
  const t001 = result.budget.budgets?.["T-001"];
  assert.ok(t000, "expected the T-000 entry to be preserved");
  assert.equal(t000.remaining, 0, "T-000 entry must remain exhausted");
  assert.ok(t001, "expected a fresh T-001 entry alongside T-000");
  assert.equal(t001.remaining, 9, `expected fresh T001 budget, got remaining=${t001.remaining}`);
  assert.equal(t001.total_consumed, 1);
});

// ── Test 6: total budget of 10 blocks the eleventh dispatch ──
// A fresh TODO starts with remaining=9 (the initializing decrement already
// consumed one of the 10 attempts).  Each exit-76 repair retry consumes one
// more; after the tenth dispatch the ledger is exhausted and the pre-dispatch
// check must block before any further runtime dispatch happens.
test("repair path: total budget of 10 never dispatches an eleventh attempt", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    runtimeBody: `
  PHASE_LOOP_ACTIVE_RUN_STAMP="run-$(cat "$COUNTER_FILE")"
  printf 'always_fail_exit76\\n'
  return 76
`,
    maxIterations: 25,
  });
  assert.equal(result.status, 76, "supervisor must exit 76 once the budget is exhausted");
  assert.match(result.log, /repair_retry_budget_exhausted_pre_dispatch/,
    "expected the pre-dispatch budget exhaustion marker");
  const dispatched = Number(readFileSync(join(result.cwd, "iteration-counter"), "utf8").trim());
  assert.equal(dispatched, 10, `expected exactly 10 runtime dispatches, got ${dispatched}`);
  const entry = result.budget?.budgets?.["T-001"];
  assert.ok(entry, "expected the T-001 ledger entry");
  assert.equal(entry.remaining, 0);
  assert.equal(entry.total_consumed, 10);
  assert.equal(entry.consumed_attempts.length, 10,
    "expected one consumed attempt per dispatch");
});

// ── Test 7: a corrupt ledger stops before any further dispatch ──
// A ledger whose top-level value is an array (not an object) is corrupt.
// The supervisor must record a permanent error and exit 76 WITHOUT
// dispatching the runtime again and WITHOUT re-initializing the file.
test("repair path: corrupt ledger blocks with zero further dispatches", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    budgetSeedRaw: "[1, 2, 3]",
    runtimeBody: `
  printf 'should_never_run\\n'
  return 0
`,
    maxIterations: 5,
  });
  assert.equal(result.status, 76, "corrupt ledger must block with exit 76");
  assert.match(result.log, /repair_retry_budget_permanent_error_pre_dispatch/,
    "expected the pre-dispatch permanent-error marker");
  const dispatched = Number(readFileSync(join(result.cwd, "iteration-counter"), "utf8").trim());
  assert.equal(dispatched, 0, "a corrupt ledger must not trigger any runtime dispatch");
  // The corrupt file must be preserved as-is: only a missing ledger is
  // initialized, a broken one is never overwritten.
  assert.deepEqual(result.budget, [1, 2, 3],
    "the corrupt ledger must not be rewritten or re-initialized");
  assert.match(result.state, /blocked/,
    "expected a blocked status entry");
});

// ── Test 8: A -> B -> A claim swaps cannot resurrect spent budget ──
// The contract fingerprint binds the budget to the TODO contract, not to the
// claim or todo_id spelling.  With T-A already partly spent, swapping the
// claim to T-B (same fingerprint) and back to T-A must keep consuming the
// same entry instead of creating a fresh budget.
test("repair path: A-B-A claim swaps share one budget via contract fingerprint", (t) => {
  const fpSwap = "0123456789abcdef".repeat(4); // 64 lowercase hex chars
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: true,
    claimTodoId: "T-A",
    claimId: "claim-A1",
    claimQueueFingerprint: fpSwap,
    budgetSeed: {
      schema_version: 3,
      budgets: {
        "T-A": {
          remaining: 4,
          total_consumed: 6,
          contract_fingerprint: fpSwap,
          baseline: "",
          failure_causes: {},
          consumed_attempts: ["run-x1", "run-x2", "run-x3", "run-x4", "run-x5", "run-x6"],
          created_at: "fixture",
          last_decrement_at: "fixture",
        },
      },
    },
    runtimeBody: `
  PHASE_LOOP_ACTIVE_RUN_STAMP="run-$(cat "$COUNTER_FILE")"
  local count
  count="$(cat "$COUNTER_FILE")"
  if [ "$count" -eq 2 ]; then
    printf '%s' '{"claim_id":"claim-B","selected_todo":"T-B","todo_id":"T-B","status":"claimed","queue_fingerprint":"${fpSwap}"}' > todo-claims/current.json
  fi
  if [ "$count" -eq 3 ]; then
    printf '%s' '{"claim_id":"claim-A2","selected_todo":"T-A","todo_id":"T-A","status":"claimed","queue_fingerprint":"${fpSwap}"}' > todo-claims/current.json
  fi
  printf 'swap_attempt_exit76\\n'
  return 76
`,
    maxIterations: 15,
  });
  assert.equal(result.status, 76, "supervisor must exit 76 once the shared budget is exhausted");
  const dispatched = Number(readFileSync(join(result.cwd, "iteration-counter"), "utf8").trim());
  // 4 more consumptions (4 -> 0) then the pre-dispatch check blocks.
  assert.equal(dispatched, 4, `expected 4 dispatches before the budget blocked, got ${dispatched}`);
  const budgets = result.budget?.budgets ?? {};
  assert.equal(budgets["T-B"], undefined,
    "claim swap to T-B must not create a separate budget entry");
  const tA = budgets["T-A"];
  assert.ok(tA, "expected the T-A entry to carry the shared budget");
  assert.equal(tA.remaining, 0);
  assert.equal(tA.total_consumed, 10,
    "total budget must not resurrect across claim swaps");
  assert.equal(tA.consumed_attempts.length, 10,
    "expected the six seeded attempts plus four new ones");
  assert.match(result.log, /repair_retry_budget_exhausted_pre_dispatch/,
    "expected the pre-dispatch exhaustion marker");
});

// ── Test 9: missing feedback consumes the bounded mismatch budget ──
// exit 76 with unmatched feedback and no feedback file classifies as
// feedback_missing, which is a bounded reason: it consumes the mismatch
// budget and schedules a retry instead of backing off indefinitely.
test("repair path: missing feedback consumes bounded mismatch budget and recovers", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: false,
    // No feedback file is seeded: classify must report feedback_missing.
    runtimeBody: `
  PHASE_LOOP_ACTIVE_RUN_STAMP="run-$(cat "$COUNTER_FILE")"
  local count
  count="$(cat "$COUNTER_FILE")"
  if [ "$count" -ge 3 ]; then
    printf 'repair_succeeded\\n'
    touch unused-stop
    return 0
  fi
  printf 'missing_feedback_exit76\\n'
  return 76
`,
    maxIterations: 10,
  });
  assert.match(result.log, /repair_feedback_mismatch_retry_scheduled/,
    "expected the bounded mismatch retry marker");
  assert.match(result.log, /mismatch=feedback_missing/,
    "expected the normalized feedback_missing reason");
  const entry = result.budget?.budgets?.["T-001"];
  assert.ok(entry, "expected the T-001 ledger entry");
  assert.equal(entry.remaining, 8,
    "exactly the two mismatched attempts must consume the budget");
  assert.equal(entry.total_consumed, 2);
  assert.deepEqual(entry.consumed_attempts, ["run-1", "run-2"],
    "only the mismatched attempts must be recorded as consumed");
});

// ── Test 10: an integrity-blocked claim is unattributable and stops ──
// When the active claim is integrity_blocked, the feedback mismatch cannot
// be attributed to a repairable run.  The supervisor must stop with a
// blocked status instead of consuming the repair budget.
test("repair path: integrity-blocked claim stops as unattributable", (t) => {
  const result = runSupervisorRepair(t, {
    retryCap: 3,
    feedbackMatch: false,
    claimStatus: "integrity_blocked",
    runtimeBody: `
  printf 'integrity_blocked_exit76\\n'
  return 76
`,
    maxIterations: 5,
  });
  assert.equal(result.status, 76, "unattributable mismatch must exit 76");
  assert.match(result.log, /repair_feedback_unattributable/,
    "expected the unattributable marker in the supervisor log");
  const dispatched = Number(readFileSync(join(result.cwd, "iteration-counter"), "utf8").trim());
  assert.equal(dispatched, 1, "exactly one dispatch must occur before the blocked stop");
  // The budget must not be consumed for an unattributable mismatch.
  assert.equal(result.budget, null,
    "an unattributable mismatch must not initialize or consume the ledger");
  assert.match(result.state, /blocked/, "expected a blocked status entry");
});
