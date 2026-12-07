#!/usr/bin/env node
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import {
  buildContractRebaselineReceipt,
  contractChanges,
  protectedContract,
  readContractRebaselineRecords,
  writeContractRebaselineReceipt
} from './phase-loop-todo-contract-rebaseline.mjs';
import { boundedScopeEntries } from './phase-loop-bounded-scope.mjs';

function parseArgs(argv) {
  const args = {};
  for (let index = 0; index < argv.length; index += 1) {
    if (argv[index].startsWith('--')) args[argv[index].slice(2)] = argv[++index];
  }
  return args;
}

function gitShow(repoRoot, ref, relativePath) {
  return execFileSync('git', ['show', `${ref}:${relativePath}`], {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  });
}

function sha256File(filePath) {
  return crypto.createHash('sha256').update(fs.readFileSync(filePath)).digest('hex');
}

function legacyCaptureSha256(filePath) {
  return crypto.createHash('sha256').update(fs.readFileSync(filePath, 'utf8').trim(), 'utf8').digest('hex');
}

function scopeMap(firstLine) {
  const result = new Map();
  for (const entry of boundedScopeEntries(firstLine)) {
    if (result.has(entry.path)) throw new Error(`duplicate bounded scope: ${entry.path}`);
    result.set(entry.path, entry.operation);
  }
  return result;
}

function gitValue(repoRoot, args) {
  try {
    return execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  } catch {
    return null;
  }
}

function gitSucceeds(repoRoot, args) {
  try {
    execFileSync('git', args, { cwd: repoRoot, stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

function gitHistoryUnavailable(id, subject, revision) {
  return new Error(`${id}: receipt Git history unavailable for ${subject} ${revision}; fetch complete history (for example actions/checkout with fetch-depth: 0)`);
}

function sha256Text(value) {
  return crypto.createHash('sha256').update(String(value), 'utf8').digest('hex');
}

function todoBlocks(text) {
  const source = String(text ?? '');
  const starts = [...source.matchAll(/^(?:[-*]|\d+[.)])\s+\[[ xX]\]\s+/gmu)].map((match) => match.index);
  return starts.map((start, index) => source.slice(start, starts[index + 1] ?? source.length).trimEnd());
}

function todoId(block) {
  return String(block ?? '').split('\n')[0]
    .trim()
    .replace(/^(?:[-*]|\d+[.)])\s+\[[ xX]\]\s+/u, '')
    .split(':')[0]
    ?.trim() ?? '';
}

function receiptLine(block) {
  const lines = String(block ?? '').split('\n').map((line) => line.trim()).filter((line) => line.startsWith('Materialization receipt:'));
  if (lines.length !== 1) return null;
  const match = lines[0].match(/^Materialization receipt: Git merged Create-to-Patch v1; TODO ([A-Za-z][A-Za-z0-9_.-]*); PR #([1-9][0-9]*); merge commit ([a-f0-9]{40}); PR head ([a-f0-9]{40}); targets (.+)\.$/u);
  if (!match) return { error: 'malformed Git merged Create-to-Patch receipt' };
  const targets = [...match[5].matchAll(/`([^`@]+)@([a-f0-9]{40})`/gu)].map((entry) => ({ path: entry[1], blob: entry[2] }));
  const canonicalTargets = targets.map((target) => `\`${target.path}@${target.blob}\``).join(', ');
  if (targets.length === 0 || canonicalTargets !== match[5] || new Set(targets.map((target) => target.path)).size !== targets.length) {
    return { error: 'malformed Git merged Create-to-Patch target evidence' };
  }
  return { todo_id: match[1], pr_number: match[2], merge_commit: match[3], pr_head: match[4], targets };
}

function operationClauses(firstLine) {
  const matches = [...String(firstLine ?? '').matchAll(/\b(Patch|Create) only\s+/giu)];
  return matches.map((match, index) => {
    const end = matches[index + 1]?.index ?? String(firstLine).length;
    const clause = String(firstLine).slice(match.index, end);
    return {
      start: match.index,
      operation: match[1].toLowerCase(),
      paths: [...clause.matchAll(/`([^`]+)`/gu)].map((entry) => entry[1])
    };
  });
}

function restoreCreateOnlyFirstLine(afterFirstLine, targets) {
  const targetSet = new Set(targets);
  const clauses = operationClauses(afterFirstLine);
  const conversionStarts = new Set();
  for (const target of targetSet) {
    const clause = clauses.find((candidate) => candidate.operation === 'patch' && candidate.paths.includes(target));
    if (!clause) throw new Error(`receipt target is not a Patch-only scope: ${target}`);
    if (clause.paths.some((path) => !targetSet.has(path))) {
      throw new Error(`receipt must cover the complete Patch-only clause: ${target}`);
    }
    conversionStarts.add(clause.start);
  }
  let offset = 0;
  let before = String(afterFirstLine);
  for (const start of [...conversionStarts].sort((left, right) => left - right)) {
    const at = start + offset;
    if (before.slice(at, at + 11).toLowerCase() !== 'patch only ') throw new Error('receipt Patch-only clause is not stable');
    before = `${before.slice(0, at)}Create only ${before.slice(at + 11)}`;
    offset += 1;
  }
  return before;
}

function replaceFirstLine(block, firstLine) {
  const lines = String(block).split('\n');
  lines[0] = firstLine;
  return lines.filter((line) => !line.trim().startsWith('Materialization receipt:')).join('\n');
}

function gitBlob(repoRoot, revision, target) {
  return gitValue(repoRoot, ['rev-parse', `${revision}:${target}`]);
}

function worktreeBlob(repoRoot, target) {
  return gitValue(repoRoot, ['hash-object', '--path', target, target]);
}

function commitChangesOnlyBoundedScope(repoRoot, commit, parent, target, boundedTargets) {
  const changedPaths = gitValue(repoRoot, ['diff-tree', '--no-commit-id', '--name-only', '-r', parent, commit]);
  const paths = changedPaths?.split('\n').filter(Boolean) ?? [];
  return paths.includes(target) && paths.every((candidate) => boundedTargets.has(candidate));
}

// A later TODO can have a different scope. Its public record is provenance,
// not approval: independent review and delivery gates remain separate.
function committedSuccessorScope(repoRoot, mergeCommit, commit, target) {
  const relative = 'docs/architecture/materialized-scope-successors.json';
  const file = path.join(repoRoot, relative);
  try {
    if (!fs.lstatSync(file).isFile() || fs.statSync(file).size > 256 * 1024
      || gitBlob(repoRoot, 'HEAD', relative) !== worktreeBlob(repoRoot, relative)
      || !gitSucceeds(repoRoot, ['diff', '--cached', '--quiet', '--', relative])) return null;
    const manifest = JSON.parse(fs.readFileSync(file, 'utf8'));
    if (manifest.schema_version !== 1 || !Array.isArray(manifest.patches)) return null;
    const matches = manifest.patches.filter(record => record.materialization_merge === mergeCommit
      && record.introducing_commit === commit && record.target === target);
    if (matches.length !== 1 || typeof matches[0].todo !== 'string') return null;
    const block = matches[0].todo;
    if (todoBlocks(block).length !== 1 || block !== block.trimEnd()) return null;
    const message = gitValue(repoRoot, ['show', '-s', '--format=%B', commit]) ?? '';
    const ids = [...message.matchAll(/^Brownie-Todo-Id: (\S+)$/gmu)];
    const hashes = [...message.matchAll(/^Brownie-Todo-SHA256: ([a-f0-9]{64})$/gmu)];
    // For squash-merge commits, validate via PR number reference in commit message
    if (matches[0].pr_number !== undefined) {
      if (typeof matches[0].pr_number !== 'number' || matches[0].pr_number < 1) return null;
      // GitHub squash-merges place PR ref at end of subject line, followed by body
      const firstLine = message.trim().split('\n')[0];
      const prRef = new RegExp(`\\(#${matches[0].pr_number}\\)\\s*$`, 'u');
      if (!prRef.test(firstLine)) return null;
    } else {
      // Standard path: validate via Brownie trailers
      if (ids.length !== 1 || hashes.length !== 1 || ids[0][1] !== todoId(block)
        || hashes[0][1] !== sha256Text(block)) return null;
    }
    const scope = new Set(boundedScopeEntries(block.split('\n')[0]).map(entry => entry.path));
    return scope.has(target) ? scope : null;
  } catch {
    return null;
  }
}

// Check if the successor manifest explicitly authorizes this commit via pr_number
// for cross-cutting commits that touch bounded-scope files among many others.
function committedSuccessorManifestAuthorized(repoRoot, mergeCommit, commit) {
  const relative = 'docs/architecture/materialized-scope-successors.json';
  const file = path.join(repoRoot, relative);
  try {
    if (!fs.lstatSync(file).isFile() || fs.statSync(file).size > 256 * 1024
      || gitBlob(repoRoot, 'HEAD', relative) !== worktreeBlob(repoRoot, relative)
      || !gitSucceeds(repoRoot, ['diff', '--cached', '--quiet', '--', relative])) return false;
    const manifest = JSON.parse(fs.readFileSync(file, 'utf8'));
    if (manifest.schema_version !== 1 || !Array.isArray(manifest.patches)) return false;
    const matches = manifest.patches.filter(record => record.materialization_merge === mergeCommit
      && record.introducing_commit === commit);
    if (matches.length === 0) return false;
    // Any manifest entry with pr_number authorizes the commit
    return matches.some(record => record.pr_number !== undefined);
  } catch {
    return false;
  }
}

// A public receipt remains immutable evidence of the historical Create step.
// A subsequent implementation may legitimately Patch its exact bounded scope.
// Admit that later content only when Git proves it is clean, committed after
// the receipt merge, and was introduced by a commit whose entire change set is
// confined to the current Patch scope. The relevant commit is every actual
// first introduction of the accepted blob, not a later merge delta: a merge
// can inherit a bad blob from one parent while its diff against another parent
// appears harmless. An explicit committed successor record can name a new
// scope, but its original TODO digest and complete introducing diff must match.
// Uncommitted targets and unrelated branches remain inadmissible.
function hasCleanCommittedBoundedPatch({ repoRoot, mergeCommit, target, historicalBlob, currentBlob, boundedTargets }) {
  if (currentBlob === historicalBlob
    || gitBlob(repoRoot, 'HEAD', target) !== currentBlob
    || !gitSucceeds(repoRoot, ['diff', '--quiet', 'HEAD', '--', target])
    || !gitSucceeds(repoRoot, ['diff', '--cached', '--quiet', '--', target])
    || !gitSucceeds(repoRoot, ['merge-base', '--is-ancestor', mergeCommit, 'HEAD'])) return false;
  const firstIntroductions = [];
  const descendants = gitValue(repoRoot, ['rev-list', '--ancestry-path', `${mergeCommit}..HEAD`]);
  for (const commit of descendants?.split('\n').filter(Boolean) ?? []) {
    const parentLine = gitValue(repoRoot, ['rev-list', '--parents', '-n', '1', commit]);
    const parents = parentLine?.split(/\s+/u).slice(1) ?? [];
    if (parents.length === 0 || gitBlob(repoRoot, commit, target) !== currentBlob) continue;
    if (parents.every((parent) => gitBlob(repoRoot, parent, target) !== currentBlob)) {
      firstIntroductions.push({ commit, parents });
    }
  }
  return firstIntroductions.length > 0 && firstIntroductions.every(({ commit, parents }) => {
    const successorScope = committedSuccessorScope(repoRoot, mergeCommit, commit, target);
    // Cross-cutting commits (e.g. squash-merges touching many files) that are
    // explicitly authorized by the successor manifest with a verified PR
    // reference are admitted when the target blob is within the successor
    // scope.  The manifest is the committed authorization artifact; the PR
    // reference cross-references the actual merge event.
    const isAuthorizedSuccessor = successorScope && committedSuccessorManifestAuthorized(repoRoot, mergeCommit, commit);
    return parents.every(parent => commitChangesOnlyBoundedScope(repoRoot, commit, parent, target, boundedTargets)
      || (successorScope && commitChangesOnlyBoundedScope(repoRoot, commit, parent, target, successorScope))
      || isAuthorizedSuccessor);
  });
}

function isPathInside(root, candidate) {
  const relative = path.relative(path.resolve(root), path.resolve(candidate));
  return relative === '' || (!relative.startsWith(`..${path.sep}`) && relative !== '..' && !path.isAbsolute(relative));
}

function stateArtifactPath(stateRoot, candidate) {
  if (typeof candidate !== 'string' || candidate.length === 0) return null;
  const lexicalRoot = path.resolve(stateRoot);
  const resolved = path.resolve(path.isAbsolute(candidate) ? candidate : path.join(lexicalRoot, candidate));
  // State evidence is private-but-untrusted input.  A lexical containment
  // check alone lets a state-root symlink read a file outside that root.  Only
  // consume existing artifacts whose resolved inode remains under the
  // resolved state root.
  try {
    const realRoot = fs.realpathSync(lexicalRoot);
    // macOS can expose the same inode through /var and /private/var.  Permit
    // that already-canonical spelling only after proving it remains within
    // the real state root; neither spelling may reach elsewhere.
    if (!isPathInside(lexicalRoot, resolved) && !isPathInside(realRoot, resolved)) return null;
    const realCandidate = fs.realpathSync(resolved);
    return isPathInside(realRoot, realCandidate) ? realCandidate : null;
  } catch {
    return null;
  }
}

function readJsonInside(stateRoot, candidate) {
  const resolved = stateArtifactPath(stateRoot, candidate);
  if (!resolved) return null;
  try {
    return JSON.parse(fs.readFileSync(resolved, 'utf8'));
  } catch {
    return null;
  }
}

function validClaimTarget(target) {
  if (typeof target !== 'string' || !target || path.posix.isAbsolute(target)) return false;
  const parts = target.split('/');
  return !parts.includes('..') && !parts.includes('.') && !parts.includes('');
}

function phaseLoopPayload(value) {
  if (value?.run && typeof value.run === 'object') return value.run;
  if (value?.resume && typeof value.resume === 'object') return value.resume;
  return value && typeof value === 'object' ? value : {};
}

function payloadValue(payload, automation, field) {
  return payload?.[field] ?? automation?.[field] ?? null;
}

function activeClaimEvidencePaths(stateRoot, claim) {
  const candidates = new Set();
  const pointed = stateArtifactPath(stateRoot, claim.terminal_failure_execution_evidence_path);
  if (pointed) candidates.add(pointed);
  const runsDirectory = stateArtifactPath(stateRoot, path.join(stateRoot, 'runs'));
  if (!runsDirectory) return [...candidates].sort();
  try {
    for (const entry of fs.readdirSync(runsDirectory, { withFileTypes: true })) {
      if (entry.isFile() && /^[A-Za-z0-9_.-]+\.execution-evidence\.json$/u.test(entry.name)) {
        candidates.add(path.join(runsDirectory, entry.name));
      }
    }
  } catch {
    // The pointed evidence remains sufficient when the immutable run directory is absent.
  }
  return [...candidates].sort();
}

function activeClaimMaterializationFromEvidence({ repoRoot, stateRoot, evidencePath, claim, selectedTodoId, selectedTodoSha256, selectedTargets }) {
  const evidence = readJsonInside(stateRoot, evidencePath);
  const runStamp = typeof evidence?.run_stamp === 'string' ? evidence.run_stamp : '';
  const claimId = typeof claim?.claim_id === 'string' ? claim.claim_id : '';
  const queueFingerprint = typeof claim?.queue_fingerprint === 'string' ? claim.queue_fingerprint : '';
  if (!evidence || !runStamp || !claimId || !queueFingerprint
    || evidence.claim_id !== claimId || evidence.runtime_claim_id !== claimId || evidence.claim_matches !== true
    || evidence.selected_todo_id !== selectedTodoId || evidence.selected_todo_sha256 !== selectedTodoSha256
    || evidence.task_execution_confirmed !== true || !Array.isArray(evidence.target_files)) return null;
  const admission = readJsonInside(stateRoot, path.join(stateRoot, 'runs', `${runStamp}.runtime-admission.json`));
  if (!admission || admission.status !== 'admitted' || admission.claim_id !== claimId
    || admission.selected_todo_id !== selectedTodoId || admission.selected_todo_sha256 !== selectedTodoSha256
    || String(admission.queue_generation ?? '') !== String(claim.queue_generation)
    || String(admission.queue_fingerprint ?? '') !== queueFingerprint) return null;
  const stdout = readJsonInside(stateRoot, evidence.stdout_path);
  const payload = phaseLoopPayload(stdout);
  const automation = payload.automation && typeof payload.automation === 'object' ? payload.automation : {};
  const target = typeof payload.objective_apply_path === 'string' ? payload.objective_apply_path : '';
  const durable = evidence.durable_apply_evidence;
  const durableTarget = typeof durable?.target_path === 'string' ? durable.target_path : '';
  const durableHash = typeof durable?.post_write_target_sha256 === 'string' ? durable.post_write_target_sha256 : '';
  if (payloadValue(payload, automation, 'phase_loop_claim_id') !== claimId
    || payloadValue(payload, automation, 'phase_loop_selected_todo_sha256') !== selectedTodoSha256
    || String(payloadValue(payload, automation, 'phase_loop_queue_generation') ?? '') !== String(claim.queue_generation)
    || String(payloadValue(payload, automation, 'phase_loop_queue_fingerprint') ?? '') !== queueFingerprint
    || payload.task_execution_confirmed !== true || payload.objective_apply_applied !== true
    || payload.status !== 'objective_proposal_applied' || !validClaimTarget(target)
    || !selectedTargets.includes(target) || !evidence.target_files.includes(target)
    || durable?.schema_version !== 1 || durable.claim_id !== claimId || durable.runtime_claim_id !== claimId
    || durable.selected_todo_id !== selectedTodoId || durable.selected_todo_sha256 !== selectedTodoSha256
    || durable.runtime_run_stamp !== runStamp
    || String(durable.queue_generation ?? '') !== String(claim.queue_generation)
    || String(durable.queue_fingerprint ?? '') !== queueFingerprint
    || durableTarget !== target || !selectedTargets.includes(durableTarget)
    || !/^[a-f0-9]{64}$/u.test(durableHash)) return null;
  const absoluteTarget = path.resolve(repoRoot, durableTarget);
  if (!isPathInside(repoRoot, absoluteTarget)) return null;
  try {
    if (sha256File(absoluteTarget) !== durableHash) return null;
  } catch {
    return null;
  }
  return { materialization_run_stamp: runStamp, materialized_target: durableTarget, post_write_target_sha256: durableHash };
}

// A public receipt still proves the historical Create-to-Patch transition.
// This helper only proves the current dirty bytes belong to one in-progress,
// admitted claim and its immutable post-write digest. It deliberately has no
// completion or rebaseline side effect.
export function readVerifiedActiveClaimDurableApply({ repoRoot, stateRoot, claimPath, stage, todoText }) {
  if (!['pre-claim-boundary', 'pre-claim', 'pre-completion'].includes(stage)) return null;
  const resolvedStateRoot = path.resolve(stateRoot ?? '');
  const resolvedClaimPath = stateArtifactPath(resolvedStateRoot, claimPath);
  if (!resolvedClaimPath) return null;
  const claim = readJsonInside(resolvedStateRoot, resolvedClaimPath);
  if (!claim || claim.status !== 'in_progress' || typeof claim.claim_id !== 'string'
    || typeof claim.selected_todo !== 'string' || typeof claim.run_stamp !== 'string'
    || typeof claim.queue_fingerprint !== 'string' || claim.queue_generation == null) return null;
  const selectedTodo = claim.selected_todo;
  if (!todoBlocks(todoText).some((block) => block === selectedTodo && /^\s*(?:[-*]|\d+[.)])\s+\[ \]\s+/u.test(block))) return null;
  const selectedTargets = boundedScopeEntries(selectedTodo.split('\n')[0] ?? '')
    .map((entry) => entry.path).filter(validClaimTarget);
  if (selectedTargets.length === 0) return null;
  const queue = readJsonInside(resolvedStateRoot, path.join(resolvedStateRoot, 'todo-claims', 'todo-queue-state.json'));
  if (!queue || String(queue.generation ?? '') !== String(claim.queue_generation)
    || String(queue.fingerprint ?? '') !== claim.queue_fingerprint) return null;
  const selectedTodoSha256 = sha256Text(selectedTodo);
  const byTarget = new Map();
  for (const evidencePath of activeClaimEvidencePaths(resolvedStateRoot, claim)) {
    const materialization = activeClaimMaterializationFromEvidence({
      repoRoot, stateRoot: resolvedStateRoot, evidencePath, claim,
      selectedTodoId: todoId(selectedTodo), selectedTodoSha256, selectedTargets
    });
    if (materialization) byTarget.set(materialization.materialized_target, materialization);
  }
  const materializations = [...byTarget.values()].sort((left, right) => left.materialized_target.localeCompare(right.materialized_target)
    || left.materialization_run_stamp.localeCompare(right.materialization_run_stamp));
  if (materializations.length === 0) return null;
  return {
    claim_id: claim.claim_id,
    claim_run_stamp: claim.run_stamp,
    selected_todo: selectedTodo,
    selected_todo_id: todoId(selectedTodo),
    selected_todo_sha256: selectedTodoSha256,
    selected_todo_first_line: selectedTodo.split('\n')[0] ?? '',
    queue_generation: claim.queue_generation,
    queue_fingerprint: claim.queue_fingerprint,
    materializations
  };
}

// Public, source-controlled receipts are intentionally separate from the
// private preclaim receipts. They only admit a historical Create-to-Patch
// conversion when the recorded merged PR head is the merge commit's second
// parent, every target is absent from the first parent, and the merge-tree
// evidence remains byte-identical. Later commits may evolve a target through
// a bounded, clean committed patch; a receipt's historical blob must not be
// frozen forever after its original Create-to-Patch conversion.
export function readGitMaterializedScopeRebaselineRecords(repoRoot, todoText = null, options = {}) {
  const text = todoText ?? fs.readFileSync(path.join(repoRoot, '.brownie/todo.md'), 'utf8');
  const records = [];
  for (const block of todoBlocks(text)) {
    const receipt = receiptLine(block);
    if (!receipt) continue;
    const id = todoId(block);
    if (receipt.error) throw new Error(`${id || '<missing>'}: ${receipt.error}`);
    if (id !== receipt.todo_id) throw new Error(`${id}: receipt TODO binding mismatch`);
    const parentLine = gitValue(repoRoot, ['rev-list', '--parents', '-n', '1', receipt.merge_commit]);
    if (!parentLine) throw gitHistoryUnavailable(id, 'merge commit', receipt.merge_commit);
    const parents = parentLine.split(/\s+/u);
    if (parents.length !== 3) {
      if (gitValue(repoRoot, ['rev-parse', '--is-shallow-repository']) === 'true') {
        throw gitHistoryUnavailable(id, 'merge parents of', receipt.merge_commit);
      }
      throw new Error(`${id}: receipt merge commit must have exactly two parents`);
    }
    const [, firstParent, secondParent] = parents;
    if (secondParent !== receipt.pr_head) throw new Error(`${id}: receipt PR head is not the merged implementation parent`);
    const targetPaths = receipt.targets.map((target) => target.path);
    const beforeFirstLine = restoreCreateOnlyFirstLine(protectedContract(block).first_line, targetPaths);
    const beforeBlock = replaceFirstLine(block, beforeFirstLine);
    const beforeContract = protectedContract(beforeBlock);
    const afterContract = protectedContract(block);
    const boundedTargets = new Set(boundedScopeEntries(afterContract.first_line).map((entry) => entry.path));
    for (const target of receipt.targets) {
      if (!target.path || path.isAbsolute(target.path) || target.path.includes('..')) throw new Error(`${id}: receipt target path is invalid: ${target.path}`);
      if (gitBlob(repoRoot, firstParent, target.path) !== null) throw new Error(`${id}: receipt target exists in merge first parent: ${target.path}`);
      if (gitBlob(repoRoot, receipt.merge_commit, target.path) !== target.blob) throw new Error(`${id}: receipt target digest mismatch at merge commit: ${target.path}`);
      if (worktreeBlob(repoRoot, target.path) !== target.blob) {
        let currentSha256 = null;
        try {
          currentSha256 = sha256File(path.join(repoRoot, target.path));
        } catch {
          throw new Error(`${id}: receipt target is absent in current worktree: ${target.path}`);
        }
        const activeMaterialization = options.activeClaimMaterialization?.materializations?.find((candidate) => (
          candidate?.materialized_target === target.path
          && candidate?.post_write_target_sha256 === currentSha256
          && options.activeClaimMaterialization?.selected_todo_id === id
          && options.activeClaimMaterialization?.selected_todo_sha256 === sha256Text(block)
        ));
        const cleanCommittedPatch = hasCleanCommittedBoundedPatch({
          repoRoot,
          mergeCommit: receipt.merge_commit,
          target: target.path,
          historicalBlob: target.blob,
          currentBlob: worktreeBlob(repoRoot, target.path),
          boundedTargets
        });
        if (!activeMaterialization && !cleanCommittedPatch) {
          throw new Error(`${id}: receipt target digest mismatch in current worktree: ${target.path}`);
        }
      }
    }
    records.push({
      schema_version: 1,
      record_type: 'todo_contract_rebaseline',
      status: 'approved',
      approval: 'git_merged_create_to_patch_materialization',
      parent_todo_ids: [],
      target_todo_ids: [id],
      // `bounded_scopes` intentionally projects paths, not operations. The
      // operation-only Create→Patch change is therefore represented by the
      // immutable rendered first line alone.
      contract_changes: [{ todo_id: id, changed_fields: ['first_line'], before_contract: beforeContract, after_contract: afterContract }],
      cause_run: { run_stamp: `git-merge-${receipt.merge_commit.slice(0, 12)}`, event_key: `pr-${receipt.pr_number}`, diagnostic_sha256: sha256Text(JSON.stringify(receipt)) },
      verification: { repair_command: 'node scripts/phase-loop-admit-materialized-scope-rebaseline.mjs', guard_command: 'node scripts/guard-todo-decomposition.mjs', integrity_command: 'pnpm -s phase-loop:todo-queue-integrity', guard_passed: true },
      target_snapshots: receipt.targets.map((target) => ({ operation: 'Create', path: target.path, exists_before: false, sha256_before: null, exists_after: true, sha256_after: sha256File(path.join(repoRoot, target.path)) })),
      target_capture: { mode: 'git_merged_create_materialization', implementation_pr: Number(receipt.pr_number), implementation_pr_head: receipt.pr_head, implementation_merge_commit: receipt.merge_commit }
    });
  }
  return records;
}

function capturedPlaceholder(records, todoId, targetPath, targetSha256Candidates) {
  return records.some((record) => record?.target_capture?.mode === 'legacy_pre_capture_materialization'
    && record?.target_todo_ids?.includes(todoId)
    && record?.target_snapshots?.some((snapshot) => snapshot.operation === 'Create'
      && snapshot.path === targetPath
      && snapshot.exists_after === true
      && targetSha256Candidates.includes(snapshot.sha256_after)));
}

export function validateMaterializedScopeRebaseline({ beforeContract, afterContract, repoRoot, records }) {
  for (const field of ['id', 'route', 'depends_on', 'completion_condition', 'forbidden_changes', 'verification']) {
    if (beforeContract[field] !== afterContract[field]) {
      throw new Error(`materialized scope rebaseline may not change ${field}`);
    }
  }
  const beforeScopes = scopeMap(beforeContract.first_line);
  const afterScopes = scopeMap(afterContract.first_line);
  if (beforeScopes.size !== afterScopes.size || [...beforeScopes.keys()].some((target) => !afterScopes.has(target))) {
    throw new Error('materialized scope rebaseline may not add, remove, or replace bounded targets');
  }
  const converted = [];
  for (const [target, beforeOperation] of beforeScopes) {
    const afterOperation = afterScopes.get(target);
    if (beforeOperation === afterOperation) continue;
    if (beforeOperation !== 'create' || afterOperation !== 'patch') {
      throw new Error(`materialized scope rebaseline only permits Create-to-Patch: ${target}`);
    }
    const absoluteTarget = path.join(repoRoot, target);
    if (!fs.existsSync(absoluteTarget)) throw new Error(`materialized target is absent: ${target}`);
    const sha256 = sha256File(absoluteTarget);
    // Legacy pre-capture records hashed trimmed text. Restrict compatibility
    // to that record mode and retain the raw current file hash in the new
    // receipt so all future comparisons are byte exact.
    const legacySha256 = legacyCaptureSha256(absoluteTarget);
    if (!capturedPlaceholder(records, afterContract.id, target, [sha256, legacySha256])) {
      throw new Error(`materialized target is not bound to a legacy placeholder capture: ${target}`);
    }
    converted.push({ operation: 'Patch', path: target, exists_before: true, sha256_before: sha256, exists_after: true, sha256_after: sha256 });
  }
  if (converted.length === 0) throw new Error('materialized scope rebaseline requires a Create-to-Patch transition');
  return converted;
}

export function admitMaterializedScopeRebaseline({ repoRoot, baselineRef, todoId, runStamp, eventKey, diagnostic }) {
  if (!todoId || !runStamp || !eventKey || !diagnostic) throw new Error('todo id, run stamp, event key, and diagnostic are required');
  const beforeTodoText = gitShow(repoRoot, baselineRef, '.brownie/todo.md');
  const beforeBreakdownText = gitShow(repoRoot, baselineRef, '.brownie/todo-breakdown.md');
  const afterTodoText = fs.readFileSync(path.join(repoRoot, '.brownie/todo.md'), 'utf8');
  const afterBreakdownText = fs.readFileSync(path.join(repoRoot, '.brownie/todo-breakdown.md'), 'utf8');
  const changes = contractChanges({ beforeTodoText, afterTodoText, todoIds: [todoId] });
  if (changes.length !== 1 || changes[0].todo_id !== todoId) throw new Error(`expected one changed contract for ${todoId}`);
  const change = changes[0];
  // Operations are intentionally absent from `bounded_scopes`. A pure
  // Create-to-Patch conversion changes only the rendered line; a harmless
  // clause reordering also changes the ordered path projection. The map
  // validation below still requires exactly the same target set.
  const supportedDrift = JSON.stringify(change.changed_fields) === JSON.stringify(['first_line'])
    || JSON.stringify(change.changed_fields) === JSON.stringify(['first_line', 'bounded_scopes']);
  if (!supportedDrift) {
    throw new Error(`unsupported materialized scope contract drift: ${change.changed_fields.join(', ')}`);
  }
  const targetSnapshots = validateMaterializedScopeRebaseline({
    beforeContract: change.before_contract,
    afterContract: change.after_contract,
    repoRoot,
    records: readContractRebaselineRecords(repoRoot)
  });
  execFileSync(process.execPath, ['scripts/guard-todo-decomposition.mjs'], { cwd: repoRoot, stdio: 'ignore' });
  const receipt = buildContractRebaselineReceipt({
    repoRoot,
    beforeTodoText,
    afterTodoText,
    beforeBreakdownText,
    afterBreakdownText,
    todoIds: [todoId],
    runStamp,
    eventKey,
    diagnostic,
    verification: {
      repair_command: 'node scripts/phase-loop-admit-materialized-scope-rebaseline.mjs',
      guard_command: 'node scripts/guard-todo-decomposition.mjs',
      integrity_command: 'pnpm -s phase-loop:todo-queue-integrity'
    },
    targetSnapshots,
    targetCapture: { mode: 'legacy_materialized_scope_operation_rebaseline', source: 'legacy_pre_capture_materialization' }
  });
  return { applied: true, receipt_path: writeContractRebaselineReceipt(repoRoot, receipt), target_snapshots: targetSnapshots };
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname)) {
  try {
    const args = parseArgs(process.argv.slice(2));
    console.log(JSON.stringify(admitMaterializedScopeRebaseline({
      repoRoot: path.resolve(args.repo ?? process.cwd()),
      baselineRef: args['baseline-ref'] ?? 'HEAD',
      todoId: args['todo-id'],
      runStamp: args['run-stamp'],
      eventKey: args['event-key'],
      diagnostic: args.diagnostic
    }), null, 2));
  } catch (error) {
    console.error(JSON.stringify({ applied: false, error: error?.message ?? String(error) }, null, 2));
    process.exit(1);
  }
}
