import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { requiredReleaseGateCommands } from './release-gate.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const defaultRepoRoot = path.resolve(__dirname, '..');
const defaultContractPath = 'docs/architecture/runtime-release-contract.json';
const defaultAuditPath = 'docs/architecture/runtime-release-readiness-audit.json';
const defaultPackagePath = 'package.json';
const defaultVsixPackagePath = 'extensions/brownie-vsix/package.json';

export const requiredConditionIds = [
  'required_before_release_closed',
  'product_completion_guard',
  'mandatory_ci_success',
  'os_artifacts_generated',
  'artifact_smoke_tests',
  'security_dependency_secret_scans',
  'sbom_generated',
  'checksums_generated',
  'signature_or_integrity_proof',
  'provenance_generated',
  'tested_commit_matches_artifact',
  'no_unresolved_release_blockers',
  'supply_chain_evidence_bound',
];

const allowedStatuses = new Set([
  'pending',
  'in_progress',
  'blocked',
  'satisfied',
  'not_applicable',
]);

const requiredRuntimeItems = new Map([
  [
    'E-18a-runtime-llm-client-convergence',
    { priority: 'P0', status: 'implemented_sufficient', debt: 'closed' },
  ],
  [
    'E-18b-runtime-codebase-indexing',
    { priority: 'P0', status: 'implemented_sufficient', debt: 'closed' },
  ],
  [
    'E-18c-runtime-controlled-tool-execution',
    { priority: 'P0', status: 'implemented_sufficient', debt: 'closed' },
  ],
  [
    'E-18d-runtime-release-engineering-contract',
    { priority: 'P0', status: 'implemented_sufficient', debt: 'closed' },
  ],
]);

function requireValue(condition, errors, message) {
  if (!condition) {
    errors.push(message);
  }
}

function isNonEmptyString(value) {
  return typeof value === 'string' && value.trim().length > 0;
}

function sha256(text) {
  return `sha256:${crypto.createHash('sha256').update(text, 'utf8').digest('hex')}`;
}

export function computeReadinessAuditContentSha256(auditText) {
  return sha256(auditText);
}

function computeGitCommitTrace(repoRoot = defaultRepoRoot) {
  const get = (args) => {
    const result = spawnSync('git', args, { cwd: repoRoot, encoding: 'utf8' });
    if (result.status !== 0) {
      throw new Error(`git ${args.join(' ')} failed: ${result.stderr.trim()}`);
    }
    return result.stdout.trim();
  };

  const commit = get(['rev-parse', 'HEAD']);
  const tree = get(['rev-parse', 'HEAD^{tree}']);
  const branch = get(['rev-parse', '--abbrev-ref', 'HEAD']);

  return {
    commit,
    tree,
    branch,
    source_url: null,
    source_tag: null,
    source_archive_sha256: null,
    build_workflow_run_id: null,
    build_attempt: null,
    tested_commit: commit,
    readiness_audit_content_sha256: null,
  };
}

function validateCommitTrace(commitTrace, errors, contractPath) {
  requireValue(
    commitTrace && typeof commitTrace === 'object',
    errors,
    `${contractPath} commit_trace must be an object.`
  );
  if (!commitTrace) {
    return;
  }

  requireValue(
    isNonEmptyString(commitTrace.commit) &&
      /^[0-9a-f]{40}$/.test(commitTrace.commit),
    errors,
    `${contractPath} commit_trace.commit must be a full 40-character Git object ID.`
  );
  requireValue(
    isNonEmptyString(commitTrace.tree) &&
      /^[0-9a-f]{40}$/.test(commitTrace.tree),
    errors,
    `${contractPath} commit_trace.tree must be a full 40-character Git object ID.`
  );
  requireValue(
    isNonEmptyString(commitTrace.branch),
    errors,
    `${contractPath} commit_trace.branch must be non-empty.`
  );
  requireValue(
    isNonEmptyString(commitTrace.tested_commit) &&
      /^[0-9a-f]{40}$/.test(commitTrace.tested_commit),
    errors,
    `${contractPath} commit_trace.tested_commit must be a full 40-character Git object ID.`
  );
}

function validateArtifactTopology(topology, errors, contractPath) {
  requireValue(
    topology && typeof topology === 'object',
    errors,
    `${contractPath} artifact_topology must be an object.`
  );
  if (!topology) {
    return;
  }

  const canonicalTargets = ['darwin-arm64', 'linux-arm64', 'linux-x64', 'win32-x64'];
  const targetIds = Array.isArray(topology.targets)
    ? topology.targets.map((target) => target?.target_id)
    : [];

  requireValue(
    Array.isArray(topology.targets) && topology.targets.length === canonicalTargets.length,
    errors,
    `${contractPath} artifact_topology.targets must contain exactly ${canonicalTargets.length} targets.`
  );

  for (const targetId of canonicalTargets) {
    requireValue(
      targetIds.includes(targetId),
      errors,
      `${contractPath} artifact_topology.targets must include ${targetId}.`
    );
  }

  for (const targetId of targetIds) {
    requireValue(
      canonicalTargets.includes(targetId),
      errors,
      `${contractPath} artifact_topology.targets contains non-canonical target ${targetId}.`
    );
  }

  requireValue(
    Array.isArray(topology.required_supply_chain_checks) &&
      topology.required_supply_chain_checks.length > 0,
    errors,
    `${contractPath} artifact_topology.required_supply_chain_checks must be non-empty.`
  );
}

function validateContract({
  contract,
  contractPath,
  audit,
  readinessAuditContentSha256,
  artifactTopology,
  strictMode,
}) {
  const errors = [];

  requireValue(
    Number.isInteger(contract.schema_version) && contract.schema_version > 0,
    errors,
    `${contractPath} schema_version must be a positive integer.`
  );
  requireValue(
    contract.contract_id === 'runtime-release-engineering-contract-v1',
    errors,
    `${contractPath} contract_id must identify the Runtime release engineering contract.`
  );
  requireValue(contract.owner === 'runtime', errors, `${contractPath} owner must be runtime.`);
  requireValue(contract.phase === 'RRP-8.7', errors, `${contractPath} phase must be RRP-8.7.`);

  // Split dev format-check from strict ship gate:
  // - strictMode=false (dev): require runtime_release_ready === false
  // - strictMode=true (ship gate): accept boolean but enforce consistency with audit
  if (!strictMode) {
    requireValue(
      contract.runtime_release_ready === false,
      errors,
      `${contractPath} must keep runtime_release_ready false until all release evidence exists.`
    );
  } else {
    requireValue(
      typeof contract.runtime_release_ready === 'boolean',
      errors,
      `${contractPath} runtime_release_ready must be a boolean.`
    );

    // When strict mode and release_ready=true, audit must be satisfied
    if (contract.runtime_release_ready === true) {
      requireValue(
        audit.release_engineering_contract?.status === 'satisfied',
        errors,
        `${contractPath} runtime_release_ready=true requires audit.release_engineering_contract.status=satisfied.`
      );
    }
  }

  validateCommitTrace(contract.commit_trace, errors, contractPath);
  requireValue(
    contract.commit_trace?.readiness_audit_content_sha256 === readinessAuditContentSha256,
    errors,
    `${contractPath} commit_trace.readiness_audit_content_sha256 must match the current readiness audit content SHA-256.`
  );

  const conditions = Array.isArray(contract.release_ready_conditions) ? contract.release_ready_conditions : [];
  const conditionById = new Map(conditions.map((condition) => [condition?.id, condition]));
  for (const id of requiredConditionIds) {
    const condition = conditionById.get(id);
    requireValue(Boolean(condition), errors, `${contractPath} release_ready_conditions must include ${id}.`);
    if (condition) {
      requireValue(condition.release_blocking === true, errors, `${contractPath} ${id} must be release_blocking.`);
      requireValue(isNonEmptyString(condition.status), errors, `${contractPath} ${id} status must be non-empty.`);
      requireValue(Array.isArray(condition.required_evidence) && condition.required_evidence.length > 0, errors, `${contractPath} ${id} required_evidence must be non-empty.`);
    }
  }

  // In dev mode (non-strict), require at least one condition not satisfied
  // In strict mode with ready=true, require all conditions satisfied
  if (!strictMode) {
    requireValue(
      conditions.some((condition) => condition.status !== 'satisfied'),
      errors,
      `${contractPath} must not mark every release condition satisfied while runtime_release_ready is false.`
    );
  } else if (contract.runtime_release_ready === true) {
    const unsatisfied = conditions.filter((condition) => condition.status !== 'satisfied');
    requireValue(
      unsatisfied.length === 0,
      errors,
      `${contractPath} runtime_release_ready=true requires all release conditions satisfied. Found ${unsatisfied.length} unsatisfied: ${unsatisfied.map((c) => c.id).join(', ')}.`
    );
  }

  const readinessReleaseBlockers = Array.isArray(audit.release_blockers) ? audit.release_blockers : [];
  const unresolvedBlockerCondition = conditionById.get('no_unresolved_release_blockers');
  if (unresolvedBlockerCondition) {
    if (readinessReleaseBlockers.length > 0) {
      requireValue(
        unresolvedBlockerCondition.status !== 'satisfied',
        errors,
        `${contractPath} no_unresolved_release_blockers cannot be satisfied while audit has unresolved blockers.`
      );
    }
  }

  validateArtifactTopology(artifactTopology, errors, contractPath);

  return errors;
}

async function main() {
  const args = process.argv.slice(2);
  const strictMode = args.includes('--strict');
  const contractPath = args.includes('--contract') ? args[args.indexOf('--contract') + 1] : defaultContractPath;
  const auditPath = args.includes('--audit') ? args[args.indexOf('--audit') + 1] : defaultAuditPath;
  const packagePath = args.includes('--package') ? args[args.indexOf('--package') + 1] : defaultPackagePath;
  const vsixPackagePath = args.includes('--vsix-package') ? args[args.indexOf('--vsix-package') + 1] : defaultVsixPackagePath;
  const repoRoot = args.includes('--repo-root') ? args[args.indexOf('--repo-root') + 1] : defaultRepoRoot;

  const contractFullPath = path.resolve(repoRoot, contractPath);
  const auditFullPath = path.resolve(repoRoot, auditPath);
  const packageFullPath = path.resolve(repoRoot, packagePath);
  const vsixPackageFullPath = path.resolve(repoRoot, vsixPackagePath);

  if (!fs.existsSync(contractFullPath)) {
    console.error(`[error] Contract file not found: ${contractPath}`);
    process.exit(1);
  }
  if (!fs.existsSync(auditFullPath)) {
    console.error(`[error] Audit file not found: ${auditPath}`);
    process.exit(1);
  }
  if (!fs.existsSync(packageFullPath)) {
    console.error(`[error] Package file not found: ${packagePath}`);
    process.exit(1);
  }
  if (!fs.existsSync(vsixPackageFullPath)) {
    console.error(`[error] VSIX package file not found: ${vsixPackagePath}`);
    process.exit(1);
  }

  const contractText = fs.readFileSync(contractFullPath, 'utf8');
  const auditText = fs.readFileSync(auditFullPath, 'utf8');
  const packageText = fs.readFileSync(packageFullPath, 'utf8');
  const vsixPackageText = fs.readFileSync(vsixPackageFullPath, 'utf8');

  let contract;
  let audit;
  let packageJson;
  let vsixPackageJson;

  try {
    contract = JSON.parse(contractText);
  } catch (error) {
    console.error(`[error] Failed to parse ${contractPath}: ${error.message}`);
    process.exit(1);
  }

  try {
    audit = JSON.parse(auditText);
  } catch (error) {
    console.error(`[error] Failed to parse ${auditPath}: ${error.message}`);
    process.exit(1);
  }

  try {
    packageJson = JSON.parse(packageText);
  } catch (error) {
    console.error(`[error] Failed to parse ${packagePath}: ${error.message}`);
    process.exit(1);
  }

  try {
    vsixPackageJson = JSON.parse(vsixPackageText);
  } catch (error) {
    console.error(`[error] Failed to parse ${vsixPackagePath}: ${error.message}`);
    process.exit(1);
  }

  const readinessAuditContentSha256 = sha256(auditText);
  const artifactTopology = contract.artifact_topology ?? {};

  const errors = validateContract({
    contract,
    contractPath,
    audit,
    readinessAuditContentSha256,
    artifactTopology,
    strictMode,
  });

  if (errors.length > 0) {
    console.error(`[error] ${contractPath} validation failed:`);
    for (const error of errors) {
      console.error(`  - ${error}`);
    }
    process.exit(1);
  }

  // Verify release gate commands are available
  for (const command of requiredReleaseGateCommands) {
    const result = spawnSync(command.command, command.args, {
      cwd: repoRoot,
      encoding: 'utf8',
    });
    if (result.status !== 0) {
      console.error(`[error] Release gate command failed: ${command.command} ${command.args.join(' ')}`);
      process.exit(1);
    }
  }

  console.log(`[ok] ${contractPath} validation passed${strictMode ? ' (strict mode)' : ''}`);
}

if (import.meta.url === pathToFileURL(__filename).href && process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename)) {
  await main();
}
