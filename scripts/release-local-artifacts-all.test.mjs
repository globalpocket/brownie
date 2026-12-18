import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

import { isSourceStateClean, localArtifactOutDir, localArtifactOutRoot } from './release-local-artifacts-all.mjs';

function createSourceStateFixture() {
  const repoRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-source-state-test-'));
  const git = (args) => {
    const result = spawnSync('git', args, { cwd: repoRoot, encoding: 'utf8' });
    assert.equal(result.status, 0, `git ${args.join(' ')} failed: ${result.stderr}`);
  };
  git(['init', '--quiet']);
  fs.mkdirSync(path.join(repoRoot, '.brownie', 'release-evidence'), { recursive: true });
  fs.writeFileSync(path.join(repoRoot, 'tracked-source.txt'), 'before\n');
  fs.writeFileSync(
    path.join(repoRoot, '.brownie', 'release-evidence', 'dependency-security-license-audit.json'),
    '{"generated_at":"before"}\n'
  );
  git(['add', '.']);
  git(['-c', 'user.name=Brownie Test', '-c', 'user.email=brownie-test@example.invalid', 'commit', '--quiet', '-m', 'fixture']);
  return repoRoot;
}

test('generated release evidence rewrites do not make the source state dirty', () => {
  const repoRoot = createSourceStateFixture();
  try {
    // The shipping gate regenerates tracked evidence before this check runs.
    fs.writeFileSync(
      path.join(repoRoot, '.brownie', 'release-evidence', 'dependency-security-license-audit.json'),
      '{"generated_at":"after"}\n'
    );
    const state = isSourceStateClean(repoRoot);
    assert.equal(state.clean, true);
    assert.equal(state.source_state, 'clean');
  } finally {
    fs.rmSync(repoRoot, { recursive: true, force: true });
  }
});

test('tracked source changes still make the source state dirty', () => {
  const repoRoot = createSourceStateFixture();
  try {
    fs.writeFileSync(path.join(repoRoot, 'tracked-source.txt'), 'after\n');
    const state = isSourceStateClean(repoRoot);
    assert.equal(state.clean, false);
    assert.equal(state.source_state, 'dirty');
  } finally {
    fs.rmSync(repoRoot, { recursive: true, force: true });
  }
});

test('local artifact out dir defaults to the canonical release evidence tree', () => {
  assert.equal(localArtifactOutRoot({}), '.brownie/release-evidence/artifacts');
  assert.equal(localArtifactOutDir({ id: 'linux-x64' }, {}), '.brownie/release-evidence/artifacts/linux-x64');
});

test('local artifact out dir honors the scratch out root override', () => {
  assert.equal(
    localArtifactOutRoot({ BROWNIE_RELEASE_LOCAL_ARTIFACT_OUT_ROOT: ' .brownie/release-evidence/local-artifact-scratch/ ' }),
    '.brownie/release-evidence/local-artifact-scratch'
  );
  assert.equal(
    localArtifactOutDir({ id: 'linux-x64' }, { BROWNIE_RELEASE_LOCAL_ARTIFACT_OUT_ROOT: '.brownie/release-evidence/local-artifact-scratch' }),
    '.brownie/release-evidence/local-artifact-scratch/linux-x64'
  );
});

test('local artifact out root rejects an override that resolves to an empty path', () => {
  assert.throws(() => localArtifactOutRoot({ BROWNIE_RELEASE_LOCAL_ARTIFACT_OUT_ROOT: '///' }), /non-empty repository-relative path/);
});

test('source changes alongside evidence rewrites still fail closed', () => {
  const repoRoot = createSourceStateFixture();
  try {
    fs.writeFileSync(
      path.join(repoRoot, '.brownie', 'release-evidence', 'dependency-security-license-audit.json'),
      '{"generated_at":"after"}\n'
    );
    fs.writeFileSync(path.join(repoRoot, 'tracked-source.txt'), 'after\n');
    const state = isSourceStateClean(repoRoot);
    assert.equal(state.clean, false);
    assert.equal(state.source_state, 'dirty');
  } finally {
    fs.rmSync(repoRoot, { recursive: true, force: true });
  }
});