import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const defaultRepoRoot = path.resolve(__dirname, '..');
const defaultWorkflowPath = '.github/workflows/release.yml';
const defaultCiWorkflowPath = '.github/workflows/ci.yml';

const collectorCommands = [
  'release:supply-chain-artifact-evidence',
  'guard:supply-chain-artifact-evidence',
  'release:runtime-operational-evidence',
  'guard:runtime-operational-evidence'
];

const canonicalTargets = [
  'darwin-arm64',
  'linux-arm64',
  'linux-x64',
  'win32-x64'
].sort();

function requireMatch(text, expression, message, errors) {
  if (!expression.test(text)) errors.push(message);
}

function jobBlock(workflow, jobName) {
  const heading = new RegExp(`^  ${jobName}:\\n`, 'm');
  const match = heading.exec(workflow);
  if (!match) return '';
  const start = match.index;
  const next = /^  [A-Za-z0-9_-]+:\n/gm;
  next.lastIndex = start + match[0].length;
  const boundary = next.exec(workflow);
  return workflow.slice(start, boundary?.index);
}

function targetSet(job) {
  return [...job.matchAll(/^\s+target: ([A-Za-z0-9_-]+)$/gm)]
    .map((match) => match[1])
    .sort()
    .join(',');
}

function stepBlock(job, stepName) {
  const heading = new RegExp(`^      - name: ${stepName}\\n`, 'm');
  const match = heading.exec(job);
  if (!match) return '';
  const following = /^      - name: /gm;
  following.lastIndex = match.index + match[0].length;
  const boundary = following.exec(job);
  return job.slice(match.index, boundary?.index);
}

export function validateReleaseWorkflowArtifactTopology(workflow) {
  const errors = [];
  const build = jobBlock(workflow, 'build-and-evidence');
  const roundtrip = jobBlock(workflow, 'artifact-roundtrip');
  const aggregate = jobBlock(workflow, 'release-roundtrip-aggregate');

  if (!build) errors.push('release workflow must define build-and-evidence.');
  if (!roundtrip) errors.push('release workflow must define artifact-roundtrip.');
  if (!build || !roundtrip) return errors;

  if (targetSet(build) !== targetSet(roundtrip) || targetSet(build).length === 0) {
    errors.push('artifact-roundtrip matrix targets must exactly match build-and-evidence matrix targets.');
  }

  const buildTargets = targetSet(build).split(',').filter(Boolean).sort();
  const canonicalSet = canonicalTargets.join(',');
  if (buildTargets.join(',') !== canonicalSet) {
    errors.push(`release workflow matrix must cover exactly the canonical targets: ${canonicalTargets.join(', ')}. Found: ${buildTargets.join(', ') || '(none)'}`);
  }
  requireMatch(roundtrip, /^    needs: build-and-evidence$/m, 'artifact-roundtrip must depend on build-and-evidence.', errors);
  requireMatch(
    build,
    /- name: Verify release workflow artifact topology\n\s+run: pnpm --workspace-root guard:release-workflow-artifact-topology/u,
    'build-and-evidence must run the artifact topology guard before building release artifacts.',
    errors
  );

  requireMatch(
    build,
    /name: artifacts-\$\{\{ matrix\.target \}\}[\s\S]*?\.brownie\/release-evidence\/artifacts\/\$\{\{ matrix\.target \}\}\//u,
    'build-and-evidence must upload each target-local release-evidence directory in artifacts-${{ matrix.target }}.',
    errors
  );
  requireMatch(
    roundtrip,
    /name: artifacts-\$\{\{ matrix\.target \}\}\n\s+path: roundtrip-download/u,
    'artifact-roundtrip must download only artifacts-${{ matrix.target }} into roundtrip-download.',
    errors
  );

  const bind = stepBlock(roundtrip, 'Bind downloaded runtime evidence to this release artifact');
  requireMatch(
    bind,
    /source_evidence_dir="roundtrip-download\/\.brownie\/release-evidence\/artifacts\/\$\{\{ matrix\.target \}\}"/u,
    'binding step must source the target-local downloaded evidence directory.',
    errors
  );
  requireMatch(
    bind,
    /bound_evidence_dir="\.brownie\/release-evidence\/artifacts\/\$\{\{ matrix\.target \}\}"/u,
    'binding step must restore evidence to the target-local collector directory.',
    errors
  );
  requireMatch(
    bind,
    /cp -R "\$source_evidence_dir"\/\. "\$bound_evidence_dir"\/[\s\S]*?cp roundtrip-download\/runtime-journey-evidence\.json "\$bound_evidence_dir\/runtime-journey-evidence\.json"[\s\S]*?cp roundtrip-download\/runtime-stateful-soak-evidence\.json "\$bound_evidence_dir\/runtime-stateful-soak-evidence\.json"[\s\S]*?rm -rf roundtrip-download/u,
    'binding step must restore artifact, journey, and soak receipts before removing the download directory.',
    errors
  );

  const collector = stepBlock(roundtrip, 'Generate and validate bound release evidence');
  requireMatch(
    collector,
    /BROWNIE_RELEASE_EVIDENCE_TARGET: \$\{\{ matrix\.target \}\}/u,
    'bound release evidence collection must set BROWNIE_RELEASE_EVIDENCE_TARGET to matrix.target.',
    errors
  );
  for (const command of collectorCommands) {
    requireMatch(collector, new RegExp(`pnpm --workspace-root ${command.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`, 'u'), `bound release evidence collection must run ${command}.`, errors);
  }

  const upload = stepBlock(roundtrip, 'Upload validated bound release evidence');
  const targetReceipt = stepBlock(roundtrip, 'Verify and write target receipt');
  requireMatch(targetReceipt, /BROWNIE_RELEASE_REQUIRE_WORKFLOW_PROVENANCE: '1'/u, 'target receipt requires Workflow provenance.', errors);
  requireMatch(targetReceipt, /BROWNIE_ROUNDTRIP_TARGET: \$\{\{ matrix\.target \}\}/u, 'target receipt must use its matrix target.', errors);
  requireMatch(targetReceipt, /run: node scripts\/release-roundtrip-aggregate\.mjs target "\$BROWNIE_ROUNDTRIP_TARGET"/u, 'target receipt must run the target verifier.', errors);
  requireMatch(upload, /name: release-evidence-\$\{\{ matrix\.target \}\}/u, 'validated evidence upload must be target-scoped.', errors);
  for (const pathFragment of [
    '.brownie/release-evidence/supply-chain-artifact-evidence.json',
    '.brownie/release-evidence/runtime-operational-evidence.json',
    '.brownie/release-evidence/artifacts/${{ matrix.target }}/artifact-evidence.json',
    '.brownie/release-evidence/artifacts/${{ matrix.target }}/${{ matrix.archive_name }}',
    '.brownie/release-evidence/artifacts/${{ matrix.target }}/runtime-journey-evidence.json',
    '.brownie/release-evidence/artifacts/${{ matrix.target }}/runtime-stateful-soak-evidence.json',
    '.brownie/release-evidence/artifacts/${{ matrix.target }}/roundtrip-target-receipt.json'
  ]) {
    requireMatch(upload, new RegExp(pathFragment.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'u'), `validated evidence upload must include ${pathFragment}.`, errors);
  }

  const collectorPattern = new RegExp(collectorCommands.map((command) => command.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'gu');
  for (const match of workflow.matchAll(collectorPattern)) {
    const offset = match.index ?? 0;
    const roundtripOffset = workflow.indexOf(roundtrip);
    const inRoundtrip = offset >= roundtripOffset && offset < roundtripOffset + roundtrip.length;
    const buildOffset = workflow.indexOf(build);
    const inBuild = offset >= buildOffset && offset < buildOffset + build.length;
    const isBuildSupplyCollector = inBuild && [
      'release:supply-chain-artifact-evidence',
      'guard:supply-chain-artifact-evidence'
    ].includes(match[0]);
    // The aggregate job may regenerate supply-chain evidence only inside the
    // dedicated post-ingestion step, where all four bound physical artifacts
    // are present; every other aggregate location stays out of scope.
    const regenerateStep = stepBlock(aggregate, 'Regenerate supply-chain evidence for ingested artifacts');
    const regenerateOffset = regenerateStep ? workflow.indexOf(regenerateStep) : -1;
    const aggregateOffset = aggregate ? workflow.indexOf(aggregate) : -1;
    const inAggregateRegenerate =
      match[0] === 'release:supply-chain-artifact-evidence' &&
      regenerateOffset >= 0 &&
      aggregateOffset >= 0 &&
      offset >= regenerateOffset &&
      offset < regenerateOffset + regenerateStep.length &&
      offset >= aggregateOffset &&
      offset < aggregateOffset + aggregate.length;
    if (!inRoundtrip && !isBuildSupplyCollector && !inAggregateRegenerate) {
      errors.push(`${match[0]} must not run outside the target-scoped artifact-roundtrip job.`);
    }
  }
  const orderedStepNames = [
    'Run downloaded artifact Runtime journey',
    'Run downloaded artifact stateful soak',
    'Bind downloaded runtime evidence to this release artifact',
    'Generate and validate bound release evidence',
    'Verify and write target receipt',
    'Upload validated bound release evidence'
  ];
  const positions = orderedStepNames.map((name) => roundtrip.indexOf(`- name: ${name}`));
  if (positions.some((position) => position < 0) || positions.some((position, index) => index > 0 && position <= positions[index - 1])) {
    errors.push('artifact roundtrip evidence steps must run journey, soak, binding, collection, then upload in that order.');
  }
  requireMatch(aggregate, /^    needs: artifact-roundtrip$/m, 'aggregate must depend on every artifact-roundtrip job.', errors);
  requireMatch(stepBlock(aggregate, 'Download all bound release evidence'),
    /uses: actions\/download-artifact@v4[\s\S]*?pattern: release-evidence-\*\n\s+path: aggregate-download/u,
    'aggregate must download the target evidence bundles into separate directories.', errors);
  const verifyAggregate = stepBlock(aggregate, 'Verify aggregate release roundtrip receipts');
  requireMatch(verifyAggregate, /BROWNIE_RELEASE_REQUIRE_WORKFLOW_PROVENANCE: '1'/u, 'aggregate requires Workflow provenance.', errors);
  requireMatch(verifyAggregate, /^        run: node scripts\/release-roundtrip-aggregate\.mjs aggregate aggregate-download$/m,
    'aggregate must run the all-target verifier.', errors);
  requireMatch(stepBlock(aggregate, 'Upload aggregate release roundtrip receipt'),
    /path: release-roundtrip-aggregate\.json\n\s+if-no-files-found: error/u,
    'aggregate must upload its verified receipt.', errors);
  requireMatch(aggregate, /^      BROWNIE_RELEASE_LOCAL_ARTIFACT_OUT_ROOT: \.brownie\/release-evidence\/local-artifact-scratch$/m,
    'aggregate must rebuild local artifacts into the scratch out root so ingested bound evidence stays intact.', errors);
  const ingest = stepBlock(aggregate, 'Ingest bound evidence into canonical release tree');
  requireMatch(ingest, /bundles=\(aggregate-download\/release-evidence-\*\/\)/u,
    'aggregate must ingest every downloaded bound evidence bundle.', errors);
  requireMatch(ingest, /canonical="\.brownie\/release-evidence\/artifacts\/\$target"/u,
    'aggregate must ingest bound evidence into the canonical release evidence tree.', errors);
  requireMatch(ingest, /\.tar\.gz\) tar -xzf/u, 'aggregate must expand tar.gz archives during evidence ingestion.', errors);
  requireMatch(ingest, /\.zip\) unzip -q/u, 'aggregate must expand zip archives during evidence ingestion.', errors);
  requireMatch(ingest, /cp "\$bound\/artifact-evidence\.json" "\$canonical\/artifact-evidence\.json"/u,
    'aggregate must keep the bound uploaded artifact evidence authoritative.', errors);
  requireMatch(ingest, /rm -rf aggregate-download release-roundtrip-aggregate\.json/u,
    'aggregate must remove the ingested download scratch and the uploaded aggregate receipt so the source tree stays clean outside the release evidence prefix.', errors);
  const regenerateEvidence = stepBlock(aggregate, 'Regenerate supply-chain evidence for ingested artifacts');
  requireMatch(regenerateEvidence,
    /pnpm --workspace-root release:supply-chain-artifact-evidence/u,
    'aggregate must regenerate supply-chain evidence from the ingested artifacts so its checksums describe the run-bound binaries.', errors);
  requireMatch(regenerateEvidence,
    /git status --porcelain \| grep -v '\^\.\. \\.brownie\/release-evidence\/'/u,
    'aggregate regeneration must inspect the source tree outside the release evidence prefix.', errors);
  requireMatch(regenerateEvidence,
    /exit 1/u,
    'aggregate regeneration must fail closed when the source tree is not clean outside the release evidence prefix.', errors);
  const verifyReceiptPosition = aggregate.indexOf('- name: Verify aggregate release roundtrip receipts');
  const ingestPosition = aggregate.indexOf('- name: Ingest bound evidence into canonical release tree');
  const regeneratePosition = aggregate.indexOf('- name: Regenerate supply-chain evidence for ingested artifacts');
  const shippingGatePosition = aggregate.indexOf('- name: Run real shipping gate');
  if (verifyReceiptPosition < 0 || ingestPosition <= verifyReceiptPosition || shippingGatePosition <= ingestPosition) {
    errors.push('aggregate must ingest bound evidence after receipt verification and before the shipping gate.');
  }
  if (regeneratePosition <= ingestPosition || shippingGatePosition <= regeneratePosition) {
    errors.push('aggregate must regenerate supply-chain evidence after ingestion and before the shipping gate.');
  }
  requireMatch(stepBlock(aggregate, 'Run real shipping gate'),
    /^        run: \|\n          pnpm --workspace-root release:gate -- --evidence \.brownie\/release-evidence\/release-gate-receipt\.json$/m,
    'aggregate must run the real (non-dry-run) shipping gate after final aggregation.', errors);
  requireMatch(stepBlock(aggregate, 'Upload shipping gate receipt'),
    /uses: actions\/upload-artifact@v4\n\s+with:\n\s+name: release-gate-receipt\n\s+path: \.brownie\/release-evidence\/release-gate-receipt\.json\n\s+if-no-files-found: error/u,
    'aggregate must upload the shipping gate receipt as a CI artifact.', errors);
  if (/^ +(?:if:|continue-on-error:)/m.test(aggregate) || /^ +(?:if:|continue-on-error:)/m.test(targetReceipt)) {
    errors.push('target and aggregate receipt verification must be mandatory.');
  }
  return errors;
}

export function validateCiEarlyTopologyGate(ciWorkflow) {
  const errors = [];
  const gate = ciWorkflow.indexOf('- name: Fail fast on release workflow artifact topology');
  const cargo = ciWorkflow.indexOf('- name: Cargo fmt');
  if (gate < 0) errors.push('CI must run the release workflow artifact topology gate.');
  if (cargo < 0 || (gate >= 0 && gate > cargo)) {
    errors.push('CI must run the release workflow artifact topology gate before Cargo work.');
  }
  requireMatch(
    ciWorkflow,
    /- name: Fail fast on release workflow artifact topology\n\s+run: \|\n\s+node scripts\/guard-release-workflow-artifact-topology\.mjs\n\s+node --test scripts\/guard-release-workflow-artifact-topology\.test\.mjs/u,
    'CI early topology gate must execute both the guard and its regression test.',
    errors
  );
  return errors;
}

export function runReleaseWorkflowArtifactTopologyGuard(options = {}) {
  const repoRoot = path.resolve(options.repoRoot ?? defaultRepoRoot);
  const workflowPath = options.workflowPath ?? defaultWorkflowPath;
  const workflow = options.workflow ?? fs.readFileSync(path.join(repoRoot, workflowPath), 'utf8');
  const ciWorkflowPath = options.ciWorkflowPath ?? defaultCiWorkflowPath;
  const ciWorkflow = options.ciWorkflow ?? fs.readFileSync(path.join(repoRoot, ciWorkflowPath), 'utf8');
  const errors = [
    ...validateReleaseWorkflowArtifactTopology(workflow),
    ...validateCiEarlyTopologyGate(ciWorkflow)
  ];
  if (errors.length > 0) throw new Error(`Release workflow artifact topology guard failed:\n- ${errors.join('\n- ')}`);
  return { workflowPath, targetSet: targetSet(jobBlock(workflow, 'artifact-roundtrip')).split(',') };
}

if (process.argv[1] === __filename) {
  const result = runReleaseWorkflowArtifactTopologyGuard();
  process.stdout.write(`Release workflow artifact topology guard passed for ${result.targetSet.join(', ')}.\n`);
}
