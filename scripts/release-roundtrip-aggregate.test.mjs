import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import assert from 'node:assert/strict';
import test from 'node:test';
import { aggregateRoundtripReceipts, measureRoundtripArtifact, targetReceipt } from './release-roundtrip-aggregate.mjs';

const subject = {
  source_commit: 'a'.repeat(40),
  tested_commit: 'b'.repeat(40),
  workflow_run_id: '42',
  workflow_run_attempt: '2',
};
const targets = ['linux-x64', 'linux-arm64', 'darwin-arm64', 'win32-x64'];
const artifactBytes = target => ({
  package: Buffer.from(`${target} package`),
  cli: Buffer.from(`${target} CLI`),
  runtime: Buffer.from(`${target} Runtime`),
});
const receipts = targets.map(target => ({ ...subject, target, artifact: measureRoundtripArtifact(artifactBytes(target)) }));

test('matches each declared target to independently measured package and executable bytes', async () => {
  const verified = await aggregateRoundtripReceipts(subject, targets, receipts.toReversed(), artifactBytes);
  assert.deepEqual(verified, {
    ...subject,
    targets: receipts.map(({target, artifact}) => ({target, artifact})),
  });
});

test('rejects missing, duplicated and foreign targets before reading artifact bytes', async () => {
  const unreadable = () => assert.fail('receipt set must be validated before artifacts are read');
  await assert.rejects(aggregateRoundtripReceipts(subject, targets, receipts.slice(1), unreadable), /Missing roundtrip targets/);
  await assert.rejects(aggregateRoundtripReceipts(subject, targets, [...receipts, receipts[0]], unreadable), /duplicate roundtrip target/);
  await assert.rejects(aggregateRoundtripReceipts(subject, targets, [{ ...receipts[0], target: 'linux-arm64' }, ...receipts.slice(1)], unreadable), /Unexpected/);
});

test('rejects foreign provenance and distinguishes Git object IDs from SHA-256', async () => {
  for (const [field, value] of [['source_commit', 'c'.repeat(40)], ['tested_commit', 'c'.repeat(40)], ['workflow_run_id', '43'], ['workflow_run_attempt', '1']]) {
    await assert.rejects(aggregateRoundtripReceipts(subject, targets, [{ ...receipts[0], [field]: value }, ...receipts.slice(1)], artifactBytes), /Foreign roundtrip subject/);
  }
  await assert.rejects(aggregateRoundtripReceipts({ ...subject, tested_commit: 'b'.repeat(64) }, targets, receipts, artifactBytes), /Invalid release roundtrip subject/);
});

test('rejects substitution of the package, CLI or Runtime bytes', async () => {
  for (const field of ['package', 'cli', 'runtime']) {
    await assert.rejects(aggregateRoundtripReceipts(subject, targets, receipts,
      target => ({ ...artifactBytes(target), [field]: Buffer.from('substituted') })), /Roundtrip digest mismatch/);
  }
});

const jobSubject = {
  source_commit: 'd'.repeat(40),
  tested_commit: 'e'.repeat(40),
  workflow_run_id: '77',
  workflow_run_attempt: '3',
};

function buildTargetReceiptFixture() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-target-receipt-test-'));
  const directory = path.join(root, 'artifacts', 'linux-x64');
  fs.mkdirSync(directory, { recursive: true });
  const staging = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-target-receipt-staging-'));
  const cli = Buffer.from('roundtrip brownie cli bytes');
  const runtime = Buffer.from('roundtrip brownie runtime bytes');
  fs.writeFileSync(path.join(staging, 'brownie'), cli);
  fs.writeFileSync(path.join(staging, 'brownie-runtime'), runtime);
  fs.writeFileSync(path.join(staging, 'SHA256SUMS'), 'placeholder\n');
  fs.writeFileSync(path.join(staging, 'artifact-evidence.json'), '{}\n');
  execFileSync('tar', ['-czf', path.join(directory, 'brownie-linux-x64.tar.gz'), '-C', staging,
    'brownie', 'brownie-runtime', 'SHA256SUMS', 'artifact-evidence.json']);
  const digest = data => `sha256:${createHash('sha256').update(data).digest('hex')}`;
  const artifact = {
    archive_sha256: digest(fs.readFileSync(path.join(directory, 'brownie-linux-x64.tar.gz'))),
    artifact_sha256: digest(cli),
    runtime_sha256: digest(runtime),
  };
  const binding = {
    target: 'linux-x64',
    status: 'satisfied',
    errors: [],
    implementation_commit: `sha256:${jobSubject.source_commit}`,
    tested_commit: jobSubject.tested_commit,
    workflow_run_id: jobSubject.workflow_run_id,
    package_sha256: artifact.archive_sha256,
    binary_sha256: artifact.artifact_sha256,
    runtime_sha256: artifact.runtime_sha256,
  };
  const collector = { release_evidence_binding: { bindings: [binding] } };
  const writeJson = (file, value) => fs.writeFileSync(file, JSON.stringify(value, null, 2) + '\n');
  writeJson(path.join(root, 'runtime-operational-evidence.json'), collector);
  writeJson(path.join(root, 'supply-chain-artifact-evidence.json'), { ...collector, source_commit: jobSubject.source_commit });
  const evidence = (id, check) => ({
    evidence_id: id,
    target: 'linux-x64',
    tested_commit: jobSubject.tested_commit,
    workflow_run_id: jobSubject.workflow_run_id,
    workflow_run_attempt: jobSubject.workflow_run_attempt,
    checks: { [check]: { passed: true } },
    artifact: { ...artifact },
  });
  writeJson(path.join(directory, 'runtime-journey-evidence.json'), evidence('brownie-release-artifact-runtime-journey-v1', 'journey-completed'));
  writeJson(path.join(directory, 'runtime-stateful-soak-evidence.json'), evidence('brownie-release-artifact-stateful-soak-v1', 'soak-boundary'));
  return { root, directory, artifact };
}

test('targetReceipt accepts a package, collector and journey/soak evidence that all bind to the same subject', () => {
  const fixture = buildTargetReceiptFixture();
  assert.deepEqual(targetReceipt(jobSubject, fixture.root, fixture.directory, 'linux-x64'), {
    ...jobSubject, target: 'linux-x64', artifact: fixture.artifact,
  });
});

test('targetReceipt rejects contaminated or tampered collector evidence for the job target', () => {
  const mutate = (file, apply) => {
    const fixture = buildTargetReceiptFixture();
    const location = path.join(fixture.root, file);
    const value = JSON.parse(fs.readFileSync(location, 'utf8'));
    apply(value);
    fs.writeFileSync(location, JSON.stringify(value, null, 2) + '\n');
    assert.throws(() => targetReceipt(jobSubject, fixture.root, fixture.directory, 'linux-x64'),
      error => error instanceof Error && error.message.startsWith('Collector evidence mismatch'));
  };
  for (const file of ['runtime-operational-evidence.json', 'supply-chain-artifact-evidence.json']) {
    mutate(file, value => { value.release_evidence_binding.bindings[0].package_sha256 = `sha256:${'f'.repeat(64)}`; });
    mutate(file, value => { value.release_evidence_binding.bindings[0].tested_commit = 'a'.repeat(40); });
    mutate(file, value => { value.release_evidence_binding.bindings[0].workflow_run_id = '78'; });
    mutate(file, value => { value.release_evidence_binding.bindings.push({ ...value.release_evidence_binding.bindings[0] }); });
  }
  mutate('supply-chain-artifact-evidence.json', value => { value.source_commit = 'b'.repeat(40); });
});

test('targetReceipt rejects journey and soak evidence from another run, attempt or digest', () => {
  const mutate = (kind, apply) => {
    const fixture = buildTargetReceiptFixture();
    const location = path.join(fixture.directory, `runtime-${kind}-evidence.json`);
    const value = JSON.parse(fs.readFileSync(location, 'utf8'));
    apply(value);
    fs.writeFileSync(location, JSON.stringify(value, null, 2) + '\n');
    assert.throws(() => targetReceipt(jobSubject, fixture.root, fixture.directory, 'linux-x64'),
      error => error instanceof Error && error.message === `Roundtrip evidence mismatch: linux-x64 ${kind}`);
  };
  mutate('journey', value => { value.workflow_run_attempt = '2'; });
  mutate('journey', value => { value.workflow_run_id = '78'; });
  mutate('journey', value => { value.checks['journey-completed'].passed = false; });
  mutate('journey', value => { value.artifact.runtime_sha256 = `sha256:${'f'.repeat(64)}`; });
  mutate('stateful-soak', value => { value.target = 'linux-arm64'; });
  mutate('stateful-soak', value => { value.artifact.archive_sha256 = `sha256:${'e'.repeat(64)}`; });
});
