import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const defaultRepoRoot = path.resolve(__dirname, '..');
const hermeticTestEnvironmentPrefix = 'BROWNIE_';
// Exclude only runtime products at the workspace root.  Test fixtures may
// intentionally contain a `.brownie` directory (for example, historical
// durable-store fixtures), and removing nested directories would change what
// the native test suite actually verifies.
const hermeticRustTestCopyExcludedRootNames = new Set([
  '.brownie',
  '.git',
  'coverage',
  'dist',
  'node_modules',
  'target'
]);

export function validateTraceBindingSchema(payload) {
  if (!payload || typeof payload !== 'object') {
    return { valid: false, error: 'Payload must be a non-null object' };
  }
  const { traceId, binding, schemaVersion } = payload;
  if (typeof traceId !== 'string' || traceId.length === 0) {
    return { valid: false, error: 'traceId must be a non-empty string' };
  }
  if (typeof binding !== 'string' || binding.length === 0) {
    return { valid: false, error: 'binding must be a non-empty string' };
  }
  if (typeof schemaVersion !== 'string' || schemaVersion.length === 0) {
    return { valid: false, error: 'schemaVersion must be a non-empty string' };
  }
  return { valid: true, traceId, binding, schemaVersion };
}

export function handleTraceBindingValidation(args) {
  if (!args || typeof args !== 'object') {
    return { valid: false, error: 'Args must be a non-null object' };
  }
  const { traceId, binding, schemaVersion, payload } = args;
  const schemaResult = validateTraceBindingSchema({ traceId, binding, schemaVersion });
  if (!schemaResult.valid) {
    return { valid: false, error: schemaResult.error };
  }
  return { valid: true, traceId, binding, schemaVersion, payload };
}

export function runTraceBindingValidationCLI(args) {
  const { traceId, binding, schemaVersion } = args;
  const result = handleTraceBindingValidation({ traceId, binding, schemaVersion, payload: args });
  console.log(JSON.stringify(result, null, 2));
  return result;
}

export function validateReleaseEvidence(claim) {
  if (!claim || typeof claim !== 'object') {
    return { valid: false, error: 'Claim must be a non-null object' };
  }
  const { claimId, queueGeneration, queueFingerprint, runStamp } = claim;
  if (typeof claimId !== 'string' || claimId.length === 0) {
    return { valid: false, error: 'claimId must be a non-empty string' };
  }
  if (typeof queueGeneration !== 'string' || queueGeneration.length === 0) {
    return { valid: false, error: 'queueGeneration must be a non-empty string' };
  }
  if (typeof queueFingerprint !== 'string' || queueFingerprint.length === 0) {
    return { valid: false, error: 'queueFingerprint must be a non-empty string' };
  }
  if (typeof runStamp !== 'string' || runStamp.length === 0) {
    return { valid: false, error: 'runStamp must be a non-empty string' };
  }
  return { valid: true, claimId, queueGeneration, queueFingerprint, runStamp };
}

export function validateTraceBindingPayload(payload) {
  if (!payload || typeof payload !== 'object') {
    return { valid: false, error: 'Payload must be a non-null object' };
  }
  const { traceId, binding, schemaVersion } = payload;
  if (typeof traceId !== 'string' || traceId.length === 0) {
    return { valid: false, error: 'traceId must be a non-empty string' };
  }
  if (typeof binding !== 'string' || binding.length === 0) {
    return { valid: false, error: 'binding must be a non-empty string' };
  }
  if (typeof schemaVersion !== 'string' || schemaVersion.length === 0) {
    return { valid: false, error: 'schemaVersion must be a non-empty string' };
  }
  return { valid: true, traceId, binding, schemaVersion };
}

export function validateTraceBinding(args) {
  const schemaResult = validateTraceBindingSchema(args);
  if (!schemaResult.valid) {
    return schemaResult;
  }
  return { valid: true, traceId: schemaResult.traceId, binding: schemaResult.binding, schemaVersion: schemaResult.schemaVersion };
}

export function parseTraceBindingPayload(payload) {
  const validation = validateTraceBindingPayload(payload);
  if (!validation.valid) {
    return { parsed: false, error: validation.error };
  }
  return {
    parsed: true,
    traceId: validation.traceId,
    binding: validation.binding,
    schemaVersion: validation.schemaVersion,
    payload: validation.payload
  };
}

export const requiredReleaseGateCommands = [
  {
    id: 'rust_fmt',
    category: 'rust_quality',
    command: 'cargo',
    args: ['fmt', '--all', '--', '--check']
  },
  {
    id: 'rust_check',
    category: 'rust_quality',
    command: 'cargo',
    args: ['check', '--workspace', '--all-targets', '--all-features']
  },
  {
    id: 'rust_clippy',
    category: 'rust_quality',
    command: 'cargo',
    args: ['clippy', '--workspace', '--all-targets', '--all-features', '--', '-D', 'warnings']
  },
  {
    id: 'rust_test',
    category: 'rust_quality',
    command: 'cargo',
    args: ['test', '--workspace', '--all-features', '--', '--test-threads=1']
  },
  {
    id: 'pnpm_install_frozen',
    category: 'node_quality',
    command: 'pnpm',
    args: ['install', '--frozen-lockfile']
  },
  {
    id: 'node_check',
    category: 'node_quality',
    command: 'pnpm',
    args: ['--workspace-root', 'check']
  },
  {
    id: 'node_test',
    category: 'node_quality',
    command: 'pnpm',
    args: ['--workspace-root', 'test']
  },
  {
    id: 'node_build',
    category: 'node_quality',
    command: 'pnpm',
    args: ['--workspace-root', 'build']
  },
  {
    id: 'release_contract_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:release-contract']
  },
  {
    id: 'release_contract_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:release-contract:test']
  },
  {
    id: 'trace_binding_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:trace-binding']
  },
  {
    id: 'trace_binding_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:trace-binding:test']
  },
  {
    id: 'dependency_security_license_audit',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:dependency-security-license-audit']
  },
  {
    id: 'dependency_security_license_audit_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:dependency-security-license-audit']
  },
  {
    id: 'dependency_security_license_audit_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:dependency-security-license-audit:test']
  },
  {
    id: 'local_release_targets_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:local-release-targets']
  },
  {
    id: 'local_release_artifacts_all_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:local-artifacts:all:test']
  },
  {
    id: 'local_release_artifacts_all',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:local-artifacts:all']
  },

  {
    id: 'supply_chain_artifact_evidence_generate',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:supply-chain-artifact-evidence']
  },
  {
    id: 'supply_chain_artifact_evidence_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:supply-chain-artifact-evidence']
  },
  {
    id: 'supply_chain_artifact_evidence_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:supply-chain-artifact-evidence:test']
  },
  {
    id: 'runtime_operational_evidence_generate',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:runtime-operational-evidence']
  },
  {
    id: 'runtime_operational_evidence_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:runtime-operational-evidence']
  },
  {
    id: 'runtime_operational_evidence_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:runtime-operational-evidence:test']
  },
  {
    id: 'release_integrity_verify',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:integrity-verify']
  },
  {
    id: 'owner_governance_evidence_generate',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'release:owner-governance-evidence']
  },
  {
    id: 'owner_governance_evidence_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:owner-governance-evidence']
  },
  {
    id: 'modepack_distribution_trust_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:modepack-distribution-trust']
  },
  {
    id: 'modepack_distribution_trust_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:modepack-distribution-trust:test']
  },
  {
    id: 'owner_governance_evidence_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:owner-governance-evidence:test']
  },
  {
    id: 'phase_loop_actor_separation_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:phase-loop-actor-separation']
  },
  {
    id: 'phase_loop_actor_separation_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:phase-loop-actor-separation:test']
  },
  {
    id: 'phase_loop_embedded_python_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:phase-loop-embedded-python']
  },
  {
    id: 'phase_loop_embedded_python_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:phase-loop-embedded-python:test']
  },
  {
    id: 'brownie_work_product_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:brownie-work-product']
  },
  {
    id: 'brownie_work_product_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:brownie-work-product:test']
  },
  {
    id: 'bdk_agent_skills_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:bdk-agent-skills']
  },
  {
    id: 'bdk_agent_skills_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:bdk-agent-skills:test']
  },
  {
    id: 'phase_loop_todo_evaluator_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'phase-loop:todo-evaluator:test']
  },
  {
    id: 'phase_loop_supervisor_diagnose_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'phase-loop:supervisor-diagnose:test']
  },
  {
    id: 'phase_loop_supervisor_control_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'phase-loop:supervisor-control:test']
  },
  {
    id: 'todo_decomposition_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:todo-decomposition']
  },
  {
    id: 'todo_decomposition_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:todo-decomposition:test']
  },
  {
    id: 'runtime_release_readiness_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:runtime-release-readiness']
  },
  {
    id: 'release_evidence_semantic_consistency_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:release-evidence-semantic-consistency']
  },
  {
    id: 'release_evidence_semantic_consistency_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:release-evidence-semantic-consistency:test']
  },
  {
    id: 'product_completion_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:product-completion']
  },
  {
    id: 'phase_value_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:phase-value']
  },
  {
    id: 'bdk_public_harness_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:bdk-public-harness']
  },
  {
    id: 'bdk_public_harness_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:bdk-public-harness:test']
  },
  {
    id: 'bdk_public_harness_evaluator_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'bdk:harness:evaluate:test']
  },
  {
    id: 'durable_schema_migration_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:durable-schema-migration']
  },
  {
    id: 'protocol_event_canonization_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:protocol-event-canonization']
  },
  {
    id: 'ledger_contract_single_source_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:ledger-contract-single-source']
  },
  {
    id: 'ledger_contract_single_source_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:ledger-contract-single-source:test']
  },
  {
    id: 'historical_ledger_fixtures_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:historical-ledger-fixtures']
  },
  {
    id: 'historical_ledger_fixtures_guard_test',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:historical-ledger-fixtures:test']
  },
  {
    id: 'runtime_module_decomposition_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:runtime-module-decomposition']
  },
  {
    id: 'platform_deadline_durability_guard',
    category: 'brownie_release_guard',
    command: 'pnpm',
    args: ['--workspace-root', 'guard:platform-deadline-durability']
  },
  {
    id: 'rrp3_process_loss_e2e',
    category: 'brownie_recovery_regression',
    command: 'pnpm',
    args: ['--workspace-root', 'test:rrp3-process-loss']
  }
];

function isMainModule() {
  return process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
}

function parseArgs(argv) {
  const options = {
    dryRun: false,
    repoRoot: defaultRepoRoot,
    evidencePath: null,
    validateTraceBinding: false,
    traceBindingPayload: null,
    testSchema: false
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--') {
      continue;
    } else if (arg === '--dry-run') {
      options.dryRun = true;
    } else if (arg === '--repo-root') {
      options.repoRoot = path.resolve(argv[++index] ?? '');
    } else if (arg === '--evidence') {
      options.evidencePath = path.resolve(argv[++index] ?? '');
    } else if (arg === '--validate-trace-binding') {
      options.validateTraceBinding = true;
      const next = argv[index + 1];
      if (next && !next.startsWith('--')) {
        try {
          options.traceBindingPayload = JSON.parse(next);
        } catch (error) {
          throw new Error(`Invalid --validate-trace-binding JSON payload: ${error.message}`);
        }
        index += 1;
      }
    } else if (arg === '--test-schema') {
      options.testSchema = true;
    } else {
      throw new Error(`Unknown release-gate argument: ${arg}`);
    }
  }
  return options;
}

function runTraceBindingSchemaSelfTest() {
  const valid = validateTraceBindingPayload({
    traceId: 'trace-self-test',
    binding: 'artifact',
    schemaVersion: '1'
  });
  const invalid = validateTraceBindingPayload({
    traceId: '',
    binding: 'artifact',
    schemaVersion: '1'
  });
  return {
    valid:
      valid.valid === true &&
      invalid.valid === false &&
      typeof invalid.error === 'string' &&
      invalid.error.length > 0,
    valid_case: valid,
    invalid_case: invalid
  };
}

function gitValue(repoRoot, args) {
  const result = spawnSync('git', args, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  });
  if (result.status !== 0) {
    return null;
  }
  return result.stdout.trim();
}

function readRuntimeReleaseReady(repoRoot) {
  try {
    const contract = JSON.parse(
      fs.readFileSync(path.join(repoRoot, 'docs/architecture/runtime-release-contract.json'), 'utf8')
    );
    return contract.runtime_release_ready === true;
  } catch {
    return false;
  }
}

export function releaseGateCommandEnvironmentProfile(entry) {
  return entry?.id === 'rust_test' ? 'hermetic_rust_test_workspace_copy' : 'selected_deployment';
}

export function isExcludedFromHermeticRustTestCopy(repoRoot, candidatePath) {
  const relative = path.relative(path.resolve(repoRoot), path.resolve(candidatePath));
  if (relative === '' || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
    return false;
  }
  const [rootSegment] = relative.split(path.sep);
  return hermeticRustTestCopyExcludedRootNames.has(rootSegment);
}

export function prepareHermeticRustTestWorkspace(repoRoot, ephemeralRoot) {
  const sourceRoot = path.resolve(repoRoot);
  const workspaceRoot = path.resolve(ephemeralRoot, 'workspace');
  fs.cpSync(sourceRoot, workspaceRoot, {
    recursive: true,
    filter: (source) => !isExcludedFromHermeticRustTestCopy(sourceRoot, source)
  });
  const init = spawnSync('git', ['init', '--quiet'], {
    cwd: workspaceRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  });
  if (init.status !== 0) {
    throw new Error(`failed to initialize hermetic Rust test workspace: ${(init.stderr ?? '').trim()}`);
  }
  const stage = spawnSync('git', ['add', '--all'], {
    cwd: workspaceRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  });
  if (stage.status !== 0) {
    throw new Error(`failed to stage hermetic Rust test workspace: ${(stage.stderr ?? '').trim()}`);
  }
  return workspaceRoot;
}

export function buildReleaseGateCommandEnvironment(entry, sourceEnvironment = process.env, options = {}) {
  const environment = {
    ...sourceEnvironment,
    CARGO_INCREMENTAL: '0',
    CARGO_PROFILE_DEV_DEBUG: '0',
    CARGO_TERM_COLOR: 'never'
  };

  if (releaseGateCommandEnvironmentProfile(entry) === 'hermetic_rust_test_workspace_copy') {
    for (const name of Object.keys(environment)) {
      if (name.startsWith(hermeticTestEnvironmentPrefix)) {
        delete environment[name];
      }
    }
    if (typeof options.cargoTargetDir === 'string' && path.isAbsolute(options.cargoTargetDir)) {
      environment.CARGO_TARGET_DIR = options.cargoTargetDir;
    }
  }

  return environment;
}

function runCommand(repoRoot, entry) {
  const startedAt = new Date().toISOString();
  const environmentProfile = releaseGateCommandEnvironmentProfile(entry);
  const ephemeralRustTestRoot =
    environmentProfile === 'hermetic_rust_test_workspace_copy'
      ? fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-release-gate-rust-test-'))
      : null;
  const hermeticRustTestWorkspace = ephemeralRustTestRoot
    ? prepareHermeticRustTestWorkspace(repoRoot, ephemeralRustTestRoot)
    : null;
  try {
    const result = spawnSync(entry.command, entry.args, {
      cwd: hermeticRustTestWorkspace ?? repoRoot,
      encoding: 'utf8',
      env: buildReleaseGateCommandEnvironment(entry, process.env, {
        cargoTargetDir: ephemeralRustTestRoot ? path.join(ephemeralRustTestRoot, 'target') : null
      }),
      stdio: ['ignore', 'pipe', 'pipe']
    });
    return {
      id: entry.id,
      category: entry.category,
      command: [entry.command, ...entry.args].join(' '),
      environment_profile: environmentProfile,
      runtime_store: hermeticRustTestWorkspace ? 'ephemeral_workspace_copy' : null,
      started_at: startedAt,
      finished_at: new Date().toISOString(),
      exit_code: result.status,
      passed: result.status === 0,
      stdout_tail: (result.stdout ?? '').slice(-4000),
      stderr_tail: (result.stderr ?? '').slice(-4000)
    };
  } finally {
    if (ephemeralRustTestRoot) {
      fs.rmSync(ephemeralRustTestRoot, { recursive: true, force: true });
    }
  }
}

export function buildReleaseGatePlan(options = {}) {
  const repoRoot = options.repoRoot ?? defaultRepoRoot;
  return {
    schema_version: 1,
    gate_id: 'brownie-runtime-release-gate-v1',
    repo_root: repoRoot,
    commit: gitValue(repoRoot, ['rev-parse', 'HEAD']),
    commands: requiredReleaseGateCommands.map((entry) => ({
      id: entry.id,
      category: entry.category,
      command: [entry.command, ...entry.args].join(' ')
    }))
  };
}

export function runReleaseGate(options = {}) {
  const repoRoot = options.repoRoot ?? defaultRepoRoot;
  const evidence = {
    ...buildReleaseGatePlan({ repoRoot }),
    started_at: new Date().toISOString(),
    finished_at: null,
    mandatory_gate_passed: false,
    runtime_release_ready: false,
    release_ready: false,
    command_results: []
  };

  for (const entry of requiredReleaseGateCommands) {
    const result = runCommand(repoRoot, entry);
    evidence.command_results.push(result);
    if (!result.passed) {
      break;
    }
  }

  evidence.finished_at = new Date().toISOString();
  evidence.mandatory_gate_passed =
    evidence.command_results.length === requiredReleaseGateCommands.length &&
    evidence.command_results.every((result) => result.passed);
  evidence.runtime_release_ready =
    evidence.mandatory_gate_passed === true && readRuntimeReleaseReady(repoRoot) === true;
  evidence.release_ready = evidence.runtime_release_ready;
  return evidence;
}

// P0-4 item 4: the shipping decision requires BOTH the mandatory command gate
// and runtime release readiness. Dry-run plans are advisory and never fail.
export function releaseGateExitCode(evidence, options = {}) {
  if (options.dryRun) {
    return 0;
  }
  if (
    !evidence ||
    evidence.mandatory_gate_passed !== true ||
    evidence.runtime_release_ready !== true
  ) {
    return 1;
  }
  return 0;
}

if (isMainModule()) {
  try {
    const options = parseArgs(process.argv.slice(2));
    if (options.validateTraceBinding) {
      const payload = options.testSchema
        ? {
            traceId: 'trace-self-test',
            binding: 'artifact',
            schemaVersion: '1'
          }
        : options.traceBindingPayload;
      if (!payload) {
        throw new Error('--validate-trace-binding requires either a JSON payload or --test-schema.');
      }
      const result = options.testSchema ? runTraceBindingSchemaSelfTest() : validateTraceBindingPayload(payload);
      process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
      if (result.valid !== true) {
        process.exit(1);
      }
      process.exit(0);
    }

    const evidence = options.dryRun
      ? buildReleaseGatePlan({ repoRoot: options.repoRoot })
      : runReleaseGate({ repoRoot: options.repoRoot });
    const output = `${JSON.stringify(evidence, null, 2)}\n`;
    if (options.evidencePath) {
      fs.mkdirSync(path.dirname(options.evidencePath), { recursive: true });
      fs.writeFileSync(options.evidencePath, output);
    }
    process.stdout.write(output);
    if (releaseGateExitCode(evidence, { dryRun: options.dryRun }) !== 0) {
      process.exit(1);
    }
  } catch (error) {
    console.error(`Release gate failed before execution: ${error.message}`);
    process.exit(1);
  }
}
