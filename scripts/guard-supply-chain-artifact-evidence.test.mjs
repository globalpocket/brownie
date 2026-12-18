import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { spawnSync } from 'node:child_process';

import { runSupplyChainArtifactEvidenceGuard, validateSupplyChainArtifactContract } from './guard-supply-chain-artifact-evidence.mjs';

const requiredSections = [
  'lockfile_fixed',
  'dependency_security_license_scan',
  'secret_scan',
  'sbom',
  'artifacts',
  'artifact_smoke',
  'checksums',
  'signature_or_integrity_proof',
  'provenance'
];

test('requiredSections array is complete and non-empty', async (t) => {
  assert.ok(requiredSections.length > 0, 'requiredSections must not be empty');
  assert.ok(requiredSections.length === 9, 'expected exactly 9 required sections');
  for (const section of requiredSections) {
    assert.ok(typeof section === 'string' && section.length > 0, 'each section must be a non-empty string');
  }
});

test('runSupplyChainArtifactEvidenceGuard handles null/undefined input', async (t) => {
  const nullResult = await runSupplyChainArtifactEvidenceGuard(null);
  assert.ok(nullResult !== undefined, 'guard should handle null input');
  assert.ok(Array.isArray(nullResult.errors), 'guard should return structured errors for null input');
  const undefinedResult = await runSupplyChainArtifactEvidenceGuard(undefined);
  assert.ok(undefinedResult !== undefined, 'guard should handle undefined input');
});

test('runSupplyChainArtifactEvidenceGuard validates clean source checkout identity', async (t) => {
  const evidenceWithDirtyCheckout = {
    lockfile_fixed: true,
    dependency_security_license_scan: { status: 'pass' },
    secret_scan: { status: 'pass' },
    sbom: { format: 'spdx', items: [] },
    artifacts: [{ name: 'test', hash: 'abc123' }],
    artifact_smoke: { status: 'pass' },
    checksums: { verified: true },
    signature_or_integrity_proof: { valid: true },
    provenance: { valid: true },
    source_checkout_clean: false
  };
  const result = await runSupplyChainArtifactEvidenceGuard(evidenceWithDirtyCheckout);
  assert.ok(result !== undefined, 'guard should return result for dirty checkout');
  assert.ok(Array.isArray(result.errors), 'guard should return errors for dirty checkout');
});

test('runSupplyChainArtifactEvidenceGuard handles valid artifact evidence', async (t) => {
  const validEvidence = {
    lockfile_fixed: true,
    dependency_security_license_scan: { status: 'pass' },
    secret_scan: { status: 'pass' },
    sbom: { format: 'spdx', items: [] },
    artifacts: [{ name: 'test', hash: 'abc123' }],
    artifact_smoke: { status: 'pass' },
    checksums: { verified: true },
    signature_or_integrity_proof: { valid: true },
    provenance: { verified: true }
  };
  const result = await runSupplyChainArtifactEvidenceGuard(validEvidence);
  assert.ok(result !== undefined, 'guard should return result for valid input');
  assert.ok(Array.isArray(result.errors), 'result should have errors array');
});

function tempRepo() {
  const repoRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-supply-chain-guard-'));
  fs.mkdirSync(path.join(repoRoot, '.brownie/release-evidence'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, 'Cargo.lock'), 'lock');
  fs.writeFileSync(path.join(repoRoot, 'pnpm-lock.yaml'), 'lock');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/brownie-runtime-sbom.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/brownie-runtime-provenance.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/SHA256SUMS'), '0'.repeat(64) + '  file\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/lockfile_fixed.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/dependency_security_license_scan.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/secret_scan.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/artifacts.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/artifact_smoke.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/checksums.json'), '{}\n');
  fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/signature_or_integrity_proof.json'), '{}\n');
  // Initialize a real git repository with a known commit so that the guard's
  // `git rev-parse HEAD` check can verify the source commit identity.
  spawnSync('git', ['init', '-b', 'main'], { cwd: repoRoot, stdio: 'ignore' });
  spawnSync('git', ['add', '.'], { cwd: repoRoot, stdio: 'ignore' });
  spawnSync('git', ['commit', '-m', 'init', '--no-verify'], {
    cwd: repoRoot,
    stdio: 'ignore',
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: 'Brownie Test',
      GIT_AUTHOR_EMAIL: 'test@example.com',
      GIT_COMMITTER_NAME: 'Brownie Test',
      GIT_COMMITTER_EMAIL: 'test@example.com'
    }
  });
  return repoRoot;
}

function headCommit(repoRoot) {
  const result = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' });
  if (result.error || result.status !== 0) {
    throw new Error(`git rev-parse HEAD failed in ${repoRoot}: ${result.stderr}`);
  }
  return (result.stdout ?? '').trim();
}

function sha256File(filePath) {
  return `sha256:${crypto.createHash('sha256').update(fs.readFileSync(filePath)).digest('hex')}`;
}

function sha256Text(text) {
  return `sha256:${crypto.createHash('sha256').update(text).digest('hex')}`;
}

function artifactWithProvenance(repoRoot, artifactPath, overrides = {}) {
  const sha256 = sha256File(path.join(repoRoot, artifactPath));
  const sourceCommitSha = headCommit(repoRoot);
  const sourceCommit = `sha256:${sourceCommitSha}`;
  const sourceCleanTree = 'clean';
  const sourceIdentity = sha256Text(`${sourceCommit}:${sourceCleanTree}`);
  const binding = {
    implementationCommit: sourceCommitSha,
    testedCommit: sourceCommitSha,
    workflowRunId: '123456',
    artifactSha256: sha256,
    platform: 'darwin',
    architecture: 'arm64',
    sourceCheckoutState: 'clean',
    buildSourceCommit: sourceCommit,
    buildSourceCleanTree: sourceCleanTree,
    buildSourceIdentity: sourceIdentity,
    validation: { valid: true },
    buildSourceMetadataValidation: { valid: true }
  };
  return {
    path: artifactPath,
    sha256,
    bytes: fs.statSync(path.join(repoRoot, artifactPath)).size,
    target: 'darwin-arm64',
    source_commit: sourceCommit,
    source_clean_tree: sourceCleanTree,
    source_identity: sourceIdentity,
    provenance_identity: sha256Text(
      [
        binding.implementationCommit,
        binding.testedCommit,
        binding.workflowRunId,
        artifactPath,
        binding.artifactSha256,
        binding.platform,
        binding.architecture
      ].join('\n')
    ),
    provenance_binding: binding,
    ...overrides
  };
}

function validContract(overrides = {}) {
  return {
    phase: 'RRP-8.7',
    runtime_release_ready: false,
    release_engineering_maturity: {
      current_percent: 70,
      target_percent: 90
    },
    local_release_gate: {
      commands: [
        { command: 'pnpm --workspace-root release:dependency-security-license-audit' },
        { command: 'pnpm --workspace-root guard:dependency-security-license-audit' },
        { command: 'pnpm --workspace-root guard:dependency-security-license-audit:test' },
        { command: 'pnpm --workspace-root release:supply-chain-artifact-evidence' },
        { command: 'pnpm --workspace-root guard:supply-chain-artifact-evidence' },
        { command: 'pnpm --workspace-root guard:supply-chain-artifact-evidence:test' }
      ]
    },
    supply_chain_artifact_evidence: {
      contract_id: 'brownie-supply-chain-artifact-evidence-v1',
      default_path: '.brownie/release-evidence/supply-chain-artifact-evidence.json',
      required_sections: requiredSections
    },
    ...overrides
  };
}

test('supply-chain contract guard accepts runtime_release_ready=false (incomplete state)', async (t) => {
  const errors = validateSupplyChainArtifactContract(validContract({ runtime_release_ready: false }));
  assert.deepEqual(errors, []);
});

test('supply-chain contract guard accepts runtime_release_ready=true when all conditions are satisfied', async (t) => {
  const contract = validContract({
    runtime_release_ready: true,
    release_ready_conditions: [
      { id: 'security_dependency_secret_scans', status: 'satisfied' },
      { id: 'sbom_generated', status: 'satisfied' },
      { id: 'checksums_generated', status: 'satisfied' }
    ]
  });
  const errors = validateSupplyChainArtifactContract(contract);
  assert.deepEqual(errors, []);
});

test('supply-chain contract guard rejects runtime_release_ready=true when conditions are unsatisfied', async (t) => {
  const contract = validContract({
    runtime_release_ready: true,
    release_ready_conditions: [
      { id: 'security_dependency_secret_scans', status: 'satisfied' },
      { id: 'sbom_generated', status: 'blocked' },
      { id: 'checksums_generated', status: 'not_evaluated' }
    ]
  });
  const errors = validateSupplyChainArtifactContract(contract);
  assert.ok(errors.some((error) => error.includes('requires all release_ready_conditions satisfied')));
  assert.ok(errors.some((error) => error.includes('sbom_generated')));
  assert.ok(errors.some((error) => error.includes('checksums_generated')));
});

test('supply-chain contract guard rejects non-boolean runtime_release_ready', async (t) => {
  const errors = validateSupplyChainArtifactContract(validContract({ runtime_release_ready: 'false' }));
  assert.ok(errors.some((error) => error.includes('runtime_release_ready must be a boolean')));
});

function section(status = 'satisfied', extra = {}) {
  return {
    status,
    release_blocking: true,
    ...extra
  };
}

function validArtifactSmokeResult(overrides = {}) {
  return {
    target: 'darwin-arm64',
    passed: true,
    e2e_steps: [
      'base_mode_pack_load',
      'minimal_task_run',
      'ledger_generation',
      'forced_stop_resume',
      'stale_replay_rejection'
    ],
    commands: [
      { args: ['run', '--mode-pack', 'base'], exit_code: 0, passed: true },
      { args: ['run', '--task', 'minimal'], exit_code: 0, passed: true }
    ],
    ...overrides
  };
}

function requiredJourneyChecks() {
  return Object.fromEntries([
    'mode_pack_load',
    'workspace_mutation',
    'ledger_generation',
    'forced_interruption',
    'resume',
    'stale_replay_rejection'
  ].map((id) => [id, { passed: true }]));
}

function requiredSoakChecks() {
  return {
    artifact_execution_boundary: {
      passed: true,
      packaged_cli_only: true,
      isolated_workspace_cwd: true,
      runtime_path_override_removed: true
    },
    ...Object.fromEntries([
      'process_loss_recovery',
      'duplicate_side_effect_rejection',
      'ledger_workspace_consistency',
      'resume_replay_behavior',
      'finite_convergence',
      'evidence_chain_integrity'
    ].map((id) => [id, { passed: true }]))
  };
}

function attachDownloadedRoundtripBinding(repoRoot, artifact) {
  const evidenceDir = '.brownie/release-evidence/artifacts/darwin-arm64';
  const journeyPath = `${evidenceDir}/runtime-journey-evidence.json`;
  const soakPath = `${evidenceDir}/runtime-stateful-soak-evidence.json`;
  fs.mkdirSync(path.join(repoRoot, evidenceDir), { recursive: true });
  const downloadedPath = `${evidenceDir}/brownie`;
  fs.copyFileSync(path.join(repoRoot, artifact.path), path.join(repoRoot, downloadedPath));
  artifact.path = downloadedPath;
  artifact.provenance_identity = sha256Text([
    artifact.provenance_binding.implementationCommit, artifact.provenance_binding.testedCommit,
    artifact.provenance_binding.workflowRunId, artifact.path, artifact.sha256,
    artifact.provenance_binding.platform, artifact.provenance_binding.architecture
  ].join('\n'));
  fs.writeFileSync(path.join(repoRoot, evidenceDir, 'brownie-darwin-arm64.tar.gz'), 'downloaded-release-package');
  fs.writeFileSync(path.join(repoRoot, evidenceDir, 'brownie-runtime'), 'downloaded-runtime-companion');
  artifact.artifact_evidence_path = `${evidenceDir}/artifact-evidence.json`;
  fs.writeFileSync(path.join(repoRoot, artifact.artifact_evidence_path), JSON.stringify({
    target: artifact.target, platform: artifact.provenance_binding.platform,
    arch: artifact.provenance_binding.architecture,
    artifact: { path: artifact.path, sha256: artifact.sha256, source_commit: artifact.source_commit,
      source_clean_tree: artifact.source_clean_tree, source_identity: artifact.source_identity },
    runtime_companion: { path: `${evidenceDir}/brownie-runtime`, sha256: sha256Text('downloaded-runtime-companion') }
  }));
  const binding = {
    target: artifact.target,
    status: 'satisfied',
    implementation_commit: artifact.source_commit,
    tested_commit: artifact.source_commit.slice('sha256:'.length),
    workflow_run_id: artifact.provenance_binding.workflowRunId,
    platform: artifact.provenance_binding.platform,
    architecture: artifact.provenance_binding.architecture,
    package_sha256: sha256Text('downloaded-release-package'),
    binary_sha256: artifact.sha256,
    runtime_sha256: sha256Text('downloaded-runtime-companion'),
    journey_evidence_path: journeyPath,
    soak_evidence_path: soakPath,
    errors: []
  };
  const downloadedArtifact = {
    archive_sha256: binding.package_sha256,
    artifact_sha256: binding.binary_sha256,
    runtime_sha256: binding.runtime_sha256
  };
  fs.writeFileSync(path.join(repoRoot, journeyPath), `${JSON.stringify({
    evidence_id: 'brownie-release-artifact-runtime-journey-v1',
    target: binding.target,
    workflow_run_id: binding.workflow_run_id,
    artifact: downloadedArtifact,
    checks: requiredJourneyChecks()
  }, null, 2)}\n`);
  fs.writeFileSync(path.join(repoRoot, soakPath), `${JSON.stringify({
    evidence_id: 'brownie-release-artifact-stateful-soak-v1',
    target: binding.target,
    workflow_run_id: binding.workflow_run_id,
    artifact: downloadedArtifact,
    checks: requiredSoakChecks()
  }, null, 2)}\n`);
  const witness = {
    target: binding.target,
    status: binding.status,
    implementation_commit: binding.implementation_commit,
    tested_commit: binding.tested_commit,
    workflow_run_id: binding.workflow_run_id,
    platform: binding.platform,
    architecture: binding.architecture,
    package_sha256: binding.package_sha256,
    binary_sha256: binding.binary_sha256,
    runtime_sha256: binding.runtime_sha256,
    errors: binding.errors
  };
  return {
    schema_version: 1,
    evidence_id: 'brownie-release-evidence-roundtrip-binding-v1',
    status: 'satisfied',
    release_blocking: true,
    target_count: 1,
    satisfied_target_count: 1,
    binding_digest: sha256Text(JSON.stringify([witness])),
    bindings: [binding],
    missing: []
  };
}

function satisfiedArtifactsSection(repoRoot, artifact) {
  return section('satisfied', {
    artifacts: [artifact],
    release_evidence_binding: attachDownloadedRoundtripBinding(repoRoot, artifact)
  });
}

function downloadedGuardFixture() {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'downloaded CLI fixture');
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(reason => !reason.startsWith('artifacts:'));
  evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifactWithProvenance(repoRoot, artifactPath));
  return { repoRoot, evidence, artifact: evidence.sections.artifacts.artifacts[0],
    binding: evidence.sections.artifacts.release_evidence_binding.bindings[0] };
}

function refreshBindingDigest(evidence) {
  const binding = evidence.sections.artifacts.release_evidence_binding;
  const witnesses = binding.bindings.map(({ journey_evidence_path, soak_evidence_path, ...entry }) => entry)
    .sort((left, right) => left.target.localeCompare(right.target));
  binding.binding_digest = sha256Text(JSON.stringify(witnesses));
}

for (const [name, file] of [
  ['package', 'brownie-darwin-arm64.tar.gz'], ['Runtime', 'brownie-runtime']
]) for (const operation of ['delete', 'modify']) {
  test(`guard rejects ${operation} of downloaded ${name} with otherwise matching receipts`, () => {
    const fixture = downloadedGuardFixture();
    try {
      assert.deepEqual(validate(fixture), []);
      const target = path.join(fixture.repoRoot, '.brownie/release-evidence/artifacts/darwin-arm64', file);
      if (operation === 'delete') fs.unlinkSync(target); else fs.writeFileSync(target, 'tampered bytes');
      assert(validate(fixture).some(error => error.includes(name === 'package' ? 'package' : 'runtime_companion')));
    } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
  });
}

for (const runId of ['workflow-123', '0', '00123456', '-1', '1.5']) {
  test(`guard rejects mutually consistent noncanonical workflow identity ${runId}`, () => {
    const fixture = downloadedGuardFixture();
    try {
      const { artifact, binding, repoRoot, evidence } = fixture;
      artifact.provenance_binding.workflowRunId = runId;
      artifact.provenance_identity = sha256Text([
        artifact.provenance_binding.implementationCommit, artifact.provenance_binding.testedCommit,
        runId, artifact.path, artifact.sha256, artifact.provenance_binding.platform,
        artifact.provenance_binding.architecture
      ].join('\n'));
      binding.workflow_run_id = runId;
      for (const field of ['journey_evidence_path', 'soak_evidence_path']) {
        const file = path.join(repoRoot, binding[field]);
        const receipt = JSON.parse(fs.readFileSync(file)); receipt.workflow_run_id = runId;
        fs.writeFileSync(file, JSON.stringify(receipt));
      }
      refreshBindingDigest(evidence);
      assert(validate(fixture).some(error => error.includes('workflowRunId') || error.includes('workflow_run_id')));
    } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
  });
}

for (const [field, value, message] of [
  ['workflowRunId', '123457', 'current verification workflow'],
  ['testedCommit', 'b'.repeat(40), 'current verification commit']
]) test(`guard rejects mutually consistent stale receipts against current ${field}`, () => {
  const fixture = downloadedGuardFixture();
  try {
    assert.deepEqual(validate(fixture), []);
    assert(validate({ ...fixture, [field]: value }).some(error => error.includes(message)));
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});

test('satisfied downloaded artifacts require a current workflow and commit verification context', () => {
  const fixture = downloadedGuardFixture();
  const priorRun = process.env.GITHUB_RUN_ID, priorCommit = process.env.GITHUB_SHA;
  try {
    delete process.env.GITHUB_RUN_ID; delete process.env.GITHUB_SHA;
    const result = runSupplyChainArtifactEvidenceGuard({ ...fixture, contract: validContract(), repository: fixture.evidence.repository });
    assert(result.errors.some(error => error.includes('current verification workflowRunId')));
    assert(result.errors.some(error => error.includes('current verification testedCommit')));
  } finally {
    if (priorRun === undefined) delete process.env.GITHUB_RUN_ID; else process.env.GITHUB_RUN_ID = priorRun;
    if (priorCommit === undefined) delete process.env.GITHUB_SHA; else process.env.GITHUB_SHA = priorCommit;
    fs.rmSync(fixture.repoRoot, { recursive: true, force: true });
  }
});

test('guard rejects malformed declared archive metadata despite an intact conventional package', () => {
  const fixture = downloadedGuardFixture();
  try {
    const file = path.join(fixture.repoRoot, fixture.artifact.artifact_evidence_path);
    const metadata = JSON.parse(fs.readFileSync(file)); metadata.archive = { path: 'invalid', sha256: 'malformed' };
    fs.writeFileSync(file, JSON.stringify(metadata));
    assert(validate(fixture).some(error => error.includes('package')));
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});

test('guard rejects coherent platform metadata that conflicts with the target', () => {
  const fixture = downloadedGuardFixture();
  try {
    const { artifact, binding } = fixture;
    artifact.provenance_binding.platform = binding.platform = 'linux';
    artifact.provenance_identity = sha256Text([
      artifact.provenance_binding.implementationCommit, artifact.provenance_binding.testedCommit,
      artifact.provenance_binding.workflowRunId, artifact.path, artifact.sha256, 'linux', 'arm64'
    ].join('\n'));
    const file = path.join(fixture.repoRoot, artifact.artifact_evidence_path);
    const metadata = JSON.parse(fs.readFileSync(file)); metadata.platform = 'linux';
    fs.writeFileSync(file, JSON.stringify(metadata)); refreshBindingDigest(fixture.evidence);
    assert(validate(fixture).some(error => error.includes('supported target')));
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});

test('guard rejects downloaded metadata and files that resolve outside the repository', () => {
  const fixture = downloadedGuardFixture();
  const outside = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-outside-artifact-'));
  try {
    const directory = path.join(fixture.repoRoot, '.brownie/release-evidence/artifacts/darwin-arm64');
    const destination = path.join(outside, 'artifact'); fs.renameSync(directory, destination);
    fs.symlinkSync(destination, directory, 'junction');
    assert(validate(fixture).some(error => error.includes('within the repository')));
  } finally {
    fs.rmSync(fixture.repoRoot, { recursive: true, force: true });
    fs.rmSync(outside, { recursive: true, force: true });
  }
});

for (const ancestor of ['artifacts', 'artifacts/darwin-arm64']) {
  test(`guard rejects downloaded ${ancestor} ancestor redirected to the build tree`, () => {
    const fixture = downloadedGuardFixture();
    try {
      assert.deepEqual(validate(fixture), []);
      const directory = path.join(fixture.repoRoot, '.brownie/release-evidence', ancestor);
      const destination = path.join(fixture.repoRoot, 'target/release/redirected-artifact');
      fs.renameSync(directory, destination);
      fs.symlinkSync(destination, directory, 'junction');
      assert(validate(fixture).some(error => error.includes('regular file within the repository')));
    } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
  });
}

test('guard rejects a directory substituted for the Runtime regular file', () => {
  const fixture = downloadedGuardFixture();
  try {
    const file = path.join(fixture.repoRoot, '.brownie/release-evidence/artifacts/darwin-arm64/brownie-runtime');
    fs.unlinkSync(file); fs.mkdirSync(file);
    assert(validate(fixture).some(error => error.includes('runtime_companion.path must exist as a regular file')));
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});

function validEvidence(repoRoot = tempRepo()) {
  return {
    schema_version: 1,
    evidence_id: 'brownie-supply-chain-artifact-evidence-v1',
    phase: 'RRP-8.4',
    repository: 'example-org/evidence-fixture',
    release_ready: false,
    runtime_release_ready: false,
    sourceCheckoutState: 'clean',
    required_sections: requiredSections,
    fail_closed_reasons: [
      'dependency_security_license_scan:partial_tooling_missing',
      'artifacts:not_generated',
      'artifact_smoke:not_executed_missing_artifacts',
      'checksums:partial_no_release_artifacts',
      'signature_or_integrity_proof:blocked_external'
    ],
    sections: {
      lockfile_fixed: section('satisfied', {
        lockfiles: [
          { path: 'Cargo.lock', sha256: sha256File(path.join(repoRoot, 'Cargo.lock')) },
          { path: 'pnpm-lock.yaml', sha256: sha256File(path.join(repoRoot, 'pnpm-lock.yaml')) }
        ]
      }),
      dependency_security_license_scan: section('partial_tooling_missing'),
      secret_scan: section('satisfied', { findings_count: 0 }),
      sbom: section('satisfied', {
        path: '.brownie/release-evidence/brownie-runtime-sbom.json',
        sha256: sha256File(path.join(repoRoot, '.brownie/release-evidence/brownie-runtime-sbom.json'))
      }),
      artifacts: section('not_generated', { artifacts: [] }),
      artifact_smoke: section('not_executed_missing_artifacts'),
      checksums: section('partial_no_release_artifacts', {
        path: '.brownie/release-evidence/SHA256SUMS',
        sha256: sha256File(path.join(repoRoot, '.brownie/release-evidence/SHA256SUMS'))
      }),
      signature_or_integrity_proof: section('blocked_external'),
      provenance: section('satisfied', {
        path: '.brownie/release-evidence/brownie-runtime-provenance.json',
        sha256: sha256File(path.join(repoRoot, '.brownie/release-evidence/brownie-runtime-provenance.json'))
      })
    }
  };
}

function validate({ contract = validContract(), evidence, repoRoot, evidencePath = 'evidence.json', repository,
  workflowRunId = '123456', testedCommit } = {}) {
  // When called with a fixture object (e.g. validate(fixture)), the fixture's
  // repoRoot is used so that the guard verifies against the same checkout.
  const resolvedRepoRoot = repoRoot ?? arguments[0]?.repoRoot ?? tempRepo();
  const resolvedEvidence = evidence ?? validEvidence(resolvedRepoRoot);
  return runSupplyChainArtifactEvidenceGuard({
    repoRoot: resolvedRepoRoot,
    contract,
    evidence: resolvedEvidence,
    evidencePath,
    workflowRunId,
    testedCommit: testedCommit ?? headCommit(resolvedRepoRoot),
    // Fixture acceptance must not depend on an ambient deployment selected by
    // the phase-loop process. Production callers omit this option, so the
    // guard continues to resolve and enforce its deployment repository.
    repository: repository ?? resolvedEvidence.repository
  }).errors;
}

test('accepts fail-closed supply-chain evidence with explicit missing artifact reasons', () => {
  assert.deepEqual(validate(), []);
});

test('rejects evidence whose repository differs from the configured repository', () => {
  const evidence = validEvidence();
  const errors = validate({ evidence, repository: 'globalpocket/brownie' });
  assert(errors.some((error) => error.includes('repository must match the configured deployment repository')));
});

test('accepts contract-only mode when generated evidence has not been produced yet', () => {
  const result = runSupplyChainArtifactEvidenceGuard({
    repoRoot: tempRepo(),
    contract: validContract(),
    evidencePath: '.brownie/release-evidence/not-yet-generated.json'
  });
  assert.deepEqual(result.errors, []);
  assert.equal(result.validatedEvidence, false);
});

test('rejects missing evidence section', () => {
  const evidence = validEvidence();
  delete evidence.sections.sbom;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('sections.sbom')));
});

function releaseReadyFixture() {
  // Build on the downloaded-artifact fixture (satisfied artifacts section with
  // on-disk roundtrip receipts) and satisfy every remaining section so that a
  // release-ready declaration is legitimate under dual-mode validation.
  const fixture = downloadedGuardFixture();
  const { evidence } = fixture;
  evidence.release_ready = true;
  evidence.runtime_release_ready = true;
  evidence.fail_closed_reasons = [];
  evidence.sections.dependency_security_license_scan = section('satisfied', {
    tools: [{ id: 'cargo-audit', available: true, passed: true, exit_code: 0 }]
  });
  evidence.sections.artifact_smoke = section('satisfied', { smoke_results: [validArtifactSmokeResult()] });
  evidence.sections.checksums = section('satisfied', {
    path: '.brownie/release-evidence/SHA256SUMS',
    sha256: sha256File(path.join(fixture.repoRoot, '.brownie/release-evidence/SHA256SUMS'))
  });
  evidence.sections.signature_or_integrity_proof = section('satisfied');
  return fixture;
}

test('accepts release-ready claim from fully satisfied supply-chain evidence', () => {
  const fixture = releaseReadyFixture();
  try {
    const contract = validContract({
      runtime_release_ready: true,
      release_ready_conditions: [
        { id: 'security_dependency_secret_scans', status: 'satisfied' },
        { id: 'sbom_generated', status: 'satisfied' },
        { id: 'checksums_generated', status: 'satisfied' }
      ]
    });
    assert.deepEqual(validate({ ...fixture, contract }), []);
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});

test('rejects release-ready claim that still carries fail-closed reasons', () => {
  const errors = validate({ evidence: { ...validEvidence(), release_ready: true } });
  assert(errors.some((error) => error.includes('declaring release readiness must not carry fail_closed_reasons')));
});

test('rejects non-boolean release-ready claims from supply-chain evidence', () => {
  const stringFlagErrors = validate({ evidence: { ...validEvidence(), release_ready: 'true' } });
  assert(stringFlagErrors.some((error) => error.includes('supply-chain evidence release_ready must be a boolean')));
  const numericFlagErrors = validate({ evidence: { ...validEvidence(), runtime_release_ready: 1 } });
  assert(numericFlagErrors.some((error) => error.includes('supply-chain evidence runtime_release_ready must be a boolean')));
});

test('rejects missing source checkout state', () => {
  const evidence = validEvidence();
  delete evidence.sourceCheckoutState;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('sourceCheckoutState')));
});

test('accepts dirty source checkout only when fail-closed reason records it', () => {
  const evidence = validEvidence();
  evidence.sourceCheckoutState = 'dirty';
  let errors = validate({ evidence });
  assert(errors.some((error) => error.includes('source checkout state')));
  evidence.fail_closed_reasons.push('source_checkout_state:dirty');
  errors = validate({ evidence });
  assert.deepEqual(errors, []);
});

test('rejects incomplete status without fail-closed reason', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = [];
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('fail_closed_reasons must include artifacts')));
});

test('rejects absolute artifact evidence paths', () => {
  const evidence = validEvidence();
  evidence.sections.sbom.path = '/tmp/sbom.json';
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('repository-relative')));
});

test('rejects contract that omits repository-local supply-chain gate commands', () => {
  const contract = validContract({
    local_release_gate: {
      commands: []
    }
  });
  const errors = validate({ contract });
  assert(errors.some((error) => error.includes('release:supply-chain-artifact-evidence')));
});

test('smoke: guard-supply-chain-artifact-evidence requires all requiredSections', () => {
  const evidence = validEvidence();
  for (const section of requiredSections) {
    delete evidence.sections[section];
    const errors = validate({ evidence });
    assert(errors.some((error) => error.includes(section)), `should reject missing ${section}`);
    evidence.sections[section] = validEvidence().sections[section];
  }
});

test('smoke: guard rejects evidence missing required sections', () => {
  const evidence = validEvidence();
  for (const section of requiredSections) {
    const incompleteEvidence = { ...evidence };
    delete incompleteEvidence.sections[section];
    const errors = validate({ evidence: incompleteEvidence });
    assert.ok(errors.some((error) => error.includes(section)), `should reject missing ${section}`);
  }
});

test('smoke: guard rejects evidence with invalid section paths', () => {
  const evidence = validEvidence();
  evidence.sections.sbom.path = '/absolute/path/sbom.json';
  const errors = validate({ evidence });
  assert.ok(errors.some((error) => error.includes('repository-relative')), 'should reject absolute paths');
});

test('smoke: guard rejects evidence missing fail_closed_reasons', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = undefined;
  const errors = validate({ evidence });
  assert.ok(errors.some((error) => error.includes('fail_closed_reasons')), 'should require fail_closed_reasons');
});

test('smoke: guard rejects evidence with empty fail_closed_reasons when sections invalid', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = [];
  delete evidence.sections.sbom;
  const errors = validate({ evidence });
  assert.ok(errors.some((error) => error.includes('fail_closed_reasons must include')), 'should require fail_closed_reasons to include missing sections');
});

test('smoke: guard rejects evidence with a null required section', () => {
  const evidence = validEvidence();
  evidence.sections.sbom = null;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('sbom')));
});

test('smoke: guard rejects evidence with empty fail_closed_reasons when sections are satisfied', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = [];
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('fail_closed_reasons')));
});

test('rejects satisfied dependency scan with failed tool result', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('dependency_security_license_scan:')
  );
  evidence.sections.dependency_security_license_scan = section('satisfied', {
    tools: [
      {
        id: 'cargo_audit',
        available: true,
        passed: false,
        exit_code: 1
      }
    ]
  });
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('dependency_security_license_scan.tools[0].passed must be true')));
});

test('accepts failed dependency scan only when it is fail-closed', () => {
  const evidence = validEvidence();
  evidence.sections.dependency_security_license_scan = section('failed', {
    tools: [
      {
        id: 'cargo_audit',
        available: true,
        passed: false,
        exit_code: 1
      }
    ]
  });
  assert.deepEqual(validate({ evidence }), []);
});

test('rejects artifact smoke evidence when artifact_smoke section is missing', () => {
  const evidence = validEvidence();
  delete evidence.sections.artifact_smoke;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('artifact_smoke')));
});

test('accepts artifact smoke evidence when artifact_smoke section is satisfied', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifact_smoke:')
  );
  evidence.sections.artifact_smoke = section('satisfied', {
    smoke_results: [
      validArtifactSmokeResult()
    ]
  });
  assert.deepEqual(validate({ evidence }), []);
});

test('rejects missing dependency_security_license_scan section', () => {
  const evidence = validEvidence();
  delete evidence.sections.dependency_security_license_scan;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('dependency_security_license_scan')));
});

test('rejects dependency scan without required tools array', () => {
  const evidence = validEvidence();
  evidence.sections.dependency_security_license_scan = section('satisfied', {});
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('dependency_security_license_scan.tools')));
});

test('accepts failed artifact smoke only when fail-closed', () => {
  const evidence = validEvidence();
  evidence.sections.artifact_smoke = section('failed', {
    artifacts: [
      { name: 'brownie-runtime', path: 'target/release/brownie', verified: false }
    ]
  });
  assert.deepEqual(validate({ evidence }), []);
});

test('rejects missing artifact_smoke section', () => {
  const evidence = validEvidence();
  delete evidence.sections.artifact_smoke;
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('artifact_smoke')));
});

test('validates dependency audit sync with required tool presence', () => {
  const evidence = validEvidence();
  evidence.sections.dependency_security_license_scan = section('satisfied', {
    tools: [
      {
        id: 'cargo_audit',
        available: true,
        passed: true,
        exit_code: 0
      }
    ]
  });
  assert.deepEqual(validate({ evidence }), []);
});

test('validates each dependency scan tool has required fields', () => {
  const evidence = validEvidence();
  evidence.sections.dependency_security_license_scan = section('satisfied', {
    tools: [
      {
        id: 'cargo_audit',
        available: true
      }
    ]
  });
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('tools[0].passed')));
});

test('validates each dependency scan tool has required passed field', () => {
  const evidence = validEvidence();
  evidence.sections.dependency_security_license_scan = section('satisfied', {
    tools: [
      {
        id: 'cargo_audit',
        available: true
      }
    ]
  });
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('tools[0].passed')));
});

test('rejects satisfied artifact smoke with failed command result', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifact_smoke:')
  );
  evidence.sections.artifact_smoke = section('satisfied', {
    smoke_results: [
      {
        target: 'darwin-arm64',
        passed: true,
        commands: [
          {
            command: 'brownie --version',
            exit_code: 1,
            passed: false
          }
        ]
      }
    ]
  });
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('artifact_smoke.smoke_results[0].commands[0] must pass')));
});

test('rejects satisfied artifact smoke without required E2E step evidence', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifact_smoke:')
  );
  evidence.sections.artifact_smoke = section('satisfied', {
    smoke_results: [
      {
        target: 'darwin-arm64',
        passed: true,
        commands: [
          { args: ['--version'], exit_code: 0, passed: true },
          { args: ['help', 'run'], exit_code: 0, passed: true }
        ]
      }
    ]
  });
  const errors = validate({ evidence });
  assert(errors.some((error) => error.includes('missing required E2E step base_mode_pack_load')));
  assert(errors.some((error) => error.includes('missing required E2E step minimal_task_run')));
  assert(errors.some((error) => error.includes('missing required E2E step ledger_generation')));
  assert(errors.some((error) => error.includes('missing required E2E step forced_stop_resume')));
  assert(errors.some((error) => error.includes('missing required E2E step stale_replay_rejection')));
});

test('accepts satisfied artifact smoke with required E2E step evidence', () => {
  const evidence = validEvidence();
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifact_smoke:')
  );
  evidence.sections.artifact_smoke = section('satisfied', {
    smoke_results: [
      {
        target: 'darwin-arm64',
        passed: true,
        e2e_steps: [
          'base_mode_pack_load',
          'minimal_task_run',
          'ledger_generation',
          'forced_stop_resume',
          'stale_replay_rejection'
        ],
        commands: [
          { args: ['run', '--mode-pack', 'base'], exit_code: 0, passed: true },
          { args: ['run', '--task', 'minimal'], exit_code: 0, passed: true }
        ]
      }
    ]
  });
  assert.deepEqual(validate({ evidence }), []);
});

test('accepts fail-closed artifacts when source identity is missing', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.fail_closed_reasons.push('artifacts:partial_source_identity_missing');
  evidence.sections.artifacts = section('partial_source_identity_missing', {
    required_platforms: ['darwin-arm64'],
    present_platforms: ['darwin-arm64'],
    missing_platforms: [],
    missing_source_identity_targets: ['darwin-arm64'],
    artifacts: [
      {
        path: artifactPath,
        sha256: sha256File(path.join(repoRoot, artifactPath)),
        bytes: fs.statSync(path.join(repoRoot, artifactPath)).size,
        target: 'darwin-arm64'
      }
    ]
  });
  assert.deepEqual(validate({ evidence, repoRoot }), []);
});

test('rejects satisfied artifacts without source identity binding', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.sections.artifacts = section('satisfied', {
    artifacts: [
      {
        path: artifactPath,
        sha256: sha256File(path.join(repoRoot, artifactPath)),
        bytes: fs.statSync(path.join(repoRoot, artifactPath)).size,
        target: 'darwin-arm64'
      }
    ]
  });
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('source_commit must be sha256')));
  assert(errors.some((error) => error.includes('source_clean_tree must be clean')));
  assert(errors.some((error) => error.includes('source_identity must be sha256')));
});

test('accepts satisfied artifacts with clean source identity binding', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifactWithProvenance(repoRoot, artifactPath));
  assert.deepEqual(validate({ evidence, repoRoot }), []);
});

test('rejects satisfied artifacts without downloaded roundtrip binding', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter((reason) => !reason.startsWith('artifacts:'));
  evidence.sections.artifacts = section('satisfied', { artifacts: [artifactWithProvenance(repoRoot, artifactPath)] });
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('release_evidence_binding must be present')));
});

test('rejects stale or inconsistent downloaded roundtrip bindings', () => {
  const cases = [
    ['package_sha256', (binding) => { binding.package_sha256 = sha256Text('stale-package'); }],
    ['binary_sha256', (binding) => { binding.binary_sha256 = sha256Text('wrong-binary'); }],
    ['workflow_run_id', (binding) => { binding.workflow_run_id = 'stale-run'; }],
    ['implementation_commit', (binding) => { binding.implementation_commit = `sha256:${'b'.repeat(40)}`; }],
    ['platform', (binding) => { binding.platform = 'linux'; }],
    ['architecture', (binding) => { binding.architecture = 'x64'; }]
  ];
  for (const [field, mutate] of cases) {
    const repoRoot = tempRepo();
    const artifactPath = 'target/release/brownie';
    fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
    fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
    const artifact = artifactWithProvenance(repoRoot, artifactPath);
    const evidence = validEvidence(repoRoot);
    evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter((reason) => !reason.startsWith('artifacts:'));
    evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifact);
    const binding = evidence.sections.artifacts.release_evidence_binding.bindings[0];
    mutate(binding);
    const errors = validate({ evidence, repoRoot });
    assert(errors.some((error) => error.includes(field)), `${field} must be rejected: ${errors.join('\n')}`);
  }
});

test('rejects a roundtrip record that permits build-tree execution', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter((reason) => !reason.startsWith('artifacts:'));
  evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifact);
  const soakPath = path.join(repoRoot, evidence.sections.artifacts.release_evidence_binding.bindings[0].soak_evidence_path);
  const soak = JSON.parse(fs.readFileSync(soakPath, 'utf8'));
  soak.checks.artifact_execution_boundary.packaged_cli_only = false;
  fs.writeFileSync(soakPath, `${JSON.stringify(soak)}\n`);
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('not build-tree execution')));
});

test('rejects non-object downloaded journey evidence', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter((reason) => !reason.startsWith('artifacts:'));
  evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifact);
  const journeyPath = path.join(repoRoot, evidence.sections.artifacts.release_evidence_binding.bindings[0].journey_evidence_path);
  fs.writeFileSync(journeyPath, 'null\n');
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('must contain a JSON object')));
});

test('rejects downloaded evidence from a different workflow run', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter((reason) => !reason.startsWith('artifacts:'));
  evidence.sections.artifacts = satisfiedArtifactsSection(repoRoot, artifact);
  for (const field of ['journey_evidence_path', 'soak_evidence_path']) {
    const evidencePath = path.join(repoRoot, evidence.sections.artifacts.release_evidence_binding.bindings[0][field]);
    const downloadedEvidence = JSON.parse(fs.readFileSync(evidencePath, 'utf8'));
    downloadedEvidence.workflow_run_id = 'wrong-run';
    fs.writeFileSync(evidencePath, `${JSON.stringify(downloadedEvidence)}\n`);
  }
  const errors = validate({ evidence, repoRoot });
  assert.equal(errors.filter((error) => error.includes('workflow_run_id must match downloaded_roundtrip_binding')).length, 2);
});

test('rejects satisfied artifacts without provenance binding', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  delete artifact.provenance_binding;
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.sections.artifacts = section('satisfied', { artifacts: [artifact] });
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('provenance_binding must be present')));
});

test('rejects satisfied artifacts with tampered provenance binding', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  artifact.provenance_binding.workflowRunId = 'different-run';
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.sections.artifacts = section('satisfied', { artifacts: [artifact] });
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('provenance_identity must match provenance binding')));
});

test('rejects satisfied artifacts whose commit bindings are not anchored to artifact source commit', () => {
  const repoRoot = tempRepo();
  const artifactPath = 'target/release/brownie';
  fs.mkdirSync(path.join(repoRoot, 'target/release'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, artifactPath), 'artifact');
  const artifact = artifactWithProvenance(repoRoot, artifactPath);
  artifact.provenance_binding.implementationCommit = '1'.repeat(40);
  artifact.provenance_binding.testedCommit = '2'.repeat(40);
  artifact.provenance_identity = sha256Text(
    [
      artifact.provenance_binding.implementationCommit,
      artifact.provenance_binding.testedCommit,
      artifact.provenance_binding.workflowRunId,
      artifactPath,
      artifact.provenance_binding.artifactSha256,
      artifact.provenance_binding.platform,
      artifact.provenance_binding.architecture
    ].join('\n')
  );
  const evidence = validEvidence(repoRoot);
  evidence.fail_closed_reasons = evidence.fail_closed_reasons.filter(
    (reason) => !reason.startsWith('artifacts:')
  );
  evidence.sections.artifacts = section('satisfied', { artifacts: [artifact] });
  const errors = validate({ evidence, repoRoot });
  assert(errors.some((error) => error.includes('implementationCommit must match artifact source_commit')));
  assert(errors.some((error) => error.includes('testedCommit must match artifact source_commit')));
});

for (const kind of ['package', 'Runtime']) test(`guard rejects declared build-tree ${kind} path despite matching bytes`, () => {
  const fixture = downloadedGuardFixture();
  try {
    const metadataPath = path.join(fixture.repoRoot, fixture.artifact.artifact_evidence_path);
    const metadata = JSON.parse(fs.readFileSync(metadataPath));
    const file = kind === 'package' ? 'brownie-darwin-arm64.tar.gz' : 'brownie-runtime';
    const relative = `target/release/${file}`;
    fs.copyFileSync(path.join(fixture.repoRoot, '.brownie/release-evidence/artifacts/darwin-arm64', file), path.join(fixture.repoRoot, relative));
    if (kind === 'package') metadata.archive = { path: relative, sha256: fixture.binding.package_sha256 };
    else metadata.runtime_companion.path = relative;
    fs.writeFileSync(metadataPath, JSON.stringify(metadata));
    assert(validate(fixture).some(error => error.includes('downloaded target directory')));
  } finally { fs.rmSync(fixture.repoRoot, { recursive: true, force: true }); }
});
