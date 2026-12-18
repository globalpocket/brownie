import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import {
  runOwnerGovernanceEvidenceGuard,
  validateOwnerGovernanceContract
} from './guard-owner-governance-evidence.mjs';

const requiredSections = [
  'branch_protection',
  'required_status_checks',
  'protected_tag_policy',
  'remote_ci_workflow_provenance',
  'signature_or_integrity_authority',
  'independent_reviews',
  'oss_license_publish_posture'
];
const fixtureRepository = 'example-org/evidence-fixture';
const implementationActor = 'implementation-bot';
const reviewActor = 'independent-reviewer';
const fixtureDeploymentResult = {
  ok: true,
  deployment: {
    repository: fixtureRepository,
    roles: {
      implementation: { github_login: implementationActor },
      review: { github_login: reviewActor }
    }
  }
};

const commitSha = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const requiredReviewIds = [
  'release_workflow',
  'permission_model',
  'ledger_contract',
  'mode_pack_trust_boundary',
  'signing_provenance',
  'release_ready_judgment'
];

function section(status = 'owner_decision_waiting', extra = {}) {
  return {
    status,
    release_blocking: true,
    ...extra
  };
}

function validContract(overrides = {}) {
  return {
    phase: 'RRP-8.7',
    runtime_release_ready: false,
    local_release_gate: {
      commands: [
        'pnpm --workspace-root release:integrity-verify',
        'pnpm --workspace-root release:owner-governance-evidence',
        'pnpm --workspace-root guard:owner-governance-evidence',
        'pnpm --workspace-root guard:owner-governance-evidence:test'
      ].map((command) => ({ command }))
    },
    owner_governance_evidence: {
      contract_id: 'brownie-owner-governance-evidence-v1',
      default_path: '.brownie/release-evidence/owner-governance-evidence.json',
      required_sections: requiredSections
    },
    ...overrides
  };
}

test('owner-governance contract guard accepts runtime_release_ready=false (incomplete state)', async (t) => {
  const errors = validateOwnerGovernanceContract(validContract({ runtime_release_ready: false }));
  assert.deepEqual(errors, []);
});

test('owner-governance contract guard accepts runtime_release_ready=true when all conditions are satisfied', async (t) => {
  const contract = validContract({
    runtime_release_ready: true,
    release_ready_conditions: [
      { id: 'security_dependency_secret_scans', status: 'satisfied' },
      { id: 'sbom_generated', status: 'satisfied' },
      { id: 'checksums_generated', status: 'satisfied' }
    ]
  });
  const errors = validateOwnerGovernanceContract(contract);
  assert.deepEqual(errors, []);
});

test('owner-governance contract guard rejects runtime_release_ready=true when conditions are unsatisfied', async (t) => {
  const contract = validContract({
    runtime_release_ready: true,
    release_ready_conditions: [
      { id: 'security_dependency_secret_scans', status: 'satisfied' },
      { id: 'sbom_generated', status: 'blocked' },
      { id: 'checksums_generated', status: 'not_evaluated' }
    ]
  });
  const errors = validateOwnerGovernanceContract(contract);
  assert.ok(errors.some((error) => error.includes('requires all release_ready_conditions satisfied')));
  assert.ok(errors.some((error) => error.includes('sbom_generated')));
  assert.ok(errors.some((error) => error.includes('checksums_generated')));
});

test('owner-governance contract guard rejects non-boolean runtime_release_ready', async (t) => {
  const errors = validateOwnerGovernanceContract(validContract({ runtime_release_ready: 'false' }));
  assert.ok(errors.some((error) => error.includes('runtime_release_ready must be a boolean')));
});

test('guard-owner-governance-evidence reproducibility slice validates required sections', async (t) => {
  const evidence = validEvidence();
  assert.ok(evidence);
  for (const sectionName of requiredSections) {
    assert.ok(evidence.sections[sectionName], `Missing required section: ${sectionName}`);
  }
});

function validEvidence(overrides = {}) {
  const sections = {
    branch_protection: section('satisfied'),
    required_status_checks: section('satisfied'),
    protected_tag_policy: section('satisfied', {
      protected_tag_ruleset_count: 1
    }),
    remote_ci_workflow_provenance: section('local_missing_remote_ci_provenance'),
    signature_or_integrity_authority: section('owner_decision_waiting', {
      owner_decision: {
        path: 'docs/architecture/owner-integrity-authority-decision.json',
        exists: false,
        sha256: null
      },
      local_integrity_verification: {
        path: '.brownie/release-evidence/integrity-verification.json',
        exists: false,
        sha256: null
      }
    }),
    independent_reviews: section('not_completed', {
      owner_evidence: {
        path: 'docs/architecture/owner-independent-review-evidence.json',
        exists: false,
        sha256: null
      },
      required_review_ids: [
        ...requiredReviewIds
      ],
      approved_review_count: 0,
      missing_review_ids: [
        ...requiredReviewIds
      ],
      github_review_provenance: []
    }),
    oss_license_publish_posture: section('owner_decision_waiting', {
      owner_decision: {
        path: 'docs/architecture/owner-oss-publication-decision.json',
        exists: false,
        sha256: null
      },
      license_file_present: false
    })
  };
  return {
    schema_version: 1,
    evidence_id: 'brownie-owner-governance-evidence-v1',
    repository: fixtureRepository,
    source_commit: commitSha,
    release_ready: false,
    runtime_release_ready: false,
    required_sections: requiredSections,
    sections,
    fail_closed_reasons: [
      'remote_ci_workflow_provenance:local_missing_remote_ci_provenance',
      'signature_or_integrity_authority:owner_decision_waiting',
      'independent_reviews:not_completed',
      'oss_license_publish_posture:owner_decision_waiting'
    ],
    ...overrides
  };
}

function githubReviewProvenance(requiredReviewId, overrides = {}) {
  return {
    required_review_id: requiredReviewId,
    pull_request_number: 413,
    pull_request_author: implementationActor,
    review_id: `PRR_${requiredReviewId}`,
    reviewer: reviewActor,
    state: 'APPROVED',
    commit_sha: commitSha,
    submitted_at: '2026-09-08T17:19:58Z',
    ...overrides
  };
}

function validate(evidence = validEvidence(), contract = validContract()) {
  const repoRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-owner-governance-'));
  return runOwnerGovernanceEvidenceGuard({
    repoRoot,
    contract,
    evidence,
    deploymentResult: fixtureDeploymentResult,
    validateOperationalDocuments: false
  }).errors;
}

function readyEvidence(overrides = {}) {
  return validEvidence({
    release_ready: true,
    runtime_release_ready: true,
    fail_closed_reasons: [],
    sections: {
      branch_protection: section('satisfied'),
      required_status_checks: section('satisfied'),
      protected_tag_policy: section('satisfied', {
        protected_tag_ruleset_count: 1
      }),
      remote_ci_workflow_provenance: section('satisfied'),
      signature_or_integrity_authority: section('satisfied', {
        owner_decision: {
          path: 'docs/architecture/owner-integrity-authority-decision.json',
          exists: true,
          sha256: null
        },
        local_integrity_verification: {
          path: '.brownie/release-evidence/integrity-verification.json',
          exists: true,
          sha256: null
        },
        local_checksum_verification_available: true
      }),
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: [
          ...requiredReviewIds
        ],
        approved_review_count: requiredReviewIds.length,
        missing_review_ids: [],
        github_review_provenance: requiredReviewIds.map((reviewId) => githubReviewProvenance(reviewId))
      }),
      oss_license_publish_posture: section('satisfied', {
        owner_decision: {
          path: 'docs/architecture/owner-oss-publication-decision.json',
          exists: true,
          sha256: null
        },
        license_file_present: true
      })
    },
    ...overrides
  });
}

function validateReadyEvidence(overrides = {}) {
  const repoRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-owner-governance-ready-'));
  try {
    fs.mkdirSync(path.join(repoRoot, 'docs/architecture'), { recursive: true });
    fs.writeFileSync(path.join(repoRoot, 'docs/architecture/owner-integrity-authority-decision.json'), '{}\n');
    fs.writeFileSync(path.join(repoRoot, 'docs/architecture/owner-oss-publication-decision.json'), '{}\n');
    fs.mkdirSync(path.join(repoRoot, '.brownie/release-evidence'), { recursive: true });
    fs.writeFileSync(path.join(repoRoot, '.brownie/release-evidence/integrity-verification.json'), '{}\n');
    return runOwnerGovernanceEvidenceGuard({
      repoRoot,
      contract: validContract(),
      evidence: readyEvidence(overrides),
      deploymentResult: fixtureDeploymentResult,
      validateOperationalDocuments: false
    }).errors;
  } finally {
    fs.rmSync(repoRoot, { recursive: true, force: true });
  }
}

test('accepts fail-closed owner governance evidence', () => {
  assert.deepEqual(validate(), []);
});

test('rejects missing owner governance operational documents', () => {
  const repoRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-owner-governance-docs-'));
  const errors = runOwnerGovernanceEvidenceGuard({
    repoRoot,
    contract: validContract(),
    evidence: validEvidence()
  }).errors;
  assert(errors.some((error) => error.includes('CONTRIBUTING.md must exist')));
  assert(errors.some((error) => error.includes('owner-governance-operations.md must exist')));
});

test('accepts fully satisfied owner governance evidence declaring release ready', () => {
  assert.deepEqual(validateReadyEvidence(), []);
});

test('rejects release ready claims that still carry fail-closed reasons', () => {
  const errors = validate(readyEvidence({ fail_closed_reasons: ['independent_reviews:not_completed'] }));
  assert(errors.some((error) => error.includes('declaring release readiness must not carry fail_closed_reasons')));
});

test('rejects non-boolean release readiness flags in owner governance evidence', () => {
  const errors = validate(validEvidence({ release_ready: 'true' }));
  assert(errors.some((error) => error.includes('release_ready must be a boolean')));
  const runtimeErrors = validate(validEvidence({ runtime_release_ready: 'false' }));
  assert(runtimeErrors.some((error) => error.includes('runtime_release_ready must be a boolean')));
});

test('rejects missing fail-closed reasons for incomplete sections', () => {
  const evidence = validEvidence({ fail_closed_reasons: [] });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('fail_closed_reasons must include independent_reviews')));
});

test('rejects contract without owner-governance release gate commands', () => {
  const errors = validate(validEvidence(), validContract({ local_release_gate: { commands: [] } }));
  assert(errors.some((error) => error.includes('release:owner-governance-evidence')));
});

test('rejects satisfied independent review evidence with missing review ids', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: ['release_workflow'],
        approved_review_count: 0,
        missing_review_ids: ['release_workflow'],
        github_review_provenance: []
      })
    }
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('satisfied independent_reviews must have no missing_review_ids')));
});

test('rejects satisfied independent review evidence without GitHub review provenance', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: ['release_workflow'],
        approved_review_count: 1,
        missing_review_ids: [],
        github_review_provenance: []
      })
    }
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('GitHub review provenance for release_workflow')));
});

test('accepts satisfied independent review evidence with concrete GitHub review provenance', () => {
  const provenance = requiredReviewIds.map((reviewId) => githubReviewProvenance(reviewId));
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: [...requiredReviewIds],
        approved_review_count: requiredReviewIds.length,
        missing_review_ids: [],
        github_review_provenance: provenance
      })
    },
    fail_closed_reasons: [
      'remote_ci_workflow_provenance:local_missing_remote_ci_provenance',
      'signature_or_integrity_authority:owner_decision_waiting',
      'oss_license_publish_posture:owner_decision_waiting'
    ]
  });
  assert.deepEqual(validate(evidence), []);
});

test('rejects satisfied independent review evidence that narrows canonical review scopes', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: ['release_workflow'],
        approved_review_count: 1,
        missing_review_ids: [],
        github_review_provenance: [githubReviewProvenance('release_workflow')]
      })
    },
    fail_closed_reasons: [
      'remote_ci_workflow_provenance:local_missing_remote_ci_provenance',
      'signature_or_integrity_authority:owner_decision_waiting',
      'oss_license_publish_posture:owner_decision_waiting'
    ]
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('must exactly match the canonical owner review IDs')));
});

test('rejects GitHub review provenance from the implementation actor', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      independent_reviews: section('satisfied', {
        owner_evidence: {
          path: 'docs/architecture/owner-independent-review-evidence.json',
          exists: false,
          sha256: null
        },
        required_review_ids: ['release_workflow'],
        approved_review_count: 1,
        missing_review_ids: [],
        github_review_provenance: [
          githubReviewProvenance('release_workflow', {
            reviewer: implementationActor,
            pull_request_author: implementationActor
          })
        ]
      })
    },
    fail_closed_reasons: [
      'remote_ci_workflow_provenance:local_missing_remote_ci_provenance',
      'signature_or_integrity_authority:owner_decision_waiting',
      'oss_license_publish_posture:owner_decision_waiting'
    ]
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('reviewer must match the configured review actor')));
  assert(errors.some((error) => error.includes('reviewer must differ from pull_request_author')));
});

test('rejects stale owner governance evidence source commit when validating a file', () => {
  const errors = runOwnerGovernanceEvidenceGuard({
    repoRoot: fs.mkdtempSync(path.join(os.tmpdir(), 'brownie-owner-governance-')),
    contract: validContract(),
    evidence: validEvidence(),
    expectedSourceCommit: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
  }).errors;
  assert(errors.some((error) => error.includes('source_commit must match current HEAD')));
});

test('rejects satisfied protected tag evidence without a ruleset count', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      protected_tag_policy: section('satisfied', {
        protected_tag_ruleset_count: 0
      })
    }
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('satisfied protected_tag_policy must have protected_tag_ruleset_count > 0')));
});

test('rejects satisfied integrity authority without owner-approved evidence files', () => {
  const evidence = validEvidence({
    sections: {
      ...validEvidence().sections,
      signature_or_integrity_authority: section('satisfied', {
        owner_decision: {
          path: 'docs/architecture/owner-integrity-authority-decision.json',
          exists: false,
          sha256: null
        },
        local_integrity_verification: {
          path: '.brownie/release-evidence/integrity-verification.json',
          exists: false,
          sha256: null
        },
        local_checksum_verification_available: false
      })
    },
    fail_closed_reasons: [
      'remote_ci_workflow_provenance:local_missing_remote_ci_provenance',
      'independent_reviews:not_completed',
      'oss_license_publish_posture:owner_decision_waiting'
    ]
  });
  const errors = validate(evidence);
  assert(errors.some((error) => error.includes('satisfied signature_or_integrity_authority must have an existing owner_decision')));
});
