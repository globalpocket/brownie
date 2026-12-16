import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { loadPhaseLoopActorDeployment } from './phase-loop-actor-deployment.mjs';
import {
  buildReleaseEvidenceRoundtripBinding,
  summarizeReleaseEvidenceRoundtripBinding
} from './release-runtime-operational-evidence.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const defaultRepoRoot = path.resolve(__dirname, '..');
const defaultOutPath = '.brownie/release-evidence/supply-chain-artifact-evidence.json';

const hashPattern = /^sha256:[a-f0-9]{64}$/;
const sourceCommitHashPattern = /^sha256:[a-f0-9]{40}$/;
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

function validateSourceIdentity(evidence) {
  const sourceIdentity = extractArtifactSourceIdentity(evidence);
  if (sourceIdentity === 'unknown') {
    return { valid: false, reason: 'source_identity_unknown' };
  }
  if (sourceIdentity === 'dirty') {
    return { valid: false, reason: 'source_identity_dirty' };
  }
  if (!sourceIdentity || sourceIdentity === 'local-only') {
    return { valid: false, reason: 'source_identity_not_proven' };
  }
  return { valid: true, sourceIdentity };
}

function validateSourceCommitBinding(evidence) {
  const sourceCommit = evidence?.sourceCommit;
  if (!sourceCommit || typeof sourceCommit !== 'string') {
    return { valid: false, reason: 'source_commit_missing' };
  }
  if (!/^[a-f0-9]{40}$/.test(sourceCommit)) {
    return { valid: false, reason: 'source_commit_invalid_format' };
  }
  const artifactCommit = evidence?.artifacts?.[0]?.sourceCommit;
  if (artifactCommit && artifactCommit !== sourceCommit) {
    return { valid: false, reason: 'source_commit_mismatch' };
  }
  return { valid: true, sourceCommit };
}

function validateProvenanceBinding(evidence) {
  const requiredFields = ['implementationCommit', 'testedCommit', 'workflowRunId', 'artifactSha256', 'platform', 'architecture'];
  for (const field of requiredFields) {
    if (!evidence || !(field in evidence) || evidence[field] === null || evidence[field] === undefined) {
      return { valid: false, reason: `provenance_field_${field}_missing` };
    }
  }
  if (typeof evidence.implementationCommit !== 'string' || !/^[a-f0-9]{40}$/.test(evidence.implementationCommit)) {
    return { valid: false, reason: 'implementation_commit_invalid_format' };
  }
  if (typeof evidence.testedCommit !== 'string' || !/^[a-f0-9]{40}$/.test(evidence.testedCommit)) {
    return { valid: false, reason: 'tested_commit_invalid_format' };
  }
  if (typeof evidence.workflowRunId !== 'string' || evidence.workflowRunId.length === 0) {
    return { valid: false, reason: 'workflow_run_id_invalid_format' };
  }
  if (typeof evidence.artifactSha256 !== 'string' || !/^sha256:[a-f0-9]{64}$/.test(evidence.artifactSha256)) {
    return { valid: false, reason: 'artifact_sha256_invalid_format' };
  }
  if (typeof evidence.buildSourceCommit !== 'string' || !sourceCommitHashPattern.test(evidence.buildSourceCommit)) {
    return { valid: false, reason: 'build_source_commit_invalid_format' };
  }
  const expectedCommit = evidence.buildSourceCommit.slice('sha256:'.length);
  if (evidence.implementationCommit !== expectedCommit) {
    return { valid: false, reason: 'implementation_commit_source_mismatch' };
  }
  if (evidence.testedCommit !== expectedCommit) {
    return { valid: false, reason: 'tested_commit_source_mismatch' };
  }
  if (typeof evidence.platform !== 'string' || evidence.platform.length === 0) {
    return { valid: false, reason: 'platform_invalid_format' };
  }
  if (typeof evidence.architecture !== 'string' || evidence.architecture.length === 0) {
    return { valid: false, reason: 'architecture_invalid_format' };
  }
  return { valid: true };
}

function validateArtifactBuildSourceMetadata(artifact, sourceCommit) {
  if (!artifact || typeof artifact !== 'object') {
    return { valid: false, reason: 'artifact_missing' };
  }
  const expectedBuildSourceCommit = sourceCommit ? `sha256:${sourceCommit}` : null;
  if (typeof artifact.source_commit !== 'string' || !sourceCommitHashPattern.test(artifact.source_commit)) {
    return { valid: false, reason: 'artifact_source_commit_missing_or_invalid' };
  }
  if (expectedBuildSourceCommit && artifact.source_commit !== expectedBuildSourceCommit) {
    return {
      valid: false,
      reason: 'artifact_source_commit_mismatch',
      expectedBuildSourceCommit,
      actualBuildSourceCommit: artifact.source_commit
    };
  }
  if (artifact.source_clean_tree !== 'clean') {
    return { valid: false, reason: 'artifact_source_clean_tree_not_clean' };
  }
  if (!hashPattern.test(artifact.source_identity)) {
    return { valid: false, reason: 'artifact_source_identity_missing_or_invalid' };
  }
  const expectedSourceIdentity = sha256Text(`${artifact.source_commit}:${artifact.source_clean_tree}`);
  if (artifact.source_identity !== expectedSourceIdentity) {
    return {
      valid: false,
      reason: 'artifact_source_identity_mismatch',
      expectedSourceIdentity,
      actualSourceIdentity: artifact.source_identity
    };
  }
  return { valid: true };
}

function validateSourceCheckoutClean(evidence) {
  const checkoutState = evidence?.sourceCheckoutState;
  if (!checkoutState || typeof checkoutState !== 'string') {
    return { valid: false, reason: 'source_checkout_state_missing' };
  }
  if (checkoutState !== 'clean') {
    return { valid: false, reason: 'source_checkout_not_clean', checkoutState };
  }
  return { valid: true, checkoutState };
}

function validateSmokeEvidence(smokeEvidence) {
  if (!smokeEvidence || !Array.isArray(smokeEvidence.steps)) {
    return { valid: false, reason: 'smoke_evidence_missing_or_invalid' };
  }
  const stepIds = smokeEvidence.steps.map(s => s.stepId);
  const missingSteps = requiredArtifactSmokeE2eStepIds.filter(id => !stepIds.includes(id));
  if (missingSteps.length > 0) {
    return { valid: false, reason: 'smoke_steps_missing', missingSteps };
  }
  const failedSteps = smokeEvidence.steps.filter(s => s.status === 'failed');
  if (failedSteps.length > 0) {
    return { valid: false, reason: 'smoke_steps_failed', failedSteps };
  }
  const passedSteps = smokeEvidence.steps.filter(s => s.status === 'passed');
  if (passedSteps.length === 0) {
    return { valid: false, reason: 'no_smoke_steps_passed' };
  }
  return { valid: true, passedCount: passedSteps.length, totalCount: smokeEvidence.steps.length };
}

function validateArtifactIntegrity(artifact, checksums) {
  if (!artifact || !artifact.path || !artifact.checksum) {
    return { valid: false, reason: 'artifact_missing_checksum' };
  }
  if (!checksums || !checksums[artifact.path]) {
    return { valid: false, reason: 'checksum_missing_for_artifact' };
  }
  const expectedChecksum = artifact.checksum;
  const actualChecksum = checksums[artifact.path];
  if (expectedChecksum !== actualChecksum) {
    return { valid: false, reason: 'checksum_mismatch', expectedChecksum, actualChecksum };
  }
  return { valid: true };
}

function validateDependencyAudit(evidence) {
  if (!evidence || !evidence.dependency_security_license_scan) {
    return { valid: false, reason: 'dependency_audit_missing' };
  }
  const scan = evidence.dependency_security_license_scan;
  if (scan.vulnerabilities && scan.vulnerabilities.length > 0) {
    const criticalOrHigh = scan.vulnerabilities.filter(v => v.severity === 'critical' || v.severity === 'high');
    if (criticalOrHigh.length > 0) {
      return { valid: false, reason: 'critical_or_high_vulnerabilities', count: criticalOrHigh.length };
    }
  }
  if (scan.licenseViolations && scan.licenseViolations.length > 0) {
    return { valid: false, reason: 'license_violations', count: scan.licenseViolations.length };
  }
  return { valid: true };
}

const requiredReleasePlatforms = ['linux-x64', 'linux-arm64', 'darwin-arm64', 'win32-x64'];
const requiredArtifactSmokeE2eStepIds = [
  'base_mode_pack_load',
  'minimal_task_run',
  'ledger_generation',
  'forced_stop_resume',
  'stale_replay_rejection'
];
const generatedReleaseEvidencePrefix = '.brownie/release-evidence/';

const artifactSourceIdentityPattern = /^artifact_source_identity: (clean|dirty|unknown)$/;

function extractArtifactSourceIdentity(evidence) {
  const match = evidence.match(artifactSourceIdentityPattern);
  return match ? match[1] : 'unknown';
}

function bindSourceIdentityToArtifact(artifact, sourceIdentity) {
  if (!sourceIdentity || sourceIdentity === 'unknown') {
    return { ...artifact, source_identity: 'unknown', source_binding_valid: false };
  }
  return { ...artifact, source_identity: sourceIdentity, source_binding_valid: true };
}

const secretPatterns = [
  {
    id: 'github_token',
    regex: /\bgh[pousr]_[A-Za-z0-9_]{36,}\b/g
  },
  {
    id: 'aws_access_key_id',
    regex: /\bAKIA[0-9A-Z]{16}\b/g
  },
  {
    id: 'private_key_block',
    regex: /-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY-----[\s\S]{32,}?-----END (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY-----/g
  },
  {
    id: 'slack_token',
    regex: /\bxox[baprs]-[A-Za-z0-9-]{24,}\b/g
  }
];

function isMainModule() {
  return process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
}

function parseArgs(argv) {
  const options = {
    repoRoot: defaultRepoRoot,
    outPath: defaultOutPath
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--') {
      continue;
    } else if (arg === '--repo-root') {
      options.repoRoot = path.resolve(argv[++index] ?? '');
    } else if (arg === '--out') {
      options.outPath = argv[++index] ?? '';
    } else {
      throw new Error(`Unknown supply-chain evidence argument: ${arg}`);
    }
  }
  if (!options.outPath) {
    throw new Error('--out must not be empty');
  }
  return options;
}

function repoPath(repoRoot, relativePath) {
  return path.join(repoRoot, relativePath);
}

function normalizeRelativePath(relativePath) {
  return relativePath.split(path.sep).join('/').replace(/^\.\//, '');
}

function resolveRepoRelative(repoRoot, relativePath) {
  const resolved = path.resolve(repoRoot, relativePath);
  const relative = path.relative(repoRoot, resolved);
  if (relative.startsWith('..') || path.isAbsolute(relative)) {
    throw new Error(`Path escapes repository root: ${relativePath}`);
  }
  return resolved;
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return `sha256:${hash.digest('hex')}`;
}

function sha256Text(text) {
  return `sha256:${crypto.createHash('sha256').update(text).digest('hex')}`;
}

function buildArtifactProvenanceBinding({ artifact, sourceCommit, sourceCheckoutState }) {
  const implementationCommit = sourceCommit;
  const testedCommit = process.env.GITHUB_SHA ?? sourceCommit;
  const workflowRunId = process.env.GITHUB_RUN_ID ?? null;
  const platform = artifact.platform ?? artifact.target?.split('-')[0] ?? null;
  const architecture = artifact.arch ?? artifact.target?.split('-').slice(1).join('-') ?? null;
  const binding = {
    implementationCommit,
    testedCommit,
    workflowRunId,
    artifactSha256: artifact.sha256,
    platform,
    architecture,
    sourceCheckoutState,
    buildSourceCommit: artifact.source_commit ?? null,
    buildSourceCleanTree: artifact.source_clean_tree ?? null,
    buildSourceIdentity: artifact.source_identity ?? null
  };
  return {
    ...binding,
    validation: validateProvenanceBinding(binding),
    buildSourceMetadataValidation: validateArtifactBuildSourceMetadata(artifact, sourceCommit)
  };
}

function bindArtifactSourceIdentity(artifact, provenanceBinding) {
  if (
    provenanceBinding.validation.valid &&
    provenanceBinding.buildSourceMetadataValidation.valid &&
    provenanceBinding.sourceCheckoutState === 'clean'
  ) {
    const provenanceIdentity = sha256Text(
      [
        provenanceBinding.implementationCommit,
        provenanceBinding.testedCommit,
        provenanceBinding.workflowRunId,
        artifact.path,
        provenanceBinding.artifactSha256,
        provenanceBinding.platform,
        provenanceBinding.architecture
      ].join('\n')
    );
    return {
      ...artifact,
      source_commit: provenanceBinding.buildSourceCommit,
      source_clean_tree: 'clean',
      source_identity: provenanceBinding.buildSourceIdentity,
      provenance_identity: provenanceIdentity,
      provenance_binding: provenanceBinding
    };
  }
  return {
    ...artifact,
    provenance_binding: provenanceBinding
  };
}

function run(repoRoot, command, args) {
  const result = spawnSync(command, args, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, CARGO_TERM_COLOR: 'never' }
  });
  return {
    command: [command, ...args].join(' '),
    exit_code: result.status,
    passed: result.status === 0
  };
}

function gitValue(repoRoot, args) {
  const result = run(repoRoot, 'git', args);
  if (!result.passed) {
    return null;
  }
  return spawnSync('git', args, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore']
  }).stdout.trim();
}

function gitStatusLines(repoRoot) {
  const status = gitValue(repoRoot, ['status', '--porcelain']);
  if (!status) {
    return [];
  }
  return status
    .split('\n')
    .map((line) => line.trimEnd())
    .filter(Boolean);
}

function statusPathFromPorcelainLine(line) {
  const rawPath = (line[2] === ' ' ? line.slice(3) : line.slice(2)).trim();
  const renameSeparator = ' -> ';
  const pathPart = rawPath.includes(renameSeparator) ? rawPath.split(renameSeparator).pop() : rawPath;
  if (!pathPart) {
    return '';
  }
  if (pathPart.startsWith('"') && pathPart.endsWith('"')) {
    try {
      return JSON.parse(pathPart);
    } catch {
      return pathPart.slice(1, -1);
    }
  }
  return pathPart;
}

function sourceTreeStatus(repoRoot) {
  return gitStatusLines(repoRoot).filter((line) => {
    const changedPath = normalizeRelativePath(statusPathFromPorcelainLine(line));
    return !changedPath.startsWith(generatedReleaseEvidencePrefix);
  });
}

function trackedFiles(repoRoot) {
  const result = spawnSync('git', ['ls-files'], {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore']
  });
  if (result.status !== 0) {
    return [];
  }
  return result.stdout
    .split('\n')
    .map((entry) => entry.trim())
    .filter(Boolean);
}

function readIfExists(repoRoot, relativePath) {
  const fullPath = repoPath(repoRoot, relativePath);
  if (!fs.existsSync(fullPath)) {
    return null;
  }
  return fs.readFileSync(fullPath, 'utf8');
}

function parseCargoLockComponents(text) {
  const components = [];
  let current = null;
  for (const line of text.split('\n')) {
    if (line.trim() === '[[package]]') {
      if (current?.name && current?.version) {
        components.push(current);
      }
      current = { ecosystem: 'cargo' };
    } else if (current) {
      const match = line.match(/^([a-z_]+)\s*=\s*"([^"]*)"/);
      if (match && ['name', 'version', 'source'].includes(match[1])) {
        current[match[1]] = match[2];
      }
    }
  }
  if (current?.name && current?.version) {
    components.push(current);
  }
  return components;
}

function parsePnpmLockComponents(text) {
  const components = [];
  for (const line of text.split('\n')) {
    const match = line.match(/^\s{2}\/([^@\s][^@\s/]*|@[^/\s]+\/[^@\s]+)@([^:\s]+):\s*$/);
    if (match) {
      components.push({
        ecosystem: 'pnpm',
        name: match[1],
        version: match[2]
      });
    }
  }
  return components;
}

function buildSbom(repoRoot, generatedAt) {
  const cargoLock = readIfExists(repoRoot, 'Cargo.lock');
  const pnpmLock = readIfExists(repoRoot, 'pnpm-lock.yaml');
  const components = [
    ...(cargoLock ? parseCargoLockComponents(cargoLock) : []),
    ...(pnpmLock ? parsePnpmLockComponents(pnpmLock) : [])
  ];
  return {
    bomFormat: 'BrownieReleaseEvidence',
    specVersion: '1.0',
    serialNumber: `urn:uuid:${crypto.randomUUID()}`,
    metadata: {
      generated_at: generatedAt,
      component: {
        type: 'application',
        name: 'brownie-runtime',
        repository: loadPhaseLoopActorDeployment({ repoRoot }).deployment?.repository ?? null
      }
    },
    components
  };
}

function findReleaseArtifacts(repoRoot, options = {}) {
  const artifacts = new Map();
  const evidenceTarget = options.evidenceTarget ?? process.env.BROWNIE_RELEASE_EVIDENCE_TARGET ?? null;
  const collectedRoot = repoPath(repoRoot, '.brownie/release-evidence/artifacts');
  if (fs.existsSync(collectedRoot)) {
    for (const entry of fs.readdirSync(collectedRoot, { withFileTypes: true })) {
      if (!entry.isDirectory()) {
        continue;
      }
      if (evidenceTarget && entry.name !== evidenceTarget) {
        continue;
      }
      const evidencePath = `.brownie/release-evidence/artifacts/${entry.name}/artifact-evidence.json`;
      const smokePath = `.brownie/release-evidence/artifacts/${entry.name}/smoke-evidence.json`;
      const artifactEvidence = readJsonIfExists(repoRoot, evidencePath);
      const smokeEvidence = readJsonIfExists(repoRoot, smokePath);
      const artifact = artifactEvidence?.artifact;
      if (
        artifact &&
        typeof artifact.path === 'string' &&
        fs.existsSync(repoPath(repoRoot, artifact.path))
      ) {
        artifacts.set(artifact.path, {
          path: normalizeRelativePath(artifact.path),
          sha256: sha256File(repoPath(repoRoot, artifact.path)),
          bytes: fs.statSync(repoPath(repoRoot, artifact.path)).size,
          platform: artifactEvidence.platform ?? null,
          arch: artifactEvidence.arch ?? null,
          target: artifactEvidence.target ?? artifact.target ?? entry.name,
          source_commit: artifact.source_commit ?? null,
          source_clean_tree: artifact.source_clean_tree ?? null,
          source_identity: artifact.source_identity ?? null,
          artifact_evidence_path: evidencePath,
          artifact_evidence: artifactEvidence,
          evidence_dir: normalizeRelativePath(path.dirname(evidencePath)),
          smoke_evidence_path: smokeEvidence ? smokePath : null,
          smoke_evidence: smokeEvidence
        });
      }
    }
  }

  if (!evidenceTarget) {
    const candidates = [
      'target/release/brownie',
      'target/release/brownie.exe',
      'target/release/brownie-runtime',
      'target/release/brownie-runtime.exe'
    ];
    for (const entry of fs.readdirSync(repoRoot, { withFileTypes: true })) {
      if (entry.isFile() && /\.(?:vsix|tgz|zip|tar\.gz)$/.test(entry.name)) {
        candidates.push(entry.name);
      }
    }
    const collectedTargets = new Set([...artifacts.values()].map((artifact) => artifact.target));
    for (const artifact of candidates
      .filter((relativePath) => fs.existsSync(repoPath(repoRoot, relativePath)))
      .map((relativePath) => ({
        path: normalizeRelativePath(relativePath),
        sha256: sha256File(repoPath(repoRoot, relativePath)),
        bytes: fs.statSync(repoPath(repoRoot, relativePath)).size,
        platform: process.platform,
        arch: process.arch,
        target: `${process.platform}-${process.arch}`
      }))
      .filter((artifact) => !collectedTargets.has(artifact.target))) {
      artifacts.set(artifact.path, artifact);
    }
  }
  return [...artifacts.values()];
}

function smokeCommand(repoRoot, artifactPath, args) {
  const result = spawnSync(path.resolve(repoRoot, artifactPath), args, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    timeout: 15_000
  });
  return {
    args,
    exit_code: result.status,
    passed: result.status === 0
  };
}

function buildArtifactSmokeSection(repoRoot, artifacts) {
  if (artifacts.length === 0) {
    return {
      status: 'not_executed_missing_artifacts',
      release_blocking: true,
      smoke_targets: []
    };
  }

  const smokeResults = artifacts.map((artifact) => {
    if (artifact.smoke_evidence?.status) {
      const e2eSteps = Array.isArray(artifact.smoke_evidence.e2e_steps) ? artifact.smoke_evidence.e2e_steps : [];
      const journeySteps = Array.isArray(artifact.smoke_evidence.journey_steps) ? artifact.smoke_evidence.journey_steps : [];
      const soakSteps = Array.isArray(artifact.smoke_evidence.soak_steps) ? artifact.smoke_evidence.soak_steps : [];
      const allSteps = new Set([...e2eSteps, ...journeySteps, ...soakSteps]);
      const missingE2eSteps = requiredArtifactSmokeE2eStepIds.filter((stepId) => !allSteps.has(stepId));
      const e2eSatisfied = artifact.smoke_evidence.status === 'satisfied' && missingE2eSteps.length === 0;
      return {
        path: artifact.path,
        status: e2eSatisfied ? 'satisfied' : 'not_executed',
        passed: e2eSatisfied,
        commands: Array.isArray(artifact.smoke_evidence.commands) ? artifact.smoke_evidence.commands : [],
        e2e_steps: e2eSteps,
        journey_steps: journeySteps,
        soak_steps: soakSteps,
        missing_e2e_steps: missingE2eSteps,
        smoke_evidence_path: artifact.smoke_evidence_path
      };
    }
    const isBrownieCli = /(?:^|\/)brownie(?:\.exe)?$/.test(artifact.path);
    if (!isBrownieCli) {
      return {
        path: artifact.path,
        status: 'unsupported_artifact_type',
        passed: false,
        commands: []
      };
    }
    const commands = [
      smokeCommand(repoRoot, artifact.path, ['--version']),
      smokeCommand(repoRoot, artifact.path, ['help', 'run'])
    ];
    const shallowCommandsPassed = commands.every((command) => command.passed);
    return {
      path: artifact.path,
      status: shallowCommandsPassed ? 'not_executed' : 'failed',
      passed: false,
      commands,
      missing_e2e_steps: requiredArtifactSmokeE2eStepIds,
      note: 'Built-in artifact smoke commands are bounded diagnostics only; per-target E2E smoke evidence is required before artifact_smoke can be satisfied.'
    };
  });
  return {
    status: smokeResults.every((entry) => entry.passed) ? 'satisfied' : 'not_executed',
    release_blocking: true,
    smoke_targets: artifacts.map((artifact) => artifact.path),
    smoke_results: smokeResults
  };
}

function readJsonIfExists(repoRoot, relativePath) {
  const fullPath = resolveRepoRelative(repoRoot, relativePath);
  if (!fs.existsSync(fullPath)) {
    return null;
  }
  try {
    return JSON.parse(fs.readFileSync(fullPath, 'utf8'));
  } catch {
    return null;
  }
}

function scanSecrets(repoRoot, files) {
  const findings = [];
  const eligible = files.filter((relativePath) => {
    if (relativePath.startsWith('target/') || relativePath.startsWith('node_modules/')) {
      return false;
    }
    if (/\.(?:png|jpg|jpeg|gif|webp|pdf|pptx|vsix|zip|gz|lock)$/i.test(relativePath)) {
      return false;
    }
    return true;
  });

  for (const relativePath of eligible) {
    const fullPath = repoPath(repoRoot, relativePath);
    let text;
    try {
      const stat = fs.statSync(fullPath);
      if (!stat.isFile() || stat.size > 512 * 1024) {
        continue;
      }
      text = fs.readFileSync(fullPath, 'utf8');
    } catch {
      continue;
    }
    for (const pattern of secretPatterns) {
      pattern.regex.lastIndex = 0;
      if (pattern.regex.test(text)) {
        findings.push({
          path: normalizeRelativePath(relativePath),
          pattern_id: pattern.id
        });
      }
    }
  }
  return findings;
}

function statusFromRequiredTools(toolResults) {
  if (toolResults.some((entry) => entry.available === true && entry.passed === false)) {
    return 'failed';
  }
  if (toolResults.every((entry) => entry.available === true && entry.passed === true)) {
    return 'satisfied';
  }
  return 'partial_tooling_missing';
}

function commandAvailable(command) {
  const result = spawnSync(command, ['--version'], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore']
  });
  return result.status === 0;
}

function buildDependencyEvidence(repoRoot) {
  const cargoMetadata = run(repoRoot, 'cargo', ['metadata', '--locked', '--format-version', '1', '--no-deps']);
  const cargoAuditAvailable = commandAvailable('cargo-audit') || run(repoRoot, 'cargo', ['audit', '--version']).passed;
  const cargoDenyAvailable = commandAvailable('cargo-deny') || run(repoRoot, 'cargo', ['deny', '--version']).passed;
  const pnpmAvailable = commandAvailable('pnpm');
  const cargoAudit = cargoAuditAvailable ? run(repoRoot, 'cargo', ['audit']) : null;
  const cargoDeny = cargoDenyAvailable ? run(repoRoot, 'cargo', ['deny', 'check']) : null;
  const pnpmAudit = pnpmAvailable ? run(repoRoot, 'pnpm', ['audit', '--prod', '--audit-level', 'moderate', '--json']) : null;

  const tools = [
    {
      id: 'cargo_metadata_locked',
      available: true,
      passed: cargoMetadata.passed,
      command: cargoMetadata.command
    },
    {
      id: 'cargo_audit',
      available: cargoAuditAvailable,
      passed: cargoAudit?.passed ?? false,
      command: 'cargo audit'
    },
    {
      id: 'cargo_deny',
      available: cargoDenyAvailable,
      passed: cargoDeny?.passed ?? false,
      command: 'cargo deny check'
    },
    {
      id: 'pnpm_audit',
      available: pnpmAvailable,
      passed: pnpmAudit?.passed ?? false,
      command: 'pnpm audit --prod --audit-level moderate'
    }
  ];

  return {
    status: statusFromRequiredTools(tools),
    release_blocking: true,
    tools,
    note: 'RRP-8.4 records fail-closed dependency/security/license evidence slots; missing cargo audit, cargo deny, or pnpm audit execution remains release-blocking.'
  };
}

function writeJson(repoRoot, relativePath, value) {
  const fullPath = resolveRepoRelative(repoRoot, relativePath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, `${JSON.stringify(value, null, 2)}\n`);
}

function writeText(repoRoot, relativePath, value) {
  const fullPath = resolveRepoRelative(repoRoot, relativePath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, value);
}

export function buildSupplyChainArtifactEvidence(options = {}) {
  const repoRoot = options.repoRoot ?? defaultRepoRoot;
  const outPath = normalizeRelativePath(options.outPath ?? defaultOutPath);
  const generatedAt = options.generatedAt ?? new Date().toISOString();
  const outDir = normalizeRelativePath(path.dirname(outPath));
  const files = trackedFiles(repoRoot);
  const lockfiles = ['Cargo.lock', 'pnpm-lock.yaml']
    .filter((relativePath) => fs.existsSync(repoPath(repoRoot, relativePath)))
    .map((relativePath) => ({
      path: relativePath,
      sha256: sha256File(repoPath(repoRoot, relativePath))
    }));
  const secretFindings = scanSecrets(repoRoot, files);
  const evidenceTarget = options.evidenceTarget ?? process.env.BROWNIE_RELEASE_EVIDENCE_TARGET ?? null;
  const discoveredArtifacts = findReleaseArtifacts(repoRoot, { evidenceTarget });
  const provenancePath = normalizeRelativePath(path.join(outDir, 'brownie-runtime-provenance.json'));
  const sourceCommit = gitValue(repoRoot, ['rev-parse', 'HEAD']);
  const treeStatus = sourceTreeStatus(repoRoot);
  const sourceCheckoutState = treeStatus.length === 0 ? 'clean' : 'dirty';
  const artifacts = discoveredArtifacts.map((artifact) =>
    bindArtifactSourceIdentity(
      artifact,
      buildArtifactProvenanceBinding({ artifact, sourceCommit, sourceCheckoutState })
    )
  );
  const releaseEvidenceBinding = buildReleaseEvidenceRoundtripBinding({ repoRoot, artifacts });
  const releaseEvidenceBindingSummary = summarizeReleaseEvidenceRoundtripBinding(releaseEvidenceBinding);
  const sbom = buildSbom(repoRoot, generatedAt);
  const sbomPath = normalizeRelativePath(path.join(outDir, 'brownie-runtime-sbom.json'));
  writeJson(repoRoot, sbomPath, sbom);
  const dependencyEvidence = buildDependencyEvidence(repoRoot);
  const artifactSmoke = buildArtifactSmokeSection(repoRoot, artifacts);
  const artifactTargets = new Set(artifacts.map((artifact) => artifact.target));
  const missingReleasePlatforms = requiredReleasePlatforms.filter((platform) => !artifactTargets.has(platform));
  const artifactsMissingSourceIdentity = artifacts.filter(
    (artifact) =>
      !sourceCommitHashPattern.test(artifact.source_commit) ||
      artifact.source_clean_tree !== 'clean' ||
      !hashPattern.test(artifact.source_identity)
  );
  if (artifactSmoke.status === 'satisfied' && missingReleasePlatforms.length > 0) {
    artifactSmoke.status = 'partial_cross_platform_missing';
    artifactSmoke.required_platforms = requiredReleasePlatforms;
    artifactSmoke.present_platforms = [...artifactTargets].sort();
    artifactSmoke.missing_platforms = missingReleasePlatforms;
  }
  const integrityDecision = readJsonIfExists(repoRoot, 'docs/architecture/owner-integrity-authority-decision.json');
  const integrityApproved = integrityDecision?.decision_status === 'approved' && integrityDecision?.owner_approved === true;
  const provenance = {
    schema_version: 1,
    provenance_id: 'brownie-runtime-local-provenance-v1',
    source_commit: sourceCommit,
    source_tree_dirty: treeStatus.length > 0,
    workflow_run_id: process.env.GITHUB_RUN_ID ?? null,
    generated_at: generatedAt,
    sbom_path: sbomPath,
    artifact_paths: artifacts.map((artifact) => artifact.path),
    release_ready: false,
    note: 'Local provenance evidence is not a signature and does not replace owner-controlled release signing or GitHub workflow provenance.'
  };
  writeJson(repoRoot, provenancePath, provenance);

  const checksumEntries = [
    {
      path: sbomPath,
      sha256: sha256File(repoPath(repoRoot, sbomPath))
    },
    {
      path: provenancePath,
      sha256: sha256File(repoPath(repoRoot, provenancePath))
    },
    ...artifacts
  ];
  const checksumPath = normalizeRelativePath(path.join(outDir, 'SHA256SUMS'));
  writeText(
    repoRoot,
    checksumPath,
    checksumEntries
      .map((entry) => `${entry.sha256.replace(/^sha256:/, '')}  ${entry.path}`)
      .sort()
      .join('\n') + '\n'
  );

  const sections = {
    lockfile_fixed: {
      status: lockfiles.length === 2 ? 'satisfied' : 'missing_lockfile',
      release_blocking: true,
      lockfiles
    },
    dependency_security_license_scan: dependencyEvidence,
    secret_scan: {
      status: secretFindings.length === 0 ? 'satisfied' : 'failed',
      release_blocking: true,
      scanner: 'brownie-high-confidence-secret-patterns-v1',
      scanned_tracked_file_count: files.length,
      findings_count: secretFindings.length,
      findings: secretFindings
    },
    sbom: {
      status: 'satisfied',
      release_blocking: true,
      path: sbomPath,
      sha256: sha256File(repoPath(repoRoot, sbomPath)),
      component_count: sbom.components.length
    },
    artifacts: {
      status:
        artifacts.length === 0
          ? 'not_generated'
          : missingReleasePlatforms.length > 0
            ? 'partial_cross_platform_missing'
            : artifactsMissingSourceIdentity.length > 0
              ? 'partial_source_identity_missing'
              : 'satisfied',
      release_blocking: true,
      required_platforms: requiredReleasePlatforms,
      present_platforms: [...artifactTargets].sort(),
      missing_platforms: missingReleasePlatforms,
      missing_source_identity_targets: artifactsMissingSourceIdentity.map((artifact) => artifact.target),
      release_evidence_binding: releaseEvidenceBinding,
      release_evidence_binding_summary: releaseEvidenceBindingSummary,
      artifacts
    },
    artifact_smoke: artifactSmoke,
    checksums: {
      status:
        artifacts.length === 0
          ? 'partial_no_release_artifacts'
          : missingReleasePlatforms.length === 0
            ? 'satisfied'
            : 'partial_cross_platform_missing',
      release_blocking: true,
      path: checksumPath,
      sha256: sha256File(repoPath(repoRoot, checksumPath)),
      entries: checksumEntries.map((entry) => ({
        path: entry.path,
        sha256: entry.sha256
      }))
    },
    signature_or_integrity_proof: {
      status:
        integrityApproved && artifacts.length > 0 && missingReleasePlatforms.length === 0
          ? 'satisfied'
          : 'partial_cross_platform_missing',
      release_blocking: true,
      path: integrityApproved ? 'docs/architecture/owner-integrity-authority-decision.json' : null,
      proof_kind: integrityApproved ? 'owner_approved_integrity_authority_with_sha256sums' : null,
      owner_action: integrityApproved
        ? 'Keep owner-approved integrity authority evidence and SHA256SUMS current until stronger artifact signing is introduced.'
        : 'Configure signing authority or approve a formal integrity mechanism before public release.'
    },
    provenance: {
      status: 'satisfied',
      release_blocking: true,
      path: provenancePath,
      sha256: sha256File(repoPath(repoRoot, provenancePath))
    }
  };

  const sourceCheckoutValidation = validateSourceCheckoutClean({ sourceCheckoutState });
  const failClosedReasons = [];
  if (treeStatus.length > 0) {
    failClosedReasons.push('source_tree_dirty:true');
  }
  if (!sourceCheckoutValidation.valid) {
    failClosedReasons.push(`source_checkout_state:${sourceCheckoutState}`);
  }
  if (releaseEvidenceBinding.status !== 'satisfied') {
    failClosedReasons.push(`release_evidence_binding:${releaseEvidenceBinding.status}`);
  }
  for (const sectionId of requiredSections) {
    const section = sections[sectionId];
    if (!section || section.status !== 'satisfied') {
      failClosedReasons.push(`${sectionId}:${section?.status ?? 'missing'}`);
    }
  }

  return {
    schema_version: 1,
    evidence_id: 'brownie-supply-chain-artifact-evidence-v1',
    phase: 'RRP-8.4',
    repository: loadPhaseLoopActorDeployment({ repoRoot }).deployment?.repository ?? null,
    generated_at: generatedAt,
    source_commit: sourceCommit,
    source_tree_dirty: treeStatus.length > 0,
    sourceCheckoutState,
    source_checkout: {
      state: sourceCheckoutState,
      validation: sourceCheckoutValidation,
      dirty_path_count: treeStatus.length
    },
    release_evidence_binding: releaseEvidenceBinding,
    release_evidence_binding_summary: releaseEvidenceBindingSummary,
    release_ready: false,
    runtime_release_ready: false,
    required_sections: requiredSections,
    sections,
    fail_closed_reasons: failClosedReasons
  };
}

export function writeSupplyChainArtifactEvidence(options = {}) {
  const repoRoot = options.repoRoot ?? defaultRepoRoot;
  const outPath = normalizeRelativePath(options.outPath ?? defaultOutPath);
  const evidence = buildSupplyChainArtifactEvidence({ ...options, repoRoot, outPath });
  writeJson(repoRoot, outPath, evidence);
  return { evidence, outPath };
}

if (isMainModule()) {
  try {
    const options = parseArgs(process.argv.slice(2));
    const result = writeSupplyChainArtifactEvidence(options);
    process.stdout.write(`${JSON.stringify({ path: result.outPath, release_ready: result.evidence.release_ready, fail_closed_reasons: result.evidence.fail_closed_reasons }, null, 2)}\n`);
  } catch (error) {
    console.error(`Supply-chain/artifact evidence generation failed: ${error.message}`);
    process.exit(1);
  }
}
