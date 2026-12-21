import assert from 'node:assert/strict';
import test from 'node:test';
import {
  classifyInstalledCliTestFunction,
  findFakeProviderOptInGaps,
  findInstalledCliTestFunctions,
  maskRustNonCode
} from './guard-fake-provider-optin.mjs';

test('masks line comments, block comments, and strings so markers inside are ignored', () => {
  const masked = maskRustNonCode(`
// Command::new(&installed) inside a line comment
/* Command::new(&installed) inside a block comment */
let marker = "Command::new(&installed) inside a string";
let opted = ".env(\\"BROWNIE_LLM_PROVIDER\\", \\"fake\\")";
`);
  assert.equal(masked.includes('Command::new(&installed)'), false);
  assert.equal(masked.includes('BROWNIE_LLM_PROVIDER'), false);
  assert.equal(masked.includes('let marker ='), true);
});

test('masks raw strings including byte and hashed variants', () => {
  const masked = maskRustNonCode(`
let plain = r"Command::new(&installed) BROWNIE_LLM_PROVIDER";
let hashed = r#"still Command::new(&installed) and .env("BROWNIE_LLM_PROVIDER", "fake")"#;
let byte = br#"bytes Command::new(&installed) too"#;
`);
  assert.equal(masked.includes('Command::new(&installed)'), false);
  assert.equal(masked.includes('BROWNIE_LLM_PROVIDER'), false);
  assert.equal(masked.includes('let plain ='), true);
  assert.equal(masked.includes('let byte ='), true);
});

test('keeps escaped quotes inside normal strings from ending the string early', () => {
  const masked = maskRustNonCode(`
let quoted = "a \\" Command::new(&installed) b";
let after = Command::new(&installed);
`);
  assert.equal(masked.includes('a'), true);
  assert.equal(masked.includes('Command::new(&installed)'), true);
});

test('does not treat apostrophes in prose as character literals', () => {
  // Inside strings, apostrophes are masked with the string; outside code,
  // an apostrophe that does not form a char literal must pass through.
  const masked = maskRustNonCode("let newline = '\\n';\nlet c = 'x';\n");
  assert.equal(masked.includes("'\\n'"), false);
  assert.equal(masked.includes("'x'"), false);
  assert.equal(masked.includes('let newline ='), true);
  assert.equal(masked.includes('let c ='), true);
});

test('finds test functions that trigger the installed CLI', () => {
  const functions = findInstalledCliTestFunctions(`
#[test]
fn invokes_installed_cli() {
    let status = Command::new(&installed).status();
    assert!(status.success());
}

#[test]
fn does_not_invoke_cli() {
    assert_eq!(1 + 1, 2);
}
`);
  assert.deepEqual(functions.map((entry) => entry.name), [
    'invokes_installed_cli',
    'does_not_invoke_cli'
  ]);
});

test('classifies opt-in and tolerance markers per test function', () => {
  const [withOptIn, withoutOptIn] = findInstalledCliTestFunctions(`
#[test]
fn opted_in() {
    let status = Command::new(&installed)
        .env("BROWNIE_LLM_PROVIDER", "fake")
        .status();
    assert!(status.success());
}

#[test]
fn tolerant_only() {
    let status = Command::new(&installed).status();
    assert!(status.stdout_contains("no_eligible_task"));
}
`).map(classifyInstalledCliTestFunction);
  assert.equal(withOptIn.triggersInstalledCli, true);
  assert.equal(withOptIn.optedIn, true);
  assert.equal(withoutOptIn.triggersInstalledCli, true);
  assert.equal(withoutOptIn.optedIn, false);
  assert.deepEqual(withoutOptIn.toleranceMarkers, ['no_eligible_task']);
});

test('reports violations for installed-CLI tests without opt-in or tolerance', () => {
  const gaps = findFakeProviderOptInGaps(`
#[test]
fn needs_fake_provider_but_has_neither() {
    let status = Command::new(&installed).status();
    assert!(status.success());
}

#[test]
fn fine_with_opt_in() {
    let status = Command::new(&installed)
        .env("BROWNIE_LLM_PROVIDER", "fake")
        .status();
    assert!(status.success());
}
`);
  assert.deepEqual(gaps.violations.map((violation) => violation.name), [
    'needs_fake_provider_but_has_neither'
  ]);
  assert.deepEqual(gaps.tolerated, []);
});

test('tolerates installed-CLI tests that assert non-LLM outcomes', () => {
  const gaps = findFakeProviderOptInGaps(`
#[test]
fn tolerate_no_eligible_task() {
    let status = Command::new(&installed).status();
    assert!(status.stdout_contains("no_eligible_task"));
}

#[test]
fn tolerate_via_runtime_helper() {
    let status = Command::new(&installed).status();
    let tasks = invoke_runtime_json(&runtime, &repository, &request, &[]);
    assert!(tasks.contains("task.list"));
}
`);
  assert.deepEqual(gaps.violations, []);
  assert.deepEqual(
    gaps.tolerated.map((entry) => entry.name).sort(),
    ['tolerate_no_eligible_task', 'tolerate_via_runtime_helper']
  );
});

test('ignores markers that only appear inside comments or strings', () => {
  const gaps = findFakeProviderOptInGaps(`
#[test]
fn comment_mentions_opt_in_but_code_lacks_it() {
    // .env("BROWNIE_LLM_PROVIDER", "fake") would fix this
    let status = Command::new(&installed).status();
    assert!(status.success());
}
`);
  assert.deepEqual(gaps.violations.map((violation) => violation.name), [
    'comment_mentions_opt_in_but_code_lacks_it'
  ]);
});

test('accepts the envs() form of the opt-in', () => {
  const gaps = findFakeProviderOptInGaps(`
#[test]
fn opted_in_via_envs() {
    let status = Command::new(&installed)
        .envs([("BROWNIE_LLM_PROVIDER", "fake")])
        .status();
    assert!(status.success());
}
`);
  assert.deepEqual(gaps.violations, []);
  assert.deepEqual(gaps.tolerated, []);
});

test('reports line numbers of violations', () => {
  const source = [
    '#[test]',
    'fn first() {',
    '    let status = Command::new(&installed).status();',
    '    assert!(status.success());',
    '}',
    '',
    '#[test]',
    'fn second() {',
    '    let status = Command::new(&installed).status();',
    '    assert!(status.success());',
    '}',
    ''
  ].join('\n');
  const gaps = findFakeProviderOptInGaps(source);
  assert.deepEqual(gaps.violations, [
    { name: 'first', line: 1 },
    { name: 'second', line: 7 }
  ]);
});
